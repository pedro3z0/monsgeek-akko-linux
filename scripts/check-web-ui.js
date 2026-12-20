#!/usr/bin/env node
// Static checks for the embedded web UI (monsgeek-web/src/ui.html):
//   1. the <script> block parses as JavaScript;
//   2. no function is declared twice (the later declaration silently wins,
//      which is how the HID-usage loader once shadowed itself).
// No browser or device needed. Run from anywhere: node scripts/check-web-ui.js
const assert = require('assert');
const fs = require('fs');
const path = require('path');
const vm = require('vm');

const file = path.resolve(__dirname, '..', 'iot_driver_linux/monsgeek-web/src/ui.html');
const html = fs.readFileSync(file, 'utf8');
const open = html.indexOf('<script>');
const close = html.indexOf('</script>');
if (open < 0 || close < 0) {
  console.error('ui.html: no <script> block found');
  process.exit(1);
}
const script = html.slice(open + '<script>'.length, close);

let failed = false;
try {
  new vm.Script(script, { filename: 'ui.html script' });
  console.log('script syntax: OK');
} catch (e) {
  console.error('script syntax: FAIL', e.message);
  failed = true;
}

const fns = [...script.matchAll(/(?:async\s+)?function\s+([A-Za-z0-9_]+)/g)].map((m) => m[1]);
const seen = new Map();
for (const f of fns) seen.set(f, (seen.get(f) || 0) + 1);
const dupes = [...seen].filter(([, n]) => n > 1);
console.log('duplicate functions:', dupes.length ? dupes : 'none');
if (dupes.length) failed = true;

// Pull one function out of the UI script so its pure logic can be exercised
// without a browser. Matching braces is enough for the flat functions here.
function extractFunction(source, name) {
  const start = source.indexOf(`function ${name}(`);
  if (start < 0) return null;
  const brace = source.indexOf('{', start);
  let depth = 0;
  for (let i = brace; i < source.length; i++) {
    if (source[i] === '{') depth++;
    else if (source[i] === '}' && --depth === 0) return source.slice(start, i + 1);
  }
  return null;
}

// Same idea for a top-level `const NAME = { ... };` object literal.
function extractConst(source, name) {
  const start = source.indexOf(`const ${name} = {`);
  if (start < 0) return null;
  const brace = source.indexOf('{', start);
  let depth = 0;
  for (let i = brace; i < source.length; i++) {
    if (source[i] === '{') depth++;
    else if (source[i] === '}' && --depth === 0) {
      const end = source.indexOf(';', i);
      return source.slice(start, end + 1);
    }
  }
  return null;
}

// Extract `const NAME = ...;` when the value is an object OR an array.
function extractConstAny(source, name) {
  const start = source.indexOf(`const ${name} =`);
  if (start < 0) return null;
  let i = source.indexOf('=', start) + 1;
  while (i < source.length && !'{[('.includes(source[i])) i++;
  const opener = source[i];
  const closer = opener === '{' ? '}' : opener === '[' ? ']' : ')';
  let depth = 0;
  for (; i < source.length; i++) {
    if (source[i] === opener) depth++;
    else if (source[i] === closer && --depth === 0) {
      const end = source.indexOf(';', i);
      return source.slice(start, end + 1);
    }
  }
  return null;
}

try {
  const src = extractFunction(script, 'screenEncode');
  assert(src, 'screenEncode not found in ui.html');
  const screenEncode = vm.runInNewContext(src + '\nscreenEncode;');
  const px = (r, g, b) => [r, g, b, 255];
  const image = {
    width: 2,
    height: 2,
    data: Uint8ClampedArray.from([
      ...px(255, 0, 0), ...px(0, 255, 0),
      ...px(0, 0, 255), ...px(255, 255, 255),
    ]),
  };
  // The function runs in another vm realm, so its Array has a different
  // prototype; compare plain host arrays.
  const run = (...args) => Array.from(screenEncode(...args));
  // Row order: (0,0),(1,0),(0,1),(1,1) = red, green, blue, white.
  assert.deepStrictEqual(
    run(image, '16', 'row'),
    [0xF8, 0x00, 0x07, 0xE0, 0x00, 0x1F, 0xFF, 0xFF],
  );
  // Column order: (0,0),(0,1),(1,0),(1,1) = red, blue, green, white.
  assert.deepStrictEqual(
    run(image, '16', 'col'),
    [0xF8, 0x00, 0x00, 0x1F, 0x07, 0xE0, 0xFF, 0xFF],
  );
  // 24-bit keeps plain RGB order.
  assert.deepStrictEqual(
    run(image, '24', 'row'),
    [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255],
  );
  console.log('screenEncode: OK (RGB565 big-endian, column/row order, RGB24)');
} catch (e) {
  console.error('screenEncode: FAIL', e.message);
  failed = true;
}

try {
  const hsv = extractFunction(script, 'hsvToHex');
  const presetsFn = extractFunction(script, 'builtinLightPresets');
  assert(hsv && presetsFn, 'hsvToHex / builtinLightPresets not found');
  const lib = vm.runInNewContext(
    hsv + '\n' + presetsFn + '\n({ hsvToHex, builtinLightPresets });',
  );
  assert.strictEqual(lib.hsvToHex(0, 1, 1), '#ff0000');
  assert.strictEqual(lib.hsvToHex(120, 1, 1), '#00ff00');
  assert.strictEqual(lib.hsvToHex(240, 1, 1), '#0000ff');
  assert.strictEqual(lib.hsvToHex(360, 0, 1), '#ffffff');

  const keys = Array.from({ length: 84 }, (_, i) => i);
  const presets = lib.builtinLightPresets(keys);
  const names = Object.keys(presets);
  assert(names.length >= 5, 'expected at least five built-in effects');
  for (const name of names) {
    const p = presets[name];
    assert(Array.isArray(p.frames) && p.frames.length >= 1 && p.frames.length <= 16,
      `${name}: frame count`);
    assert(p.fps >= 1 && p.fps <= 30, `${name}: fps`);
    for (const frame of p.frames) {
      assert.deepStrictEqual(
        Array.from(Object.keys(frame)).map(Number).sort((a, b) => a - b),
        keys,
        `${name}: every key is present`,
      );
      for (const hex of Object.values(frame)) {
        assert(/^#[0-9a-f]{6}$/.test(hex), `${name}: bad color ${hex}`);
      }
    }
  }
  // The wave must actually animate and vary across columns.
  const wave = presets["Wave"];
  assert.notDeepStrictEqual(wave.frames[0], wave.frames[1], 'Wave frames differ');
  assert.notStrictEqual(wave.frames[0][0], wave.frames[0][6], 'Wave varies by column');
  console.log(
    `builtinLightPresets: OK (${names.map(n => `${n}:${presets[n].frames.length}f`).join(', ')})`,
  );
} catch (e) {
  console.error('builtinLightPresets: FAIL', e.message);
  failed = true;
}

try {
  const hsv = extractFunction(script, 'hsvToHex');
  const effectsFn = extractFunction(script, 'screenEffectPresets');
  assert(hsv && effectsFn, 'hsvToHex / screenEffectPresets not found');
  const lib = vm.runInNewContext(
    hsv + '\n' + effectsFn + '\n({ screenEffectPresets });',
  );
  const w = 16;
  const h = 8;
  const presets = lib.screenEffectPresets(w, h);
  const names = Object.keys(presets);
  assert(names.length >= 4, 'expected at least four screen effects');
  for (const name of names) {
    const p = presets[name];
    assert(Array.isArray(p.frames) && p.frames.length >= 1 && p.frames.length <= 16,
      `${name}: frame count`);
    assert(p.fps >= 1 && p.fps <= 30, `${name}: fps`);
    for (const frame of p.frames) {
      assert.strictEqual(frame.width, w, `${name}: width`);
      assert.strictEqual(frame.height, h, `${name}: height`);
      assert.strictEqual(frame.data.length, w * h * 4, `${name}: RGBA length`);
      for (let i = 3; i < frame.data.length; i += 4) {
        assert.strictEqual(frame.data[i], 255, `${name}: opaque alpha`);
      }
      assert(frame.data.some((v, i) => i % 4 !== 3 && v !== 0), `${name}: has color`);
    }
    if (p.frames.length > 1) {
      assert.notDeepStrictEqual(
        Array.from(p.frames[0].data),
        Array.from(p.frames[1].data),
        `${name}: animates`,
      );
    }
  }
  console.log(
    `screenEffectPresets: OK (${names.map(n => `${n}:${presets[n].frames.length}f`).join(', ')})`,
  );
} catch (e) {
  console.error('screenEffectPresets: FAIL', e.message);
  failed = true;
}

try {
  const src = extractFunction(script, 'advancedKeyConfig');
  assert(src, 'advancedKeyConfig not found');
  const fn = vm.runInNewContext(src + '\nadvancedKeyConfig;');
  assert.deepStrictEqual(Array.from(fn('rapid_fire')), [11, 0, 0, 0]);
  assert.deepStrictEqual(Array.from(fn('disable_key')), [0, 0, 0, 0]);
  assert.strictEqual(fn('dks'), null);
  console.log('advancedKeyConfig: OK (rapid_fire [11,0,0,0], disable_key [0,0,0,0])');
} catch (e) {
  console.error('advancedKeyConfig: FAIL', e.message);
  failed = true;
}

try {
  const build = extractFunction(script, 'buildProfileBackup');
  const parse = extractFunction(script, 'parseProfileBackup');
  const consts = [
    script.match(/const PROFILE_SCHEMA = .*?;/)?.[0],
    script.match(/const PROFILE_SCHEMA_VERSION = \d+;/)?.[0],
  ].filter(Boolean).join('\n');
  assert(build && parse && consts, 'profile backup helpers not found');
  const lib = vm.runInNewContext(
    consts + '\n' + build + '\n' + parse + '\n({ buildProfileBackup, parseProfileBackup });',
  );
  const backup = lib.buildProfileBackup({
    profile: 2,
    layers: { km0: [[0, 0, 4, 0]], fn0: [[10, 9, 0, 0]] },
    settings: { rt_flavour: 1 },
    axisTypes: [0, 1, 5],
    macros: [{ slot: 0, data_hex: '0000' }],
    lightFrames: [{ 9: '#ff0000' }],
    lightFrame: 0,
    device: { devId: 2304, name: 'FUN60 PRO' },
  });
  assert.strictEqual(backup.schema, 'monsgeek-profile');
  assert.strictEqual(backup.schemaVersion, 2);
  const parsed = lib.parseProfileBackup(JSON.parse(JSON.stringify(backup)));
  assert.strictEqual(parsed.profile, 2);
  assert.deepStrictEqual(Array.from(parsed.axisTypes), [0, 1, 5]);
  assert.strictEqual(parsed.macros[0].slot, 0);
  assert.strictEqual(parsed.lightFrames[0][9], '#ff0000');
  // Legacy schema-less backup still loads.
  const legacy = lib.parseProfileBackup({ profile: 1, layers: { fn0: [[10, 9, 0, 0]] }, settings: {} });
  assert.strictEqual(legacy.axisTypes, null);
  assert.strictEqual(legacy.macros, null);
  // Reject a foreign schema, a newer version and a file without layers.
  assert.throws(() => lib.parseProfileBackup({ schema: 'other', layers: {} }));
  assert.throws(() => lib.parseProfileBackup({ schema: 'monsgeek-profile', schemaVersion: 99, layers: {} }));
  assert.throws(() => lib.parseProfileBackup({ profile: 1 }));
  console.log('profileBackup: OK (schema v2 round-trip, legacy accept, bad schema/version rejected)');
} catch (e) {
  console.error('profileBackup: FAIL', e.message);
  failed = true;
}

try {
  const src = extractFunction(script, 'specialKeyFunctions');
  assert(src, 'specialKeyFunctions not found');
  const list = vm.runInNewContext(src + '\nspecialKeyFunctions;')();
  assert(list.length >= 20, `expected a real library, got ${list.length}`);
  const raws = new Set();
  const names = new Set();
  for (const entry of list) {
    assert(typeof entry.name === 'string' && entry.name, 'entry has a name');
    assert(!names.has(entry.name), `duplicate name ${entry.name}`);
    names.add(entry.name);
    const raw = Array.from(entry.raw);
    assert.strictEqual(raw.length, 4, `${entry.name}: 4 config bytes`);
    assert(raw.every((v) => Number.isInteger(v) && v >= 0 && v <= 255), `${entry.name}: bytes`);
    const key = raw.join(',');
    assert(!raws.has(key), `duplicate raw config ${key}`);
    raws.add(key);
  }
  for (const type of [1, 2, 3, 6, 8, 13, 20, 22]) {
    assert(list.some((e) => Array.from(e.raw)[0] === type), `missing config type ${type}`);
  }
  console.log(`specialKeyFunctions: OK (${list.length} unique vendor functions)`);
} catch (e) {
  console.error('specialKeyFunctions: FAIL', e.message);
  failed = true;
}

try {
  const src = extractFunction(script, 'ledControlState');
  assert(src, 'ledControlState not found');
  const caps = vm.runInNewContext(src + '\nledControlState;');
  const none = caps(null);
  assert(none.speed && none.color && none.dazzle, 'no metadata keeps controls enabled');
  assert.deepStrictEqual(Array.from(none.options), []);
  assert.strictEqual(none.brightness_max, null);
  const limited = caps({ maxSpeed: 0, maxValue: 2, rgb: false, dazzle: false, options: ['a', null, 'b'] });
  assert(!limited.speed, 'maxSpeed 0 disables speed');
  assert(!limited.color, 'rgb false disables color');
  assert(!limited.dazzle, 'dazzle false disables rainbow');
  assert.strictEqual(limited.brightness_max, 2, 'maxValue caps brightness');
  assert.deepStrictEqual(Array.from(limited.options), ['a', null, 'b']);
  // The main-strip effect list is serialized snake_case by the server; both
  // shapes must gate identically or the controls silently stay enabled.
  const snake = caps({ max_speed: 0, max_value: 2, rgb: false, dazzle: false });
  assert(!snake.speed, 'max_speed 0 disables speed');
  assert(!snake.color, 'rgb false disables color');
  assert(!snake.dazzle, 'dazzle false disables rainbow');
  assert.strictEqual(snake.brightness_max, 2, 'max_value caps brightness');
  const full = caps({ maxSpeed: 4, maxValue: 4, rgb: true, dazzle: true });
  assert(full.speed && full.color && full.dazzle);
  assert.strictEqual(full.brightness_max, 4);
  console.log('ledControlState: OK (speed/color/dazzle gated by effect metadata)');
} catch (e) {
  console.error('ledControlState: FAIL', e.message);
  failed = true;
}

try {
  const src = extractFunction(script, 'ledModeFor');
  assert(src, 'ledModeFor not found');
  const fn = vm.runInNewContext(src + '\nledModeFor;');
  // A stored picture alone must NOT be reported as the live per-key mode: a
  // calibration refresh used to flip a static/off state to mode 25.
  assert.strictEqual(fn(0, true, null), 0, 'no inference without an explicit write');
  assert.strictEqual(fn(0, true, false), 0, 'cleared override stays off');
  assert.strictEqual(fn(undefined, true, false), 0, 'missing mode stays off');
  assert.strictEqual(fn(0, true, true), 25, 'explicit per-key write maps to 25');
  assert.strictEqual(fn(1, true, true), 1, 'a concrete device mode wins');
  assert.strictEqual(fn(13, true, false), 13, 'picture mode is not rewritten');
  console.log('ledModeFor: OK (per-key 25 only after an explicit write)');
} catch (e) {
  console.error('ledModeFor: FAIL', e.message);
  failed = true;
}

try {
  const src = extractFunction(script, 'rtStabilityOptions');
  assert(src, 'rtStabilityOptions not found');
  const options = vm.runInNewContext(src + '\nrtStabilityOptions;')();
  assert.strictEqual(options.length, 6, 'firmware accepts 0-5');
  assert.deepStrictEqual(Array.from(options).map((o) => o.value), [0, 1, 2, 3, 4, 5]);
  const labels = new Set();
  for (const opt of options) {
    assert(typeof opt.label === 'string' && opt.label, 'label');
    assert(!labels.has(opt.label), `duplicate label ${opt.label}`);
    labels.add(opt.label);
  }
  console.log('rtStabilityOptions: OK (levels 0-5 with unique labels)');
} catch (e) {
  console.error('rtStabilityOptions: FAIL', e.message);
  failed = true;
}

try {
  const src = extractFunction(script, 'audioBands');
  assert(src, 'audioBands not found');
  const bands = vm.runInNewContext(src + '\naudioBands;');
  const silence = new Uint8Array(512);
  assert.deepStrictEqual(Array.from(bands(silence, 16, 48000, 1024)), new Array(16).fill(0));
  const spectrum = new Uint8Array(512);
  spectrum[21] = 255; // ~984 Hz at 48 kHz / 1024
  const levels = Array.from(bands(spectrum, 16, 48000, 1024));
  assert(levels.every((v) => v >= 0 && v <= 6), 'levels are 0-6');
  const peak = Math.max(...levels);
  assert(peak >= 1, 'a single full bin is visible');
  const peakBand = levels.indexOf(peak);
  assert(peakBand >= 7 && peakBand <= 9, `984 Hz maps near band 8 (got ${peakBand})`);
  const full = new Uint8Array(512).fill(255);
  assert(Array.from(bands(full, 16, 48000, 1024)).every((v) => v === 6), 'full scale is 6');
  const loud = Array.from(bands(full, 16, 48000, 1024, 40, 16000, 4));
  assert(loud.every((v) => v <= 6), 'sensitivity cannot exceed 6');
  console.log('audioBands: OK (silence, log-spaced peak, 0-6 clamp)');
} catch (e) {
  console.error('audioBands: FAIL', e.message);
  failed = true;
}

try {
  const extra = extractFunction(script, 'macroExtraKeys');
  const merge = extractFunction(script, 'macroKeyList');
  assert(extra && merge, 'macro mouse helpers not found');
  const lib = vm.runInNewContext(
    extra + '\n' + merge + '\n({ macroExtraKeys, macroKeyList });',
  );
  const entries = Array.from(lib.macroExtraKeys());
  assert.strictEqual(entries.length, 6);
  assert.deepStrictEqual(entries.map((e) => e.code), [0xF0, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5]);
  assert(entries.every((e) => typeof e.name === 'string' && e.name));
  const merged = lib.macroKeyList(new Map([[4, 'A']]));
  assert.strictEqual(merged.get(4), 'A');
  assert.strictEqual(merged.get(0xF0), 'Mouse Left');
  assert.strictEqual(merged.size, 7);
  console.log('macroMouseKeys: OK (0xF0-0xF5 merged with HID usages)');
} catch (e) {
  console.error('macroMouseKeys: FAIL', e.message);
  failed = true;
}

try {
  const usageFn = extractFunction(script, 'keyEventToUsage');
  const framesFn = extractFunction(script, 'macroEventsToFrames');
  assert(usageFn && framesFn, 'macro recording helpers not found');
  const lib = vm.runInNewContext(
    usageFn + '\n' + framesFn + '\n({ keyEventToUsage, macroEventsToFrames });',
  );
  assert.strictEqual(lib.keyEventToUsage('KeyA'), 4);
  assert.strictEqual(lib.keyEventToUsage('KeyZ'), 29);
  assert.strictEqual(lib.keyEventToUsage('Digit1'), 30);
  assert.strictEqual(lib.keyEventToUsage('Digit0'), 39);
  assert.strictEqual(lib.keyEventToUsage('F1'), 58);
  assert.strictEqual(lib.keyEventToUsage('F12'), 69);
  assert.strictEqual(lib.keyEventToUsage('Space'), 44);
  assert.strictEqual(lib.keyEventToUsage('ArrowUp'), 82);
  assert.strictEqual(lib.keyEventToUsage('ShiftLeft'), 225);
  assert.strictEqual(lib.keyEventToUsage('Bogus'), null);

  const frames = Array.from(lib.macroEventsToFrames([
    { usage: 4, down: true, t: 0 },
    { usage: 4, down: false, t: 10 },
    { usage: 5, down: true, t: 25 },
    { usage: 5, down: false, t: 25 },
  ]));
  assert.deepStrictEqual(frames.map((f) => f.delay), [0, 10, 15, 0]);
  assert.deepStrictEqual(frames.map((f) => f.keycode), [4, 4, 5, 5]);
  assert.deepStrictEqual(frames.map((f) => f.isDown), [true, false, true, false]);
  // Negative and oversized gaps clamp to the u16 range.
  const clamped = Array.from(lib.macroEventsToFrames([
    { usage: 4, down: true, t: 100 },
    { usage: 4, down: false, t: 50 },
    { usage: 4, down: true, t: 70100 },
  ]));
  assert.deepStrictEqual(clamped.map((f) => f.delay), [0, 0, 65535]);
  console.log('macroRecording: OK (code->usage map, timestamp->frame delays, clamp)');
} catch (e) {
  console.error('macroRecording: FAIL', e.message);
  failed = true;
}

try {
  const inkFn = extractFunction(script, 'keyInk');
  const escFn = extractFunction(script, 'escapeHtml');
  const scoreFn = extractFunction(script, 'paletteScore');
  assert(inkFn && escFn && scoreFn, 'keyInk / escapeHtml / paletteScore not found');
  const lib = vm.runInNewContext(
    inkFn + '\n' + escFn + '\n' + scoreFn
      + '\n({ keyInk, escapeHtml, paletteScore });',
  );
  const LIGHT = '#f3f3f6';
  const DARK = '#0b0b0d';
  // Bright caps get dark ink, dark caps get light ink.
  assert.strictEqual(lib.keyInk('#ffffff'), DARK);
  assert.strictEqual(lib.keyInk('#000000'), LIGHT);
  assert.strictEqual(lib.keyInk('#0000ff'), LIGHT);
  assert.strictEqual(lib.keyInk('not-a-color'), LIGHT);
  for (const c of ['#ff0000', '#00ff00', '#00ffff', '#ffd400', '#808080', '#123456']) {
    assert([LIGHT, DARK].includes(lib.keyInk(c)), `ink for ${c}`);
  }

  assert.strictEqual(
    lib.escapeHtml('<a href="x">&\'</a>'),
    '&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;',
  );
  assert.strictEqual(lib.escapeHtml(null), '');
  assert.strictEqual(lib.escapeHtml(42), '42');

  assert.strictEqual(lib.paletteScore('', 'anything'), 1);
  assert(lib.paletteScore('trg', 'Key Triggers') > 0, 'subsequence matches');
  assert.strictEqual(lib.paletteScore('zzz', 'Key Triggers'), 0);
  assert(
    lib.paletteScore('key', 'Key Triggers') > lib.paletteScore('kt', 'Key Triggers'),
    'tighter/leading match scores higher',
  );
  assert(lib.paletteScore('TRG', 'key triggers') > 0, 'case-insensitive');
  console.log('uiHelpers: OK (contrast ink, html escape, fuzzy palette score)');
} catch (e) {
  console.error('uiHelpers: FAIL', e.message);
  failed = true;
}

try {
  const parts = [
    extractConstAny(script, 'CONFIG_TYPE_NAMES'),
    extractConstAny(script, 'GAMEPAD_ACTIONS'),
    extractFunction(script, 'configTypeName'),
    extractFunction(script, 'rawFnLabel'),
    extractFunction(script, 'layerEntryLabel'),
  ];
  assert(parts.every(Boolean), 'layer action decoder not found');
  const lib = vm.runInNewContext(
    parts.join('\n') + '\n({ rawFnLabel, layerEntryLabel });',
    {
      state: { fnActions: [], hidUsages: new Map([[4, 'A'], [5, 'B']]) },
      specialKeyFunctions: () => [{ name: 'Mouse: left click', raw: [1, 0, 240, 0] }],
      CONSUMER_USAGES: { 0xE9: 'Volume Up' },
    },
  );
  assert.strictEqual(lib.rawFnLabel([0, 0, 4, 0]), 'A');
  assert.strictEqual(lib.rawFnLabel([0, 4, 5, 0]), 'A + B');
  assert.strictEqual(lib.rawFnLabel([1, 0, 240, 0]), 'Mouse: left click');
  assert.strictEqual(lib.rawFnLabel([3, 0, 0xE9, 0]), 'Volume Up');
  assert.strictEqual(lib.rawFnLabel([9, 1, 5, 0]), 'Macro 5 (toggle)');
  assert.strictEqual(lib.rawFnLabel([21, 1, 0, 0]), 'Gamepad: X right');
  assert.strictEqual(lib.rawFnLabel([21, 0, 3, 0]), 'Gamepad: button 4');
  assert.strictEqual(lib.rawFnLabel([10, 5, 3, 0]), 'Fn action 5:3');
  assert.strictEqual(lib.rawFnLabel([99, 1, 2, 3]), null);
  assert.strictEqual(
    lib.layerEntryLabel({ kind: 'other', raw: [21, 0, 3, 0], name: 'type 21 ...' }),
    'Gamepad: button 4',
  );
  assert.strictEqual(lib.layerEntryLabel({ kind: 'empty', raw: [0, 0, 0, 0] }), '·');
  console.log('layerActionLabels: OK (chord, macro, consumer, gamepad, Fn action, fallback)');
} catch (e) {
  console.error('layerActionLabels: FAIL', e.message);
  failed = true;
}

try {
  const map = extractConst(script, 'SWITCH_INFO');
  const labelFn = extractFunction(script, 'switchTypeLabel');
  const descFn = extractFunction(script, 'switchTypeDesc');
  assert(map && labelFn && descFn, 'switch type helpers not found');
  const sw = vm.runInNewContext(
    map + '\n' + labelFn + '\n' + descFn + '\n({ switchTypeLabel, switchTypeDesc });',
  );
  assert.strictEqual(sw.switchTypeLabel('磁玉'), 'Magnetic Jade');
  assert.strictEqual(sw.switchTypeLabel('炫光'), 'Glare magnetic');
  assert.strictEqual(sw.switchTypeLabel('unknown-code'), 'unknown-code');
  assert.strictEqual(sw.switchTypeDesc('unknown-code').length > 10, true);
  assert.notStrictEqual(sw.switchTypeDesc('磁玉'), sw.switchTypeDesc('unknown-code'));
  console.log('switchTypes: OK (vendor names translated, unknown names kept)');
} catch (e) {
  console.error('switchTypes: FAIL', e.message);
  failed = true;
}

try {
  const src = extractFunction(script, 'rgbPositions');
  assert(src, 'rgbPositions not found');
  const fn = vm.runInNewContext(src + '\nrgbPositions;');
  assert.deepStrictEqual(Array.from(fn([1, 2], 71)), [1, 2, 71], 'Fn appended');
  assert.deepStrictEqual(Array.from(fn([1, 71], 71)), [1, 71], 'Fn not duplicated');
  assert.deepStrictEqual(Array.from(fn([1], null)), [1], 'no Fn index keeps keys');
  assert.deepStrictEqual(Array.from(fn(null, 71)), [71], 'empty key list');
  console.log('rgbPositions: OK (analog keys + Fn, deduped)');
} catch (e) {
  console.error('rgbPositions: FAIL', e.message);
  failed = true;
}

try {
  const src = extractFunction(script, 'inspectorDirty');
  assert(src, 'inspectorDirty not found');
  const fn = vm.runInNewContext(src + '\ninspectorDirty;');
  assert.strictEqual(fn({}), false, 'clean state is not dirty');
  for (const flag of [
    'modeEdited', 'actEdited', 'relEdited', 'rtpEdited', 'rtlEdited',
    'rtEdited', 'bdzEdited', 'tdzEdited', 'axisEdited',
  ]) {
    assert.strictEqual(fn({ [flag]: true }), true, `${flag} blocks a re-sync`);
  }
  console.log('inspectorDirty: OK (any unsaved field blocks a re-sync)');
} catch (e) {
  console.error('inspectorDirty: FAIL', e.message);
  failed = true;
}

try {
  // The palette and tab nav are wired by id; a rename on one side would leave
  // a silently dead control, so pin the cross-references.
  const ids = ['palette', 'paletteInput', 'paletteList', 'paletteBtn'];
  for (const id of ids) assert(html.includes(`id="${id}"`), `missing #${id}`);
  assert(html.includes('data-palette-close'), 'missing palette backdrop hook');
  const tabEls = [...html.matchAll(
    /<button class="tab-btn[^"]*" data-tab="([^"]+)" data-icon="([^"]+)">([^<]*)<\/button>/g,
  )].map((m) => ({ tab: m[1], icon: m[2], label: m[3] }));
  assert.strictEqual(tabEls.length, 7, `expected 7 tabs, got ${tabEls.length}`);
  assert.strictEqual(new Set(tabEls.map((t) => t.tab)).size, tabEls.length, 'duplicate tab name');
  for (const t of tabEls) {
    assert(html.includes(`id="tab-${t.tab}"`), `missing panel for ${t.tab}`);
    assert(new RegExp('\\b' + t.icon + ':\\s*`').test(script), `missing ICONS.${t.icon}`);
    assert(!/[^\x00-\x7F]/.test(t.label), `tab ${t.tab} label has a non-ASCII glyph: ${t.label}`);
  }
  console.log(`uiWiring: OK (${tabEls.length} tabs with panels and SVG icons, palette ids present)`);
} catch (e) {
  console.error('uiWiring: FAIL', e.message);
  failed = true;
}

try {
  // A getElementById target that no longer exists in the markup throws at
  // startup and aborts the rest of the page script (the removed Fn card once
  // did exactly that), so every static reference must resolve.
  const htmlIds = new Set([...html.matchAll(/\bid="([^"]+)"/g)].map((m) => m[1]));
  const refs = new Set(
    [...script.matchAll(/getElementById\(\s*["']([^"']+)["']\s*\)/g)].map((m) => m[1]),
  );
  // These two are intentionally optional: the standalone Fn summary card was
  // removed, and the remaining references are guarded (`if (!host) return`,
  // `?.value`). Anything else missing is a fatal startup error.
  const optional = new Set(['fnSummary', 'fnSummarySys']);
  const missing = [...refs].filter((id) => !htmlIds.has(id) && !optional.has(id));
  assert.deepStrictEqual(
    missing,
    [],
    `getElementById targets missing from the HTML: ${missing.join(', ')}`,
  );
  console.log(`uiElementIds: OK (${refs.size} static getElementById targets exist)`);
} catch (e) {
  console.error('uiElementIds: FAIL', e.message);
  failed = true;
}

process.exit(failed ? 1 : 0);
