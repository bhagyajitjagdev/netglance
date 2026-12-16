#!/usr/bin/env python3
"""Reports a `make ext-check` run and decides whether it passed.

  tools/ext-check-report.py OUT_DIR UUID SHELL_STATUS

OUT_DIR holds results.json (written by the check script inside the headless
Shell) and shell.log (the Shell's own log). The run passes only when the Shell
exited cleanly, every check passed, and the log has no error or warning that
names the extension.
"""

import json
import re
import sys
from pathlib import Path


def main():
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    out, uuid, status = Path(sys.argv[1]), sys.argv[2], int(sys.argv[3])
    problems = []

    results_path = out / "results.json"
    if results_path.exists():
        results = json.loads(results_path.read_text())
        for c in results.get("checks", []):
            mark = "ok  " if c["ok"] else "FAIL"
            detail = "" if c.get("detail") is None else "  " + json.dumps(c["detail"])[:120]
            print(f"{mark} {c['name']}{detail}")
            if not c["ok"]:
                problems.append(f"check failed: {c['name']}")
        for name, value in results.get("measured", {}).items():
            print(f"     {name}: {json.dumps(value)[:200]}")
        for shot in results.get("screenshots", []):
            print(f"     screenshot: {shot}")
    else:
        problems.append("the check script wrote no results (it did not finish)")

    log_path = out / "shell.log"
    log = log_path.read_text(errors="replace") if log_path.exists() else ""
    # Lines that name the extension and look like trouble, plus the lines
    # after a JS error, which carry its stack.
    trouble = re.compile(r"JS ERROR|JS WARNING|CRITICAL|WARNING|Error|error|Clutter-ERROR")
    lines = log.splitlines()
    for i, line in enumerate(lines):
        if uuid in line and trouble.search(line):
            problems.append(f"shell log: {line.strip()[:200]}")
        elif "JS ERROR" in line and any(uuid in later for later in lines[i : i + 12]):
            problems.append(f"shell log: {line.strip()[:200]}")
    if "Clutter-ERROR" in log or "Segmentation fault" in log:
        problems.append("the Shell crashed; see shell.log")

    if status != 0:
        problems.append(f"the headless Shell exited with status {status}")

    if problems:
        print("\next-check FAILED:")
        for p in dict.fromkeys(problems):
            print(f"  - {p}")
        sys.exit(1)
    print("\next-check passed")


if __name__ == "__main__":
    main()
