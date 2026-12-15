#!/usr/bin/env python3
"""Cross-check the config NVS parser/writer against the firmware C.

Compiles scripts/cfg_nvs_harness.c (which includes cfg_nvs_core.h, the same
header handlers.c uses) and compares it with a Python model over random logs,
including torn writes from a power loss.

Usage: python scripts/check_cfg_nvs_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

MAGIC = 0xCA5E0000
FF = 0xFFFFFFFF
DEFAULTS = (2, 0, 0, 0, 0)


def parse(words, count, defaults=DEFAULTS):
    turbo, rt, prio, lo, hi = defaults
    i = 0
    while i < count:
        w = words[i]
        if w == FF:
            break
        if ((w & 0xFFFF0000) == MAGIC and i + 2 < count
                and words[i + 1] != FF and words[i + 2] != FF):
            tv = w & 3
            turbo = tv if tv <= 2 else 2
            rtv = (w >> 4) & 3
            rt = 0 if rtv > 2 else rtv
            prio = (w >> 8) & 0xFF
            lo = words[i + 1]
            hi = words[i + 2]
            i += 3
        else:
            i += 1
    return turbo, rt, prio, lo, hi


def next_slot(words, count):
    i = 0
    while i < count:
        if words[i] == FF:
            if i + 3 > count:
                break
            return i, 0
        if (words[i] & 0xFFFF0000) == MAGIC:
            if i + 2 >= count or words[i + 1] == FF or words[i + 2] == FF:
                return 0, 1
            i += 3
        else:
            i += 1
    return 0, 1


def rt_flavour(rt):
    """Mirror of cfg_nvs_rt_flavour: keep 0..2, anything else is bounded."""
    return rt if rt <= 2 else 0


def record(turbo, lo, hi, rt=0, prio=0):
    return [MAGIC | (prio << 8) | (rt << 4) | turbo, lo, hi]


def cases():
    rnd = random.Random(41)
    out = []
    for _ in range(600):
        count = rnd.choice([0, 1, 2, 3, 5, 10, 30, 100, 512])
        words = []
        while len(words) < count:
            kind = rnd.randrange(4)
            if kind == 0:
                words.append(FF)
            elif kind == 1:
                words.append(MAGIC | rnd.getrandbits(16))
            elif kind == 2:
                words.append(rnd.getrandbits(32))
            else:
                words += [MAGIC | rnd.getrandbits(16), rnd.getrandbits(32), FF]
        out.append(words[:count])
    # A torn record after a valid one must be ignored (not override hi).
    out.append(record(1, 0xAAAA, 0xBBBB) + [MAGIC | 2, 0xCCCC, FF])
    # A full log with no erased word forces an erase.
    out.append(record(1, 1, 2) + record(2, 3, 4))
    # A clean free tail appends right after the last record.
    out.append(record(1, 1, 2) + [FF] * 10)
    return out


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0
    logs = cases()

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "cfg_nvs_harness.exe" if os.name == "nt" else "cfg_nvs_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "cfg_nvs_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        lines = []
        for words in logs:
            lines.append(str(len(words)))
            if words:
                lines.append(" ".join(f"{w:08x}" for w in words))
        run = subprocess.run([exe], input="\n".join(lines) + "\n",
                             capture_output=True, text=True)
        if run.returncode != 0:
            print("FAIL: harness exited", run.returncode, file=sys.stderr)
            return 1
        c_out = [tuple(int(v) for v in line.split()) for line in run.stdout.splitlines()]
        helper = [int(v) for v in c_out[-1]]
        c_out = c_out[:-1]

    if helper != [rt_flavour(v) for v in range(256)]:
        print("FAIL: cfg_nvs_rt_flavour disagrees with the model", file=sys.stderr)
        return 1

    for i, words in enumerate(logs):
        cfg = parse(words, len(words))
        slot = next_slot(words, len(words))
        py = (*cfg, *slot, rt_flavour(cfg[1]))
        if c_out[i] != py:
            print(f"FAIL case {i}: C={c_out[i]} Python={py}", file=sys.stderr)
            return 1

    # Every persisted flavour must survive a reload unchanged (2 used to be
    # masked to one bit and came back as 0 after a reboot).
    for rt in range(3):
        words = record(2, 0, 0, rt=rt)
        assert parse(words, len(words))[1] == rt
        assert rt_flavour(parse(words, len(words))[1]) == rt
    assert rt_flavour(3) == 0

    # The torn-record case must keep the earlier valid record and force erase.
    torn = logs[-3]
    assert parse(torn, len(torn))[:5] == (1, 0, 0, 0xAAAA, 0xBBBB)
    assert next_slot(torn, len(torn)) == (0, 1)

    print(
        f"cfg nvs model check: OK ({len(logs)} logs, C and Python identical; "
        "torn records ignored and force an erase)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
