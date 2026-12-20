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
ENC = 1 << 2
HAS_TOPDZ = 1 << 3
XOR = 0xA5A5A5A5
FF = 0xFFFFFFFF
TOPDZ_KEYS = 84
TOPDZ_WORDS = (TOPDZ_KEYS + 1) // 2
DEFAULTS = (2, 0, 0, 0, 0)


def encode_payload(v):
    """Mirror of cfg_nvs_encode_payload: never equal to the erased word."""
    return v ^ XOR


def top_hash(top):
    """FNV-1a over the top-deadzone table, mirrored in cfg_nvs_harness.c."""
    h = 2166136261
    for v in top:
        h = ((h ^ v) * 16777619) & 0xFFFFFFFF
    return h


def record_words(header):
    return 3 + (TOPDZ_WORDS if header & HAS_TOPDZ else 0)


def record_complete(words, count, i):
    n = record_words(words[i])
    if i + n > count:
        return False
    return all(words[i + k] != FF for k in range(1, n))


def parse(words, count, defaults=DEFAULTS):
    turbo, rt, prio, lo, hi = defaults
    top = [0] * TOPDZ_KEYS
    i = 0
    while i < count:
        w = words[i]
        if w == FF:
            break
        if (w & 0xFFFF0000) == MAGIC and record_complete(words, count, i):
            tv = w & 3
            turbo = tv if tv <= 2 else 2
            rtv = (w >> 4) & 3
            rt = 0 if rtv > 2 else rtv
            prio = (w >> 8) & 0xFF
            lo = words[i + 1]
            hi = words[i + 2]
            if w & ENC:
                lo ^= XOR
                hi ^= XOR
            top = [0] * TOPDZ_KEYS
            if w & HAS_TOPDZ:
                for j in range(TOPDZ_WORDS):
                    v = words[i + 3 + j]
                    if w & ENC:
                        v ^= XOR
                    top[j * 2] = v & 0xFFFF
                    top[j * 2 + 1] = (v >> 16) & 0xFFFF
            i += record_words(w)
        else:
            i += 1
    return turbo, rt, prio, lo, hi, top_hash(top)


def next_slot(words, count, need=3):
    i = 0
    while i < count:
        if words[i] == FF:
            if i + need > count:
                break
            # A partial erase can leave old programmed words after the hole:
            # appending there would expose them to the parser again.
            if any(w != FF for w in words[i:]):
                return 0, 1
            return i, 0
        if (words[i] & 0xFFFF0000) == MAGIC:
            if not record_complete(words, count, i):
                return 0, 1
            i += record_words(words[i])
        else:
            i += 1
    return 0, 1


def rt_flavour(rt):
    """Mirror of cfg_nvs_rt_flavour: keep 0..2, anything else is bounded."""
    return rt if rt <= 2 else 0


def record(turbo, lo, hi, rt=0, prio=0, top=None):
    words = [MAGIC | ENC | (HAS_TOPDZ if top is not None else 0)
             | (prio << 8) | (rt << 4) | turbo,
             encode_payload(lo), encode_payload(hi)]
    if top is not None:
        assert len(top) == TOPDZ_KEYS
        for j in range(0, TOPDZ_KEYS, 2):
            words.append(encode_payload(top[j] | (top[j + 1] << 16)))
    return words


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
    # Priority payload words equal to erased flash (0xFF padding of a short
    # mode-3 key list) go through the C harness too, not just the Python model.
    out.append(record(1, FF, FF, prio=3) + [FF] * 10)
    out.append(record(1, 0xFFFFFFFF, 0xFFFFFF00, prio=3) + [FF] * 10)
    # Extended records carrying the per-key top-deadzone table.
    top = [0] * TOPDZ_KEYS
    top[0], top[41], top[83] = 120, 5, 300
    out.append(record(2, 1, 2, top=top) + [FF] * 10)
    out.append(record(1, FF, FF, prio=3, top=top) + [FF] * 10)
    # A later short record must clear an earlier table.
    out.append(record(1, 1, 2, top=top) + record(1, 1, 2))
    # A torn extended record (last word erased) is ignored and forces an erase.
    out.append(record(1, 1, 2, top=top)[:-1] + [FF])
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
        need = 3 + (TOPDZ_WORDS if len(words) & 1 else 0)
        slot = next_slot(words, len(words), need)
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
    torn = record(1, 0xAAAA, 0xBBBB) + [MAGIC | 2, 0xCCCC, FF]
    assert parse(torn, len(torn))[:5] == (1, 0, 0, 0xAAAA, 0xBBBB)
    assert next_slot(torn, len(torn)) == (0, 1)

    # A power loss during the page erase can leave an erased hole in front of
    # old records. Appending at the hole would let the old suffix override the
    # new record, so the whole tail must be erased before appending.
    partial = [FF, 0x11111111, 0x22222222] + record(2, 0xCCCC, 0xDDDD)
    assert next_slot(partial, len(partial)) == (0, 1), \
        "an erased hole in front of old words must force an erase"
    # Why: a naive append of a 3-word record at the hole leaves the old header
    # at word 3, and the parser then prefers the stale values.
    naive = record(0, 1, 2) + partial[3:]
    assert parse(naive, len(naive))[3:5] == (0xCCCC, 0xDDDD)

    # A priority payload word equal to erased flash (the 0xFF padding of a
    # short mode-3 key list) must round-trip and must not look torn.
    for lo, hi in ((FF, FF), (0xFFFFFFFF, 0xFFFFFF00), (0, FF)):
        words = record(1, lo, hi, prio=3) + [FF] * 10
        assert parse(words, len(words))[3:5] == (lo, hi), (lo, hi)
        assert next_slot(words, len(words), 3) == (3, 0)
        # Only 10 words are free: a top-deadzone record does not fit.
        assert next_slot(words, len(words), 3 + TOPDZ_WORDS) == (0, 1)
    # Legacy records written verbatim (no ENC bit) still decode unchanged.
    legacy = [MAGIC | 1, 0x12345678, 0x9ABCDEF0]
    assert parse(legacy, 3)[3:5] == (0x12345678, 0x9ABCDEF0)
    assert parse(legacy, 3)[5] == top_hash([0] * TOPDZ_KEYS)

    # The top-deadzone table round-trips through an extended record and a later
    # short record clears it again.
    top = list(range(TOPDZ_KEYS))
    ext = record(2, 1, 2, top=top) + [FF] * (TOPDZ_WORDS + 10)
    assert parse(ext, len(ext))[5] == top_hash(top)
    assert next_slot(ext, len(ext), 3 + TOPDZ_WORDS) == (3 + TOPDZ_WORDS, 0)
    cleared = record(2, 1, 2, top=top) + record(2, 1, 2)
    assert parse(cleared, len(cleared))[5] == top_hash([0] * TOPDZ_KEYS)
    # A tail with less than a full extended record must force an erase.
    short_tail = record(2, 1, 2, top=top) + [FF] * 5
    assert next_slot(short_tail, len(short_tail), 3 + TOPDZ_WORDS) == (0, 1)
    assert next_slot(short_tail, len(short_tail), 3) == (3 + TOPDZ_WORDS, 0)

    print(
        f"cfg nvs model check: OK ({len(logs)} logs, C and Python identical; "
        "torn records ignored and force an erase)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
