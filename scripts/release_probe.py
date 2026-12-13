#!/usr/bin/env python3
"""Measure the depth at which a key actually releases.

The OS key state is the firmware's final output, so pairing it with the depth
stream shows where the firmware releases the key for a given release-point
setting. That distinguishes an absolute release point (release at `rel`) from a
hysteresis band (release at `act - rel`).

Windows-only (GetAsyncKeyState), run while monsgeek-web is serving:

    python scripts/release_probe.py

It writes single-key trigger settings during the test and restores the
original values at the end.
"""

import ctypes
import json
import sys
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
    with urllib.request.urlopen(request, timeout=10) as response:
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
    user32 = ctypes.windll.user32
    transitions = []
    last_down = None
    last_depth = None
    end = time.time() + seconds
    while time.time() < end:
        down = bool(user32.GetAsyncKeyState(VK) & 0x8000)
        try:
            samples = api('/api/depth?ms=30').get('samples', [])
        except Exception:  # noqa: BLE001 - a missed poll must not end the test
            samples = []
        for sample in samples:
            if sample['index'] == KEY_INDEX:
                last_depth = sample['depth_raw']
        if last_down is not None and down != last_down and last_depth is not None:
            transitions.append((down, last_depth))
        last_down = down
    return transitions


def phase(label, actuation, release):
    set_key(actuation, release)
    time.sleep(0.5)
    print(f'\n[{label}] actuation={actuation:.2f} mm  release={release:.2f} mm')
    print('Press and release the A key slowly three times, then let it rest.')
    input('Press Enter when ready... ')
    transitions = record(10)
    presses = [depth / 100 for down, depth in transitions if down]
    releases = [depth / 100 for down, depth in transitions if not down]
    print('  press depths   (mm):', [f'{v:.2f}' for v in presses])
    print('  release depths (mm):', [f'{v:.2f}' for v in releases])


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
    print('If release is absolute, the release depth tracks the configured value; '
          'if it is a band, it sits near actuation minus that value.')


if __name__ == '__main__':
    sys.exit(main())
