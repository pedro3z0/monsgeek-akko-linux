#!/usr/bin/env python3
"""Cross-check the SnapTap partner/latch decision against the firmware C.

Compiles scripts/snaptap_harness.c (which includes snaptap_core.h, the same
header handlers.c uses) and compares it with a Python model over random
states, asserting the partner/latch invariants.

Usage: python scripts/check_snaptap_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from check_rt_model import std_rt_hysteresis  # noqa: E402


def snaptap_step(inp):
    out = {
        "release": 0, "press": 0, "clear": 0,
        "active": inp["partner_active"], "armed": inp["armed"],
    }
    if not inp["armed"]:
        return out
    d = inp["d"]
    if d <= inp["top_dz"]:
        d = 0
    h = std_rt_hysteresis(inp["act"], inp["rel"], inp["rtl"])
    floor = inp["act"] - h if inp["act"] > h else 1
    if d > floor:
        return out
    if inp["pressed"]:
        out["release"] = 1
        out["clear"] = 1
        if inp["partner_valid"]:
            if inp["partner_pressed"]:
                if not inp["partner_active"]:
                    out["press"] = 1
                    out["active"] = 1
            else:
                out["active"] = 0
    out["armed"] = 0
    return out


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    rnd = random.Random(31)
    cases = []
    for _ in range(20000):
        cases.append({
            "armed": rnd.randrange(2),
            "pressed": rnd.randrange(2),
            "d": rnd.randrange(0, 351),
            "act": rnd.randrange(0, 301),
            "rel": rnd.randrange(0, 351),
            "rtl": rnd.randrange(0, 81),
            "top_dz": rnd.randrange(0, 101),
            "partner_valid": rnd.randrange(2),
            "partner_pressed": rnd.randrange(2),
            "partner_active": rnd.randrange(2),
        })
    order = ["armed", "pressed", "d", "act", "rel", "rtl", "top_dz",
             "partner_valid", "partner_pressed", "partner_active"]

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "snaptap_harness.exe" if os.name == "nt" else "snaptap_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "snaptap_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        run = subprocess.run(
            [exe],
            input="\n".join(" ".join(str(c[k]) for k in order) for c in cases) + "\n",
            capture_output=True, text=True,
        )
        if run.returncode != 0:
            print("FAIL: harness exited", run.returncode, file=sys.stderr)
            return 1
        c_out = [tuple(int(v) for v in line.split()) for line in run.stdout.splitlines()]

    for i, (case, c) in enumerate(zip(cases, c_out)):
        p = snaptap_step(case)
        py = (p["release"], p["press"], p["clear"], p["active"], p["armed"])
        if c != py:
            print(f"FAIL case {i} {case}: C={c} Python={py}", file=sys.stderr)
            return 1

        # Invariants.
        if not case["armed"]:
            assert c[:3] == (0, 0, 0) and c[3] == case["partner_active"]
        if c[0]:
            assert case["pressed"] and c[2] == 1 and c[4] == 0
        if c[1]:
            assert (case["partner_valid"] and case["partner_pressed"]
                    and not case["partner_active"])
            assert c[3] == 1
        if case["partner_valid"] and case["partner_pressed"] and c[0] and case["partner_active"]:
            assert c[1] == 0
        if case["partner_valid"] and not case["partner_pressed"] and c[0]:
            assert c[3] == 0
        if not case["partner_valid"]:
            assert c[3] == case["partner_active"]

    print(
        f"snaptap model check: OK ({len(cases)} cases, C and Python identical; "
        "partner/latch invariants hold)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
