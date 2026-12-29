"""Five independent worktrees, with shared or per-worktree dependencies."""
import argparse
import concurrent.futures
import contextlib
import http.client
import json
import math
from pathlib import Path
import platform
import select
import socket
import subprocess as sp
import sys
import tempfile
import time

SERVER = """
import http.server, os, pathlib, sys
body = pathlib.Path("identity").read_bytes() if sys.argv[1]=="api" else b"dependency"
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
with http.server.HTTPServer(("127.0.0.1", int(os.environ["PORT"])), Handler) as server:
    pathlib.Path(sys.argv[2]).touch()
    server.serve_forever()
"""


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def wait_for(probe, timeout=5, description="readiness or cleanup"):
    deadline = time.monotonic() + timeout
    last_error = None
    while time.monotonic() < deadline:
        try:
            if probe():
                return
        except (ConnectionRefusedError, TimeoutError, socket.timeout) as error:
            last_error = error
        time.sleep(.025)
    raise RuntimeError(f"{description} timed out") from last_error


def get(address, token=None, name="api"):
    headers = {"X-SwarmPort-Token": token, "X-SwarmPort-Service": name} if token else {}
    with contextlib.closing(http.client.HTTPConnection(address, timeout=5)) as conn:
        conn.request("GET", "/", headers=headers)
        reply = conn.getresponse()
        return reply.status, reply.read().decode()


def resources(pids):
    # ps CPU time is cumulative and may have only whole-second precision on Linux.
    rows = sp.check_output(["ps", "-p", ",".join(map(str, pids)), "-o", "rss=,time="],
                           text=True).splitlines()
    check(len(rows) == len(pids), "workload process exited")
    rss = cpu = 0
    for row in rows:
        memory, clock = row.split()
        rss += int(memory)
        cpu += sum(float(v)*60**i for i, v in enumerate(reversed(clock.split(":"))))
    return {"rss_kib": rss, "cpu_seconds": round(cpu, 3)}


def mcp_client(cmd, stack, pids):
    child = sp.Popen(cmd + ["mcp"], stdin=sp.PIPE, stdout=sp.PIPE, text=True)
    stack.callback(shutdown, child)
    pids.append(child.pid)
    serial = 0

    def send(method, params, notify=False):
        nonlocal serial
        serial += 1
        request = {"jsonrpc": "2.0", "method": method, "params": params}
        if not notify:
            request["id"] = serial
        print(json.dumps(request), file=child.stdin, flush=True)
        if notify:
            return
        check(select.select([child.stdout], [], [], 10)[0], "MCP timeout")
        reply = json.loads(child.stdout.readline())
        check(reply.get("id") == serial and "result" in reply, "MCP request failed")
        return reply["result"]

    send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                        "clientInfo": {"name": "swarmport-bench", "version": "1"}})
    send("notifications/initialized", {}, True)

    def tool(name, /, **arguments):
        result = send("tools/call", {"name": name, "arguments": arguments})
        check(not result.get("isError"), name + " failed")
        return result["structuredContent"]
    return tool


def shutdown(child):
    child.terminate()
    try:
        child.wait(timeout=20)
    except sp.TimeoutExpired:
        child.kill()
        child.wait()
        raise


def scenario(binary, mode, shared, rounds):
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp, contextlib.ExitStack() as stack:
        root = Path(tmp)
        repo = root / "repo"
        git = ["git", "-c", "user.name=Bench", "-c", "user.email=test@example.invalid",
               "-c", "commit.gpgSign=false", "-c", "core.hooksPath=/dev/null"]
        sp.run(git + ["init", "-q", str(repo)], check=True)
        git += ["-C", str(repo)]
        sp.run(git + ["commit", "-qm", "fixture", "--allow-empty"], check=True)
        trees = [root / f"worker-{i}" for i in range(5)]
        for tree in trees:
            sp.run(git + ["worktree", "add", "-q", "--detach", str(tree)], check=True)
            (tree / "identity").write_text(tree.name)

        sock = root / "control.sock"
        cmd = [binary, "--socket", str(sock)]
        start = time.perf_counter()
        daemon = sp.Popen(cmd + ["daemon", "--proxy", "127.0.0.1:0"])
        stack.callback(shutdown, daemon)
        pids = [daemon.pid]
        wait_for(sock.exists)

        def cli(*args):
            return sp.check_output(cmd + list(map(str, args)), text=True, timeout=10).strip()

        def call(*args):
            return json.loads(cli(*args, "--json"))

        def launch(sid, name):
            ready = root / f"{sid}-{name}.ready"
            response = json.loads(cli("workspace", "--session", sid, "--json", "start",
                                      name, "--http", "--", sys.executable, "-c", SERVER, name, ready))
            proc = next(p for p in response["processes"] if p["name"] == name)
            pids.append(proc["pid"])
            label = f"session {sid} {name} at {proc['address']}"
            wait_for(ready.exists, timeout=15, description=f"bind {label}")
            wait_for(lambda: get(proc["address"])[0] == 200, timeout=15,
                     description=f"HTTP readiness for {label}")
            return proc["address"]

        proxy = call("status")["proxy"]
        if shared:
            base = call("session", "create", "base")["sessions"][0]["id"]
            cli("workspace", "--session", base, "bind", repo)
            launch(base, "dependency")
        workers = []
        for tree in trees:
            tool = mcp_client(cmd, stack, pids) if mode == "mcp" else None
            created = tool("create_session", name=tree.name) if tool else call("session", "create", tree.name)
            sid = created["sessions"][0]["id"]
            cli("workspace", "--session", sid, "bind", tree)
            endpoint = launch(sid, "api")
            if not shared:
                launch(sid, "dependency")
            token = cli("token", sid, *(["--base", base] if shared else []))
            if tool:
                decision = tool("explain_route", name="dependency")["decision"]
                check(decision == ("base" if shared else "session"), "wrong route source")
            workers.append((tree.name, endpoint, token, sid, tool))
        startup = round((time.perf_counter()-start)*1000, 2)

        def verify(worker):
            label, _, token, _, _ = worker
            check(get(proxy, token) == (200, label), "cross-session response")
            check(get(proxy, token, "dependency") == (200, "dependency"), "missing dependency")

        def measure(worker, direct):
            label, endpoint, token, _, _ = worker
            samples = []
            for _ in range(rounds):
                then = time.perf_counter_ns()
                reply = get(endpoint) if direct else get(proxy, token)
                samples.append((time.perf_counter_ns()-then)/1000)
                check(reply == (200, label), "incorrect API response")
            return samples

        metrics = {"mode": mode, "shared": shared, "startup_ms": startup,
                   "processes": len(pids), "requests_per_path": rounds*5}
        with concurrent.futures.ThreadPoolExecutor(5) as pool:
            list(pool.map(verify, workers))
            for direct in (True, False):
                before = resources(pids)
                batches = list(pool.map(measure, workers, [direct]*5))
                after = resources(pids)
                values = sorted(v for batch in batches for v in batch)
                metrics["direct" if direct else "proxy"] = {
                    "p50_us": values[math.ceil(len(values)*.5)-1],
                    "p95_us": values[math.ceil(len(values)*.95)-1],
                    "cpu_seconds": round(after["cpu_seconds"]-before["cpu_seconds"], 3),
                    "rss_kib": after["rss_kib"]}
            _, _, token, sid, tool = workers[0]
            if tool:
                tool("renew_session", ttl=1)
            else:
                cli("session", "renew", sid, "--ttl", 1)
            remaining = 5 if shared else 4
            wait_for(lambda: call("diagnostics")["processes"] == (5 if shared else 8))
            check(get(proxy, token, "dependency")[0] == 401, "expired token accepted")
            list(pool.map(verify, workers[1:]))
            report = call("diagnostics")
            check(report["sessions"] == remaining and report["proxy"]["denied"] == 1,
                  "session cleanup failed")
            for _, _, _, sid, tool in workers[1:]:
                if tool:
                    tool("release_session")
                else:
                    cli("session", "delete", sid)
            if shared:
                cli("session", "delete", base)
            report = call("diagnostics")
            check(not any(report[k] for k in ("sessions", "services", "processes")), "resources leaked")
        return metrics


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="target/release/swarmport")
    parser.add_argument("--rounds", type=int, default=100)
    args = parser.parse_args()
    check(args.rounds > 0, "rounds must be positive")
    results = [scenario(args.binary, mode, shared, args.rounds)
               for mode in ("cli", "mcp") for shared in (False, True)]
    print(json.dumps({"platform": platform.platform(), "python": platform.python_version(),
                      "version": sp.check_output([args.binary, "--version"], text=True).strip(),
                      "results": results}, indent=2))
