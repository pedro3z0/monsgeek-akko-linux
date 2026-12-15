#!/usr/bin/env python3
"""Run the entry-shift bit-sequence harness.

Compiles scripts/entry_shift_harness.c (which includes entry_shift_core.h, the
same header handlers.c uses) and checks that every column selects exactly one
shift-register bit and pulses the latch.

Usage: python scripts/check_entry_shift_model.py
"""
import os
import shutil
import subprocess
import sys
import tempfile


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0
    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "entry_shift_harness.exe" if os.name == "nt" else "entry_shift_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "entry_shift_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        run = subprocess.run([exe], capture_output=True, text=True)
        if run.returncode != 0:
            print(run.stdout, file=sys.stderr)
            print("FAIL: harness assertions failed", file=sys.stderr)
            return 1
        last = run.stdout.strip().splitlines()[-1]
        print(last)
    return 0


if __name__ == "__main__":
    sys.exit(main())
