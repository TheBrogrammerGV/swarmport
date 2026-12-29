"""Exercise a SwarmPort checkout using real Codex MCP connections, without model turns."""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import queue
import subprocess as sp
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]


def require(value, message):
    if not value:
        raise RuntimeError(message)
    return value


def stop(child):
    if child.poll() is None:
        child.terminate()
    try:
        child.wait(timeout=15)
    except sp.TimeoutExpired:
        child.kill()
        child.wait()
        raise


class Codex:
    """Use an isolated app-server home. Only discovery and MCP calls run here."""

    def __init__(self, stack, root, binary, socket, observer=None):
        home = root / ("observer" if observer else "codex")
        home.mkdir(mode=0o700)
        self.responses = queue.Queue()
        self.serial = 0
        config = '[mcp_servers.swarmport]\ncommand = ' + json.dumps(str(binary))
        args = ["--socket", str(socket), "mcp"]
        if observer:
            args.extend(["--session", str(observer)])
        config += '\nargs = ' + json.dumps(args) + '\n'
        (home / "config.toml").write_text(config)
        env = {k: os.environ[k] for k in ("PATH", "HOME", "TMPDIR", "LANG") if k in os.environ}
        env["CODEX_HOME"] = str(home)
        self.child = sp.Popen(["codex", "app-server"], cwd=root, env=env,
                              stdin=sp.PIPE, stdout=sp.PIPE, text=True)
        stack.callback(stop, self.child)
        threading.Thread(target=self.read, daemon=True).start()
        self.rpc("initialize", {"clientInfo": {"name": "swarmport_test", "version": "1"},
                                "capabilities": {"experimentalApi": True}})
        self.rpc("initialized", {}, notify=True)

    def read(self):
        for line in self.child.stdout:
            self.responses.put(json.loads(line))
        self.responses.put(None)

    def rpc(self, method, params, notify=False):
        self.serial += 1
        request = {"method": method, "params": params}
        if not notify:
            request["id"] = self.serial
        print(json.dumps(request), file=self.child.stdin, flush=True)
        if notify:
            return
        deadline = time.monotonic() + 30
        while True:
            try:
                reply = self.responses.get(timeout=max(0, deadline-time.monotonic()))
            except queue.Empty:
                raise RuntimeError(f"Timed out waiting for {method}") from None
            require(reply, "Codex exited")
            if reply.get("id") == self.serial and "method" not in reply:
                if "error" in reply:
                    raise RuntimeError(f"{method}: {reply['error']['message']}")
                return reply["result"]

    def connect(self, tree):
        thread = self.rpc("thread/start", {"cwd": str(tree), "ephemeral": True})["thread"]["id"]
        inventory = self.rpc("mcpServerStatus/list", {"threadId": thread, "serverName": "swarmport"})
        tools = next((entry["tools"] for entry in inventory["data"] if entry["name"] == "swarmport"), {})
        require("inspect_session" in tools, "Codex did not discover SwarmPort tools")

        def call(tool, **arguments):
            reply = self.rpc("mcpServer/tool/call", {"threadId": thread, "server": "swarmport",
                                                     "tool": tool, "arguments": arguments})
            require(not reply.get("isError"), f"{tool}: {reply.get('structuredContent')}")
            return reply["structuredContent"]
        return tools, call


def run(binary, include_changes):
    checks = ["swarmport-domain", "swarmport-protocol", "swarmport-net", "swarmport-runtime", "swarmport"]
    revision = sp.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    print(f"Testing {revision} in five detached worktrees", flush=True)
    with tempfile.TemporaryDirectory(dir="/tmp") as directory, ExitStack() as stack:
        root = Path(directory).resolve()
        repo = root / "repo"
        git = ["git", "-c", "core.hooksPath=/dev/null"]
        sp.run(git + ["clone", "-q", "--no-hardlinks", "--no-checkout", ROOT, repo], check=True)
        patch = b""
        if include_changes:
            patch = sp.check_output(git + ["diff", "--binary", "HEAD", "--", "crates",
                                           "Cargo.toml", "Cargo.lock"], cwd=ROOT)
            print("Including tracked workspace changes", flush=True)
        trees = []
        for package in checks:
            tree = root / package
            sp.run(git + ["-C", repo, "worktree", "add", "-q", "--detach", tree, revision], check=True)
            if patch:
                sp.run(git + ["apply", "-"], cwd=tree, input=patch, check=True)
            trees.append(tree)
        socket = root / "control.sock"
        command = [binary, "--socket", socket]
        daemon = sp.Popen(command + ["daemon", "--proxy", "127.0.0.1:0"])
        stack.callback(stop, daemon)

        def cli(*args):
            return json.loads(sp.check_output(command + list(map(str, args)), timeout=10))

        codex = Codex(stack, root, binary, socket)
        workers = []
        for tree in trees:
            tools, call = codex.connect(tree)
            require(len(tools) == 8, "Unexpected MCP catalog")
            sid = call("create_session", name=tree.name, ttl=600)["sessions"][0]["id"]
            cli("workspace", "--session", sid, "--json", "bind", tree)
            require(call("inspect_session")["worktree"] == str(tree), "Incorrect worktree")
            workers.append((tree, sid, call))
        require(len({sid for _, sid, _ in workers}) == 5, "Codex reused a session")
        print("Five Codex connections bound to separate sessions", flush=True)

        observer = Codex(stack, root, binary, socket, workers[0][1])
        tools, observe = observer.connect(trees[0])
        require(set(tools) == {"inspect_session", "operation_status", "list_services", "explain_route"},
                "Unexpected observer permissions")
        require(observe("inspect_session")["session"]["id"] == workers[0][1], "Wrong observer session")

        # Keep each job's log in this private temporary directory. Cargo serializes
        # builds using its own lock on a shared scratch target for identical sources.
        pending = {}
        for tree, sid, call in workers:
            log = root / (tree.name + ".log")
            job = cli("workspace", "--session", sid, "--json", "start", "tests", "--",
                      "sh", "-c", 'exec cargo test --offline --locked --target-dir "$1" -p "$2" >"$3" 2>&1',
                      "cargo-test", root / "artifacts", tree.name, log)
            pending[tree.name] = (call, job["processes"][0]["pid"], log)
        deadline = time.monotonic() + 480
        while pending:
            require(time.monotonic() < deadline, "Timed out running worktree tests")
            for package, (call, pid, log) in list(pending.items()):
                state = call("operation_status", name="tests")
                if state["running"]:
                    require(state["process"]["pid"] == pid, "Wrong live process")
                    continue
                outcome = require(state.get("completed"), f"Missing exit record for {package}")
                require(outcome["pid"] == pid, "Wrong completed process")
                if outcome["exit_code"] != 0:
                    raise RuntimeError(f"{package} failed: {log.read_text()[-1500:]}")
                print(f"{package}: cargo test passed (PID {pid})", flush=True)
                del pending[package]
            time.sleep(.25)

        require(observe("operation_status", name="tests")["completed"]["exit_code"] == 0,
                "Missing observer result")
        # A stopped or failed job must never inherit an earlier success.
        cli("workspace", "--session", workers[0][1], "--json", "start", "tests",
            "--", "sh", "-c", "exit 7")
        for _ in range(100):
            outcome = observe("operation_status", name="tests")
            if not outcome["running"]:
                break
            time.sleep(.05)
        require(outcome["completed"]["exit_code"] == 7, "Observer missed the replacement failure")
        print("Codex distinguished a deliberate exit 7 from the previous success", flush=True)
        workers[0][2]("release_session")
        for tree, sid, call in workers[1:]:
            require(call("inspect_session")["session"]["id"] == sid, "Lost sibling session")
            call("release_session")
        final = cli("diagnostics", "--json")
        require(not any(final[k] for k in ("sessions", "services", "processes")), "Leaked resources")
        print("Read-only observation and session cleanup passed", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/swarmport")
    parser.add_argument("--include-changes", action="store_true",
                        help="Apply tracked crate and Cargo changes to each temporary worktree")
    options = parser.parse_args()
    run(options.binary.resolve(strict=True), options.include_changes)
