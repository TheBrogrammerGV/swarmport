"""Collect native dependency notices from the locked Cargo source cache."""
import json
from pathlib import Path
import subprocess
import sys

metadata = json.loads(subprocess.check_output([
    "cargo", "metadata", "--locked", "--offline", "--format-version", "1",
    "--filter-platform", sys.argv[1],
]))
for package in metadata["packages"]:
    if package["source"] is None:
        continue
    root = Path(package["manifest_path"]).parent
    notices = sorted(p for p in root.iterdir() if p.is_file() and
                     p.name.upper().startswith(("LICENSE", "NOTICE", "COPYING")))
    if not notices:
        raise SystemExit(f"Missing license text for {package['name']}")
    print(package["name"], package["version"], package["license"], package["repository"])
    for notice in notices:
        print(notice.name, notice.read_text(), sep="\n")
