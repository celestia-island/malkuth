#!/usr/bin/env python3
"""Run the landing-page Node test files and hold the TAP summary to its count.

`just test-js` calls this instead of `node --test scripts/*.test.ts`: a shell
glob with nothing to match leaves node with zero tests and exit 0, so a
renamed or deleted test file reads as a green gate that checked nothing. Here
the files are named explicitly -- node exits 1 on a path that is not there --
and the TAP `# tests` / `# pass` / `# fail` lines are compared against the
count this file expects, so dropping a test inside the file is a failure too."""

from __future__ import annotations

import pathlib
import re
import shutil
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
APP = HERE.parent

# Named explicitly, never a glob: a missing file must be an error, not silence.
TEST_FILES = ["scripts/no-mjs-sources.test.ts"]

# MUT:test-js-count -- deleting the file (node exits 1 on the missing path) or
# adding/removing a test changes the TAP numbers below and exits 1 here.
EXPECTED_TESTS = 10
EXPECTED_PASS = 10

TAP_SUMMARY = re.compile(r"^# (?P<key>tests|pass|fail|cancelled|skipped|todo) (?P<value>\d+)$")


def main() -> int:
    node = shutil.which("node")
    if node is None:
        print("test-js: node is not on PATH", file=sys.stderr)
        return 1

    proc = subprocess.run(
        [node, "--test", "--test-reporter=tap", *TEST_FILES],
        cwd=APP,
        capture_output=True,
        text=True,
    )
    sys.stdout.write(proc.stdout)
    sys.stderr.write(proc.stderr)

    summary: dict[str, int] = {}
    for line in proc.stdout.splitlines():
        match = TAP_SUMMARY.match(line.strip())
        if match:
            summary[match.group("key")] = int(match.group("value"))

    print(
        "test-js: exit=%d tests=%s pass=%s fail=%s expected=%d/%d"
        % (
            proc.returncode,
            summary.get("tests"),
            summary.get("pass"),
            summary.get("fail"),
            EXPECTED_TESTS,
            EXPECTED_PASS,
        )
    )

    bad: list[str] = []
    if proc.returncode != 0:
        bad.append("node exited %d" % proc.returncode)
    if summary.get("tests") != EXPECTED_TESTS:
        bad.append("# tests %s != %d" % (summary.get("tests"), EXPECTED_TESTS))
    if summary.get("pass") != EXPECTED_PASS:
        bad.append("# pass %s != %d" % (summary.get("pass"), EXPECTED_PASS))
    if summary.get("fail") != 0:
        bad.append("# fail %s != 0" % summary.get("fail"))
    for key in ("cancelled", "skipped", "todo"):
        if summary.get(key, 0) != 0:
            bad.append("# %s %d != 0" % (key, summary[key]))

    if bad:
        print("test-js: " + "; ".join(bad), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
