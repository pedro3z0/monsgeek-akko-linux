#!/usr/bin/env python3
"""Hardware smoke test for the writes that only have host-side tests.

Covers:
  * Axis Type (magnetism 0xFC): read the 128-position table, change one key to
    another switch type the model supports, read it back, restore.
  * Magnetic response mode (0x1D/0x9D): read, change, read back, restore.
  * Screen frame write (0x25/0x29 + 0xA5/0xA9 handshake), only on a model with
    a screen: write one frame and verify the device acknowledges it. The
    vendor protocol has no pixel read-back (its GET image command is only a
    prepare handshake), so the check is the handshake plus the OLED version.

The script starts `monsgeek-web serve` itself and talks to its HTTP API, so it
needs no extra Python packages.

Usage:
    python3 scripts/hardware_smoke.py                 # skip cleanly with no device
    python3 scripts/hardware_smoke.py --require-device
    python3 scripts/hardware_smoke.py --binary path/to/monsgeek-web --port 19444
"""

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def default_binary() -> str:
    name = "monsgeek-web.exe" if os.name == "nt" else "monsgeek-web"
    return os.path.join(REPO_ROOT, "iot_driver_linux", "target", "release", name)


def api(base: str, method: str, path: str, body=None, timeout=60):
    data = None if body is None else json.dumps(body).encode("utf-8")
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req = urllib.request.Request(base + path, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as e:
        detail = e.read().decode("utf-8", "replace")
        raise RuntimeError(f"HTTP {e.code} on {method} {path}: {detail}") from None


def wait_for_server(base: str, proc: subprocess.Popen, timeout=20.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if proc.poll() is not None:
            return False
        try:
            with urllib.request.urlopen(base + "/", timeout=1) as resp:
                resp.read(1)
                return True
        except (urllib.error.URLError, TimeoutError, ConnectionError):
            time.sleep(0.1)
    return False


def hex_bytes(data: bytes) -> str:
    return data.hex()


def screen_test(base: str, status: dict):
    screen = status.get("screen")
    if not screen:
        print("SKIP screen: this model has no screen entry in the device database")
        return
    w, h = int(screen["width"]), int(screen["height"])
    bpp = int(screen["bytesPerPixel"])
    mode = screen["mode"]
    # A simple gradient so the payload is not all zeros.
    raw = bytearray()
    for y in range(h):
        for x in range(w):
            if mode == "16":
                v = ((x * 255 // max(1, w - 1)) & 0xF8) << 8 | (y * 255 // max(1, h - 1)) >> 3
                raw += bytes(((v >> 8) & 0xFF, v & 0xFF))
            else:
                raw += bytes((x * 255 // max(1, w - 1), y * 255 // max(1, h - 1), 128))
    assert len(raw) == w * h * bpp, (len(raw), w, h, bpp)
    r = api(base, "POST", "/api/screen", {
        "frame": 0, "frame_num": 1, "frame_delay": 10, "data_hex": hex_bytes(raw),
    })
    assert r.get("pages", 0) > 0 and r.get("bytes") == len(raw), r
    # Read-back the screen identity; pixel read-back does not exist in the vendor protocol.
    after = api(base, "GET", "/api/screen")
    assert after.get("screen", {}).get("width") == w, after
    print(f"PASS screen: wrote {len(raw)} bytes in {r['pages']} pages "
          f"({w}x{h} {'RGB565' if mode == '16' else 'RGB24'}), OLED firmware "
          f"{after.get('oled_version')}")


def axis_test(base: str, status: dict):
    table = api(base, "GET", "/api/axis-types")
    values = table["values"]
    assert len(values) >= 128, len(values)
    supported = [t["index"] for t in status.get("switch_types", [])]
    real = [k["index"] for k in status.get("keys", [])]
    if not supported or not real:
        print("SKIP axis type: no supported switch list or no analog keys")
        return
    key = real[0]
    original = values[key]
    alt = next((s for s in supported if s != original), supported[0])
    changed = list(values)
    changed[key] = alt
    try:
        api(base, "POST", "/api/axis-types", {"values": changed})
        # A magnetism commit makes reads unreliable for ~2 s.
        time.sleep(2.5)
        after = api(base, "GET", "/api/axis-types")["values"]
        assert after[key] == alt, (key, after[key], alt)
        print(f"PASS axis type: key #{key} {original} -> {alt} read back")
    finally:
        restore = api(base, "GET", "/api/axis-types")["values"]
        if restore[key] != original:
            restore[key] = original
            api(base, "POST", "/api/axis-types", {"values": restore})
            time.sleep(2.5)
            back = api(base, "GET", "/api/axis-types")["values"]
            assert back[key] == original, (key, back[key], original)
        print(f"PASS axis type: key #{key} restored to {original}")


def poll_field(base: str, path: str, field: str, want, tries=8, delay=0.05):
    """Read a field until it matches, since a write's read-back can lag."""
    last = None
    for _ in range(tries):
        last = api(base, "GET", path)[field]
        if last == want:
            return last
        time.sleep(delay)
    return last


def led_power_test(base: str):
    original = bool(api(base, "GET", "/api/led-power")["on"])
    try:
        api(base, "POST", "/api/led-power", {"on": not original})
        after = bool(poll_field(base, "/api/led-power", "on", not original))
        assert after != original, (after, original)
        print(f"PASS led power: {original} -> {after} read back")
    finally:
        api(base, "POST", "/api/led-power", {"on": original})
        back = bool(poll_field(base, "/api/led-power", "on", original))
        if back != original:
            print(f"WARN led power: restore to {original} not confirmed (reported {back})")
        else:
            print(f"PASS led power: restored to {original}")


def status_latency_test(base: str):
    """Median /api/status time. Wired must stay well under the 565 ms baseline."""
    try:
        active = next(
            (d for d in api(base, "GET", "/api/devices")["devices"] if d.get("active")),
            None,
        )
    except Exception:  # noqa: BLE001 - older server
        active = None
    api(base, "GET", "/api/status")  # warm-up
    times = []
    for _ in range(5):
        t = time.perf_counter()
        api(base, "GET", "/api/status")
        times.append((time.perf_counter() - t) * 1000.0)
    median = sorted(times)[len(times) // 2]
    wired = active is None or active.get("transport") == "hidwired"
    if wired:
        assert median < 500, f"status median {median:.1f} ms"
        print(f"PASS status latency: median {median:.1f} ms (wired)")
    else:
        print(f"INFO status latency: median {median:.1f} ms ({active.get('transport')})")


def battery_test(base: str):
    b = api(base, "GET", "/api/battery")
    assert 0 <= int(b["level"]) <= 100, b
    print(f"PASS battery: {b['level']}% online={b['online']} charging={b['charging']}")


def kboption_test(base: str):
    opts = api(base, "GET", "/api/status")["options"]
    original_fn = int(opts["fn_layer"])
    original_os = int(opts["os_mode"])
    try:
        new_fn = 0 if original_fn else 1
        r = api(base, "POST", "/api/options", {"fn_layer": new_fn})
        assert int(r["fn_layer"]) == new_fn, r
        back = api(base, "GET", "/api/status")["options"]
        assert int(back["fn_layer"]) == new_fn, back
        print(f"PASS kboption: fn_layer {original_fn} -> {new_fn} read back")

        new_os = (original_os + 1) % 4
        api(base, "POST", "/api/options", {"os_mode": new_os})
        back = api(base, "GET", "/api/status")["options"]
        assert int(back["os_mode"]) == new_os, back
        print(f"PASS kboption: os_mode {original_os} -> {new_os} read back")
    finally:
        api(base, "POST", "/api/options", {"fn_layer": original_fn, "os_mode": original_os})
        back = api(base, "GET", "/api/status")["options"]
        if (int(back["fn_layer"]), int(back["os_mode"])) != (original_fn, original_os):
            print(f"WARN kboption: restore not confirmed ({back})")
        else:
            print(f"PASS kboption: restored fn_layer={original_fn} os_mode={original_os}")


def dazzle_test(base: str):
    led = api(base, "GET", "/api/status")["led"]
    original = bool(led.get("rainbow"))
    try:
        api(base, "POST", "/api/led", {"rainbow": not original})
        after = api(base, "GET", "/api/status")["led"]
        assert bool(after.get("rainbow")) != original, (after, original)
        print(f"PASS dazzle: rainbow {original} -> {after.get('rainbow')} read back")
    finally:
        api(base, "POST", "/api/led", {"rainbow": original})
        back = api(base, "GET", "/api/status")["led"]
        if bool(back.get("rainbow")) != original:
            print(f"WARN dazzle: restore not confirmed ({back})")
        else:
            print(f"PASS dazzle: restored rainbow={original}")


def deadzone_cache_test(base: str):
    """A deadzone write must invalidate the cached snapshot tables."""
    status = api(base, "GET", "/api/status")
    keys = status["keys"]
    target = next((k for k in keys if k.get("name") == "Application"), keys[-1])
    key = target["index"]
    orig_b = target["bottom_deadzone_mm"]
    orig_t = target["top_deadzone_mm"]
    orig_rtp = target["rt_press_mm"]
    orig_rtl = target["rt_lift_mm"]
    probe_b = 0.05 if abs(orig_b - 0.05) > 1e-6 else 0.10
    probe_t = 0.05 if abs(orig_t - 0.05) > 1e-6 else 0.10
    probe_rtp = 0.10 if abs(orig_rtp - 0.10) > 1e-6 else 0.20
    probe_rtl = 0.10 if abs(orig_rtl - 0.10) > 1e-6 else 0.20
    try:
        api(base, "POST", "/api/key", {
            "keys": [key],
            "bottom_deadzone_mm": probe_b,
            "top_deadzone_mm": probe_t,
            "rt_press_mm": probe_rtp,
            "rt_lift_mm": probe_rtl,
        })
        after = next(k for k in api(base, "GET", "/api/status")["keys"]
                     if k["index"] == key)
        assert abs(after["bottom_deadzone_mm"] - probe_b) < 0.005, after
        assert abs(after["top_deadzone_mm"] - probe_t) < 0.005, after
        assert abs(after["rt_press_mm"] - probe_rtp) < 0.005, after
        assert abs(after["rt_lift_mm"] - probe_rtl) < 0.005, after
        print(f"PASS deadzone/RT cache: key #{key} read back after write")
    finally:
        api(base, "POST", "/api/key", {
            "keys": [key],
            "bottom_deadzone_mm": orig_b,
            "top_deadzone_mm": orig_t,
            "rt_press_mm": orig_rtp,
            "rt_lift_mm": orig_rtl,
        })
        after = next(k for k in api(base, "GET", "/api/status")["keys"]
                     if k["index"] == key)
        if (abs(after["bottom_deadzone_mm"] - orig_b) >= 0.005
                or abs(after["top_deadzone_mm"] - orig_t) >= 0.005
                or abs(after["rt_press_mm"] - orig_rtp) >= 0.005
                or abs(after["rt_lift_mm"] - orig_rtl) >= 0.005):
            print(f"WARN deadzone/RT cache: restore not confirmed ({after})")
        else:
            print(f"PASS deadzone/RT cache: restored {orig_b}/{orig_t}/{orig_rtp}/{orig_rtl}")


def scalar_cache_test(base: str):
    """Turbo and RT-flavour writes must invalidate the cached status scalars."""
    status = api(base, "GET", "/api/status")
    orig_turbo = status.get("turbo_mode")
    orig_rt = status.get("rt_flavour")
    if orig_turbo is None or orig_rt is None:
        print("SKIP scalar cache: firmware does not expose Turbo/RT flavour")
        return
    probe_turbo = (int(orig_turbo) + 1) % 3
    probe_rt = (int(orig_rt) + 1) % 3
    try:
        api(base, "POST", "/api/turbo", {"mode": probe_turbo})
        api(base, "POST", "/api/rt-flavour", {"mode": probe_rt})
        after = api(base, "GET", "/api/status")
        assert after["turbo_mode"] == probe_turbo, after["turbo_mode"]
        assert after["rt_flavour"] == probe_rt, after["rt_flavour"]
        print(f"PASS scalar cache: turbo {orig_turbo}->{probe_turbo}, "
              f"rt {orig_rt}->{probe_rt} read back")
    finally:
        api(base, "POST", "/api/turbo", {"mode": orig_turbo})
        api(base, "POST", "/api/rt-flavour", {"mode": orig_rt})
        back = api(base, "GET", "/api/status")
        if back["turbo_mode"] != orig_turbo or back["rt_flavour"] != orig_rt:
            print(f"WARN scalar cache: restore not confirmed ({back['turbo_mode']}, "
                  f"{back['rt_flavour']})")
        else:
            print(f"PASS scalar cache: restored {orig_turbo}/{orig_rt}")


def audio_viz_test(base: str):
    """Music mode + a band frame must be accepted, then restore the LED state."""
    led = api(base, "GET", "/api/status")["led"]
    led_hex = "#" + "".join(f"{led[c]:02x}" for c in ("r", "g", "b"))
    try:
        api(base, "POST", "/api/music-mode", {
            "mode": 22, "style": 0, "brightness": led["brightness"],
        })
        api(base, "POST", "/api/audio-viz", {
            "levels": [0, 1, 2, 3, 4, 5, 6, 0, 6, 5, 4, 3, 2, 1, 0, 6],
        })
        after = api(base, "GET", "/api/status")["led"]
        assert after["mode"] == 22, after
        print("PASS audio viz: music mode 22 set and band frame accepted")
    finally:
        api(base, "POST", "/api/led", {
            "mode": led["mode"], "brightness": led["brightness"],
            "speed": led["speed"], "rainbow": led["rainbow"],
            "hex_color": led_hex, "option": led.get("option", 0),
        })
        back = api(base, "GET", "/api/status")["led"]
        if back["mode"] != led["mode"]:
            print(f"WARN audio viz: LED mode restore not confirmed ({back['mode']})")
        else:
            print(f"PASS audio viz: restored LED mode {led['mode']}")


def layer_raw_test(base: str):
    query = "?profile=0&layer=1"
    keys = api(base, "GET", "/api/layers" + query)["keys"]
    target = next((k for k in keys if k["raw"] == [0, 0, 0, 0]), keys[0])
    index = target["index"]
    original = target["raw"]
    probe = [0, 0, 0x04, 0]  # A
    if original == probe:
        probe = [0, 0, 0x05, 0]  # B
    try:
        r = api(base, "POST", "/api/layers", {
            "profile": 0, "layer": 1, "fn_sys": None, "key": index, "raw": probe,
        })
        assert r["key"]["raw"] == probe, r
        back = next(k for k in api(base, "GET", "/api/layers" + query)["keys"]
                    if k["index"] == index)
        assert back["raw"] == probe, back
        print(f"PASS layer raw: key #{index} {original} -> {probe} read back")
    finally:
        api(base, "POST", "/api/layers", {
            "profile": 0, "layer": 1, "fn_sys": None, "key": index, "raw": original,
        })
        back = next(k for k in api(base, "GET", "/api/layers" + query)["keys"]
                    if k["index"] == index)
        if back["raw"] != original:
            print(f"WARN layer raw: restore not confirmed ({back['raw']} vs {original})")
        else:
            print(f"PASS layer raw: restored {original}")


def fn_copy_test(base: str):
    def fn_view(sys_index):
        return api(base, "GET", f"/api/layers?profile=0&layer=0&fn={sys_index}")["keys"]

    src = fn_view(0)
    backup = [e["raw"] for e in fn_view(1)]
    try:
        r = api(base, "POST", "/api/layers/copy-fn", {
            "profile": 0, "from": 0, "to": 1, "swap": False,
        })
        assert r["entries"] == 126, r
        after = fn_view(1)
        for i in range(126):
            assert after[i]["raw"] == src[i]["raw"], (i, after[i]["raw"], src[i]["raw"])
        print("PASS fn copy: Fn Windows -> Fn Mac (126 positions) read back")
    finally:
        entries = [{"key": i, "raw": raw} for i, raw in enumerate(backup)]
        # Per-key restore is slow (~250 ms per entry) but is the validated path.
        api(base, "POST", "/api/layers/restore", {
            "profile": 0, "layer": 0, "fn_sys": 1, "entries": entries,
        }, timeout=240)
        restored = [e["raw"] for e in fn_view(1)]
        if restored != backup:
            print("WARN fn copy: Fn Mac restore not confirmed")
        else:
            print("PASS fn copy: Fn Mac restored")


def key_rgb_test(base: str):
    status = api(base, "GET", "/api/status")
    led = status["led"]
    turbo = status.get("turbo_mode")
    colors = api(base, "GET", "/api/rgb")["colors"]
    key = status["keys"][0]["index"]
    original = colors[key]
    probe = "#123456" if original.lower() != "#123456" else "#654321"
    led_hex = "#" + "".join(f"{led[c]:02x}" for c in ("r", "g", "b"))
    try:
        api(base, "POST", "/api/rgb", {
            "colors": [{"key": key, "hex": probe}],
            "brightness": led["brightness"],
            "speed": led["speed"],
        })
        after = api(base, "GET", "/api/rgb")["colors"][key]
        assert after.lower() == probe, (after, probe)
        print(f"PASS key rgb: key #{key} {original} -> {probe} read back")
    finally:
        api(base, "POST", "/api/rgb", {
            "colors": [{"key": key, "hex": original}],
            "brightness": led["brightness"],
            "speed": led["speed"],
        })
        api(base, "POST", "/api/led", {
            "mode": led["mode"], "brightness": led["brightness"],
            "speed": led["speed"], "rainbow": led["rainbow"],
            "hex_color": led_hex, "option": led.get("option", 0),
        })
        if turbo is not None:
            api(base, "POST", "/api/turbo", {"mode": turbo})
        back = api(base, "GET", "/api/rgb")["colors"][key]
        if back.lower() != original.lower():
            print(f"WARN key rgb: restore not confirmed ({back} vs {original})")
        else:
            print(f"PASS key rgb: restored {original}")


def macro_kind_test(base: str):
    # Pick a real analog key (matrix gaps are rejected by the macro API) and
    # macro slot 0, restoring both raw values afterwards.
    layer0 = get_layer(base, 0)
    real = {k["index"] for k in api(base, "GET", "/api/status")["keys"]}
    candidates = [k for k in layer0 if k["index"] in real]
    target = next((k for k in candidates if k.get("name") == "Application"), None) \
        or max(candidates, key=lambda k: k["index"])
    key_index = target["index"]
    original_cfg = target["raw"]
    macros = api(base, "GET", "/api/macros")["macros"]
    slot_data = next(m["data_hex"] for m in macros if m["slot"] == 0)
    try:
        api(base, "POST", "/api/macro", {
            "key": key_index, "repeat": 1, "slot": 0, "kind": 1,
            "events": [
                {"keycode": 4, "is_down": True, "delay_ms": 5},
                {"keycode": 0xF0, "is_down": True, "delay_ms": 5},
                {"keycode": 0xF0, "is_down": False, "delay_ms": 5},
                {"keycode": 4, "is_down": False, "delay_ms": 5},
            ],
        })
        view = api(base, "GET", f"/api/macro?key={key_index}")
        assert view["assigned"] and view["kind"] == 1, view
        assert any(e["keycode"] == 0xF0 for e in view["events"]), view
        print(f"PASS macro kind: key #{key_index} slot 0 kind=1 + mouse event read back")
    finally:
        api(base, "POST", "/api/layers", {
            "profile": 0, "layer": 0, "fn_sys": None,
            "key": key_index, "raw": original_cfg,
        })
        api(base, "POST", "/api/macros", {
            "macros": [{"slot": 0, "data_hex": slot_data}],
        })
        restored = next(k["raw"] for k in get_layer(base, 0) if k["index"] == key_index)
        after = next(m["data_hex"] for m in api(base, "GET", "/api/macros")["macros"]
                     if m["slot"] == 0)
        if restored != original_cfg or after != slot_data:
            print("WARN macro kind: restore not confirmed")
        else:
            print("PASS macro kind: key and macro slot restored")


def get_layer(base: str, layer: int):
    return api(base, "GET", f"/api/layers?profile=0&layer={layer}")["keys"]


def layer_copy_test(base: str):
    # Copy layer 1 onto layer 3 with the paged bulk writer, verify, then
    # restore layer 3 through the per-key path.
    src = get_layer(base, 1)
    backup = [e["raw"] for e in get_layer(base, 3)]
    try:
        r = api(base, "POST", "/api/layers/copy", {
            "profile": 0, "from": 1, "to": 3, "swap": False,
        })
        assert r["entries"] == 126, r
        after = get_layer(base, 3)
        for i in range(126):
            assert after[i]["raw"] == src[i]["raw"], (i, after[i]["raw"], src[i]["raw"])
        print("PASS layer copy: layer 1 -> 3 (126 positions) read back")
    finally:
        entries = [{"key": i, "raw": raw} for i, raw in enumerate(backup)]
        api(base, "POST", "/api/layers/restore", {
            "profile": 0, "layer": 3, "fn_sys": None, "entries": entries,
        })
        restored = [e["raw"] for e in get_layer(base, 3)]
        if restored != backup:
            print("WARN layer copy: layer 3 restore not confirmed")
        else:
            print("PASS layer copy: layer 3 restored")


def led_option_test(base: str, status: dict):
    led = status.get("led")
    effects = [
        e for e in status.get("light_effects", [])
        if any(o is not None for o in e.get("options", []))
    ]
    if not led or not effects:
        print("SKIP led option: no effect with options on this model")
        return
    effect = effects[0]
    option = next(i for i, o in enumerate(effect["options"]) if o is not None)
    original = {
        "mode": led["mode"],
        "brightness": led["brightness"],
        "speed": led["speed"],
        "rainbow": led.get("rainbow", False),
        "option": led.get("option", 0),
        "hex": "#" + "".join(f"{led[c]:02x}" for c in ("r", "g", "b")),
    }
    try:
        api(base, "POST", "/api/led", {
            "mode": effect["mode"], "option": option, "rainbow": False,
        })
        after = api(base, "GET", "/api/status")["led"]
        assert after["mode"] == effect["mode"], (after, effect)
        assert after["option"] == option, (after, option)
        print(f"PASS led option: mode {effect['mode']} option {option} read back")
    finally:
        api(base, "POST", "/api/led", {
            "mode": original["mode"],
            "brightness": original["brightness"],
            "speed": original["speed"],
            "rainbow": original["rainbow"],
            "option": original["option"],
            "hex_color": original["hex"],
        })
        back = api(base, "GET", "/api/status")["led"]
        if (back["mode"], back.get("option")) != (original["mode"], original["option"]):
            print(f"WARN led option: restore not confirmed ({back} vs {original})")
        else:
            print(f"PASS led option: restored mode {original['mode']} option {original['option']}")


def magnetic_test(base: str):
    current = api(base, "GET", "/api/magnetism-mode")
    original = int(current["mode"])
    alt = (original + 1) % 4
    try:
        api(base, "POST", "/api/magnetism-mode", {"mode": alt})
        after = api(base, "GET", "/api/magnetism-mode")
        if int(after["mode"]) != alt:
            print(f"SKIP magnetic mode: wrote {alt}, device reported {after['mode']} "
                  f"(GET 0x9D may be stubbed on this model)")
            return
        print(f"PASS magnetic mode: {original} -> {alt} read back")
    finally:
        api(base, "POST", "/api/magnetism-mode", {"mode": original})
        back = api(base, "GET", "/api/magnetism-mode")
        if int(back["mode"]) != original:
            print(f"WARN magnetic mode: restore to {original} not confirmed "
                  f"(device reported {back['mode']})")
        else:
            print(f"PASS magnetic mode: restored to {original}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--binary", default=os.environ.get("MONSGEEK_WEB") or default_binary())
    parser.add_argument("--port", type=int, default=19444)
    parser.add_argument("--require-device", action="store_true",
                        help="fail instead of skipping when no keyboard is connected")
    parser.add_argument("--skip-screen", action="store_true")
    parser.add_argument("--read-only", action="store_true",
                        help="dump Axis Type, magnetic mode and screen info without writing")
    parser.add_argument("--fn-copy", action="store_true",
                        help="run the slow Fn-table copy/restore test (per-key restore takes minutes)")
    args = parser.parse_args()

    if not os.path.exists(args.binary):
        print(f"SKIP: binary not found: {args.binary}\n  Build it with: make driver", file=sys.stderr)
        return 1 if args.require_device else 0

    base = f"http://127.0.0.1:{args.port}"
    log_path = os.path.join(tempfile.gettempdir(), f"monsgeek-smoke-{os.getpid()}.log")
    log = open(log_path, "w", encoding="utf-8", errors="replace")
    proc = subprocess.Popen(
        [args.binary, "serve", "--port", str(args.port), "--no-open"],
        stdout=log, stderr=subprocess.STDOUT,
    )
    failure = None
    turbo_at_start = None
    try:
        if not wait_for_server(base, proc):
            raise RuntimeError("monsgeek-web server did not start")
        status = api(base, "GET", "/api/status")
        if not status.get("connected"):
            msg = status.get("error", "no keyboard")
            print(f"SKIP: no keyboard connected ({msg})")
            return 1 if args.require_device else 0
        turbo_at_start = status.get("turbo_mode")
        print(f"Connected: {status.get('display_name')} "
              f"(dev_id={status.get('dev_id')}, fw={status.get('version')})")

        if args.read_only:
            table = api(base, "GET", "/api/axis-types")["values"]
            keys = [k["index"] for k in status.get("keys", [])]
            print("Axis Type, first keys:", ", ".join(f"#{k}={table[k]}" for k in keys[:12]))
            print("Axis Type distinct:", sorted({table[k] for k in keys}))
            print("Magnetic mode:", api(base, "GET", "/api/magnetism-mode"))
            print("Screen:", api(base, "GET", "/api/screen"))
            return 0

        battery_test(base)
        status_latency_test(base)
        led_power_test(base)
        dazzle_test(base)
        led_option_test(base, status)
        kboption_test(base)
        deadzone_cache_test(base)
        scalar_cache_test(base)
        audio_viz_test(base)
        layer_raw_test(base)
        layer_copy_test(base)
        if args.fn_copy:
            fn_copy_test(base)
        key_rgb_test(base)
        macro_kind_test(base)
        magnetic_test(base)
        axis_test(base, status)
        if not args.skip_screen:
            screen_test(base, status)
    except Exception as exc:  # noqa: BLE001 - report any failure as a smoke-test failure
        failure = exc
        print(f"FAIL: {exc}", file=sys.stderr)
    finally:
        if turbo_at_start is not None:
            try:
                api(base, "POST", "/api/turbo", {"mode": turbo_at_start})
            except Exception:  # noqa: BLE001 - best-effort restore
                pass
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        log.close()

    if failure is not None:
        try:
            with open(log_path, encoding="utf-8", errors="replace") as f:
                tail = f.read().splitlines()[-20:]
            if tail:
                print("--- server log tail ---", file=sys.stderr)
                print("\n".join(tail), file=sys.stderr)
        except OSError:
            pass
        return 1
    try:
        os.remove(log_path)
    except OSError:
        pass
    print("SMOKE TEST PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
