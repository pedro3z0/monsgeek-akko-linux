#!/usr/bin/env python3
"""Measure the depth at which a key actually releases.

The OS key state is the firmware's final output. Instead of polling the depth
API (which lags by up to one poll interval), this asks the server to record every
timestamped depth event while a thread timestamps the OS key transitions, then
aligns both streams on the first press. The release threshold is reported as the
interval between the last depth while the key was down and the depth at which
the OS saw it go up.

Windows-only (GetAsyncKeyState), run while monsgeek-web is serving:

    python scripts/release_probe.py

It writes single-key trigger settings during the test and restores the
original values at the end.
"""

import ctypes
import json
import sys
import threading
import time
import urllib.request

BASE = 'http://127.0.0.1:19309'
KEY_INDEX = 9   # physical A
VK = 0x41       # logical A


def api(path, payload=None):
    data = None if payload is None else json.dumps(payload).encode()
    request = urllib.request.Request(
        BASE + path,
        data=data,
        headers={'Content-Type': 'application/json'},
        method='GET' if payload is None else 'POST',
    )
    with urllib.request.urlopen(request, timeout=20) as response:
        return json.load(response)


def key_settings():
    status = api('/api/status')
    return next(k for k in status['keys'] if k['index'] == KEY_INDEX)


def set_key(actuation=None, release=None):
    payload = {'keys': [KEY_INDEX]}
    if actuation is not None:
        payload['actuation_mm'] = actuation
    if release is not None:
        payload['release_mm'] = release
    api('/api/key', payload)


def record(seconds):
    """Trace depth on the server while timestamping OS key transitions."""
    user32 = ctypes.windll.user32
    transitions = []
    stop = threading.Event()

    def watch():
        last = None
        while not stop.is_set():
            down = bool(user32.GetAsyncKeyState(VK) & 0x8000)
            if last is not None and down != last:
                transitions.append((time.perf_counter(), down))
            last = down
            time.sleep(0.001)

    watcher = threading.Thread(target=watch, daemon=True)
    watcher.start()
    client_start = time.perf_counter()
    try:
        trace = api(f'/api/depth-trace?ms={int(seconds * 1000)}').get('samples', [])
    finally:
        stop.set()
        watcher.join()
    return client_start, [s for s in trace if s['index'] == KEY_INDEX], transitions


def depth_before_after(trace, target_ms):
    before = after = None
    for sample in trace:
        if sample['t_ms'] <= target_ms:
            before = sample
        else:
            after = sample
            break
    return before, after


def phase(label, actuation, release):
    set_key(actuation, release)
    time.sleep(0.5)
    print(f'\n[{label}] actuation={actuation:.2f} mm  release={release:.2f} mm')
    print('Press the key to the bottom and release it - any speed is fine, three times.')
    input('Press Enter when ready... ')
    client_start, trace, transitions = record(8)

    # Align the two clocks on the first press. The firmware fires exactly at the
    # actuation point, so that is the ground truth: whatever depth the trace
    # shows at the OS press is the depth-stream lag, and looking up the release
    # at the aligned time corrects for it. No slow lift needed.
    offset_ms = 0.0
    first_down = next((t for t, down in transitions if down), None)
    act_raw = int(actuation * 100)
    first_rise = next((s['t_ms'] for s in trace if s['depth_raw'] >= act_raw), None)
    if first_down is not None and first_rise is not None:
        offset_ms = (first_down - client_start) * 1000.0 - first_rise

    print(f'  trace events: {len(trace)}  os transitions: {len(transitions)}  '
          f'clock offset: {offset_ms:.0f} ms')
    for number, (stamp, down) in enumerate(transitions, 1):
        target = (stamp - client_start) * 1000.0 - offset_ms
        before, after = depth_before_after(trace, target)
        lo = min((before or {}).get('depth_raw', 0), (after or {}).get('depth_raw', 0)) / 100
        hi = max((before or {}).get('depth_raw', 0), (after or {}).get('depth_raw', 0)) / 100
        kind = 'press  ' if down else 'release'
        print(f'  {kind} #{number}: threshold between {lo:.2f} and {hi:.2f} mm')


def main():
    original = key_settings()
    print(f'Connected: key {original["name"]} act={original["actuation_mm"]:.2f} '
          f'release={original["release_mm"]:.2f}')
    try:
        phase('absolute-vs-band A', 2.0, 2.8)
        phase('absolute-vs-band B', 2.0, 1.5)
        phase('absolute-vs-band C', 2.0, 1.0)
    finally:
        set_key(original['actuation_mm'], original['release_mm'])
        print('\nOriginal settings restored.')


if __name__ == '__main__':
    sys.exit(main())
