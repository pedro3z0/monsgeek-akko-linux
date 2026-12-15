#!/usr/bin/env python3
"""Cross-check the Priority Scan scheduler and measure per-column scan rates.

Compiles scripts/prio_harness.c (which includes prio_core.h, the same header
handlers.c uses), compares it with a Python model for 1..14 priority columns,
and reports how much the priority boost falls as more columns are added.

Usage: python scripts/check_prio_model.py
"""
import os
import random
import shutil
import subprocess
import sys
import tempfile

PRIO_COLUMNS = 14
PRIO_MAX_KEYS = 5
STEPS = 14000
FPS_DEFAULT_LO = (1 << 9) | (1 << 14) | (1 << 15) | (1 << 21)
MOBA_DEFAULT_LO = (1 << 8) | (1 << 14) | (1 << 20) | (1 << 26)
MOBA_DEFAULT_HI = 1 << (41 - 32)
U32 = 0xFFFFFFFF


def new_state():
    return {"slot": 0, "cursor": 0, "seq": 0, "is_prio": 0}


def prio_next(st, col_done, mask):
    out = {"next_col": col_done, "is_prio": 0, "sweep_done": 0}
    picked = 0
    st["slot"] = (st["slot"] + 1) % 3
    if st["slot"] == 2:
        c = st["cursor"]
        for _ in range(PRIO_COLUMNS):
            c = (c + 1) % PRIO_COLUMNS
            if ((mask >> c) & 1) and c != col_done:
                picked = 1
                break
        if picked:
            st["cursor"] = c
            out["next_col"] = c
    if picked:
        st["is_prio"] = 1
        out["is_prio"] = 1
    else:
        nc = st["seq"] + 1
        if nc >= PRIO_COLUMNS:
            nc = 0
            out["sweep_done"] = 1
        if nc == col_done:
            nc = (nc + 1) % PRIO_COLUMNS
            if nc == 0:
                out["sweep_done"] = 1
        st["seq"] = nc
        out["next_col"] = nc
        st["is_prio"] = 0
    return out


def prio_canonicalize(mode, lo, hi):
    st = {"mode": 0, "lo": 0, "hi": 0, "count": 0, "keys": [0xFF] * PRIO_MAX_KEYS}
    if mode == 0:
        return st
    if mode == 3:
        st["mode"] = 3
        for i in range(PRIO_MAX_KEYS):
            k = ((lo >> (i * 8)) if i < 4 else (hi >> ((i - 4) * 8))) & 0xFF
            if k >= 84 or k in st["keys"][:st["count"]]:
                continue
            pos = st["count"]
            st["keys"][pos] = k
            if pos < 4:
                st["lo"] |= k << (pos * 8)
            else:
                st["hi"] |= k << ((pos - 4) * 8)
            st["count"] += 1
        if st["count"] < 4:
            st["lo"] |= (U32 << (st["count"] * 8)) & U32
        st["hi"] |= 0xFFFFFF00 if st["count"] >= 5 else U32
        st["lo"] &= U32
        st["hi"] &= U32
    else:
        if lo == 0 and hi == 0:
            if mode == 1:
                lo = FPS_DEFAULT_LO
            elif mode == 2:
                lo = MOBA_DEFAULT_LO
                hi = MOBA_DEFAULT_HI
        st["mode"] = mode if mode in (1, 2) else 0xFF
        for idx in range(64):
            if st["count"] >= PRIO_MAX_KEYS:
                break
            bit = (lo >> idx) & 1 if idx < 32 else (hi >> (idx - 32)) & 1
            if not bit or idx >= 84 or idx in st["keys"][:st["count"]]:
                continue
            st["keys"][st["count"]] = idx
            if idx < 32:
                st["lo"] |= 1 << idx
            else:
                st["hi"] |= 1 << (idx - 32)
            st["count"] += 1
    if st["count"] == 0:
        st["mode"] = 0
    return st


def main():
    compiler = shutil.which("clang") or shutil.which("cc") or shutil.which("gcc")
    if not compiler:
        print("SKIP: no C compiler found")
        return 0

    print(f"{'prio cols':>9} {'prio/col':>9} {'bg/col':>8} {'boost':>6}")
    ratios = []
    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "prio_harness.exe" if os.name == "nt" else "prio_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "prio_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1

        for n_prio in range(1, PRIO_COLUMNS + 1):
            mask = (1 << n_prio) - 1
            # col_done is the column just scanned, i.e. the previous decision.
            st = new_state()
            col = 0
            lines = []
            py_out = []
            for _ in range(STEPS):
                lines.append(f"{mask} {col}")
                d = prio_next(st, col, mask)
                py_out.append((d["next_col"], d["is_prio"], d["sweep_done"]))
                col = d["next_col"]
            run = subprocess.run(
                [exe], input="\n".join(lines) + "\n",
                capture_output=True, text=True,
            )
            if run.returncode != 0:
                print("FAIL: harness exited", run.returncode, file=sys.stderr)
                return 1
            c_out = [tuple(int(v) for v in line.split()) for line in run.stdout.splitlines()]

            for i, (c, p) in enumerate(zip(c_out, py_out)):
                if c != p:
                    print(f"FAIL P={n_prio} step {i}: C={c} Python={p}", file=sys.stderr)
                    return 1
                assert c[0] != int(lines[i].split()[1]), (n_prio, i, c)

            counts = [0] * PRIO_COLUMNS
            for col, _, _ in py_out:
                counts[col] += 1
            prio_rate = sum(counts[:n_prio]) / n_prio
            if n_prio < PRIO_COLUMNS:
                bg_rate = sum(counts[n_prio:]) / (PRIO_COLUMNS - n_prio)
                ratio = prio_rate / bg_rate
                ratios.append(ratio)
                assert prio_rate > bg_rate, (n_prio, prio_rate, bg_rate)
                print(f"{n_prio:>9} {prio_rate:>9.1f} {bg_rate:>8.1f} {ratio:>6.2f}x")
            else:
                print(f"{n_prio:>9} {prio_rate:>9.1f} {'-':>8} {'-':>6}")

    # More priority columns means less boost per column (but never below
    # background: the priority columns are also part of the normal sweep).
    assert ratios[0] > ratios[-1], (ratios[0], ratios[-1])
    assert 2.0 < ratios[4] < 2.8, ratios[4]  # 5 priority columns

    # ── Canonicalisation ─────────────────────────────────────────────────
    rnd = random.Random(17)
    cases = []
    for _ in range(2000):
        mode = rnd.choice([0, 1, 2, 3, 4, 255])
        if mode == 3:
            keys = [rnd.choice([rnd.randrange(0, 90), 0xFF, rnd.randrange(0, 84)])
                    for _ in range(PRIO_MAX_KEYS)]
            lo = sum((keys[i] & 0xFF) << (i * 8) for i in range(4))
            hi = keys[4]
        else:
            lo = rnd.getrandbits(32)
            hi = rnd.getrandbits(32)
        cases.append((mode, lo, hi))
    cases += [
        (1, 0, 0), (2, 0, 0), (3, 0, 0), (0, U32, U32),
        # All-ones payloads must still yield at most five valid key indices.
        (3, U32, U32), (3, 0, U32), (0xFF, U32, U32),
    ]

    with tempfile.TemporaryDirectory() as tmp:
        exe = os.path.join(tmp, "prio_state_harness.exe" if os.name == "nt" else "prio_state_harness")
        build = subprocess.run(
            [compiler, "-O2", "-std=c11", "-o", exe,
             os.path.join(os.path.dirname(__file__), "prio_state_harness.c")],
            capture_output=True, text=True,
        )
        if build.returncode != 0:
            print("FAIL: state harness did not compile", file=sys.stderr)
            print(build.stderr, file=sys.stderr)
            return 1
        run = subprocess.run(
            [exe], input="\n".join(f"{m} {lo} {hi}" for m, lo, hi in cases) + "\n",
            capture_output=True, text=True,
        )
        if run.returncode != 0:
            print("FAIL: state harness exited", run.returncode, file=sys.stderr)
            return 1
        c_out = [tuple(int(v) for v in line.split()) for line in run.stdout.splitlines()]

    for i, ((mode, lo, hi), c) in enumerate(zip(cases, c_out)):
        st = prio_canonicalize(mode, lo, hi)
        py = (st["mode"], st["lo"], st["hi"], st["count"], *st["keys"][:st["count"]])
        if c != py:
            print(f"FAIL state {i} ({mode},{lo},{hi}): C={c} Python={py}", file=sys.stderr)
            return 1
        keys = c[4:]
        assert len(keys) <= PRIO_MAX_KEYS
        assert len(set(keys)) == len(keys)
        assert all(k < 84 for k in keys)
        if c[0] == 0:
            assert not keys

    print(
        f"\nprio check: OK (C and Python identical; boost falls "
        f"{ratios[0]:.2f}x -> {ratios[-1]:.2f}x from 1 to 13 priority columns; "
        f"{len(cases)} canonicalisation cases)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
