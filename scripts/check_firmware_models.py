#!/usr/bin/env python3
"""Run every synthetic firmware C/Python model check.

Discovers scripts/check_*_model.py (each compiles a firmware header through a
host harness and compares it with a Python model), runs them, and prints the
final summary line. Exits non-zero if any check fails.

Usage: python scripts/check_firmware_models.py [--verbose]
"""
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))


def main():
    verbose = "--verbose" in sys.argv
    checks = sorted(
        name for name in os.listdir(HERE)
        if name.startswith("check_") and name.endswith("_model.py")
    )
    # Scripts that are not named check_*_model.py but must still gate CI.
    for extra in ("rt_pipeline_sim.py",):
        if extra not in checks and os.path.exists(os.path.join(HERE, extra)):
            checks.append(extra)
    if not checks:
        print("no model checks found", file=sys.stderr)
        return 1

    failed = []
    for name in checks:
        proc = subprocess.run(
            [sys.executable, os.path.join(HERE, name)],
            capture_output=True, text=True,
        )
        output = (proc.stdout + proc.stderr).strip()
        last = output.splitlines()[-1] if output else "(no output)"
        if proc.returncode != 0:
            failed.append(name)
            print(f"FAIL {name}\n{output}")
        else:
            print(f"PASS {name}: {last}")
            if verbose and len(output.splitlines()) > 1:
                print(output)

    if failed:
        print(f"\n{len(failed)} check(s) failed: {', '.join(failed)}", file=sys.stderr)
        return 1
    print(f"\nall {len(checks)} firmware model checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
