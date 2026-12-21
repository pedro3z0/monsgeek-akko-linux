# Latency & benchmark research (RY5088 / FUN60 Pro)

What the current firmware bench can and cannot tell us about latency, what the
composed model says the bottlenecks are, and which measurements are worth
adding next. Everything here is reproducible on a host; hardware-only steps are
marked.

Sources: `firmwares/2304-v309/patch/handlers.c` (bench telemetry),
`iot_driver_linux/monsgeek-web/src/board.rs` (`run_bench`),
`docs/STABILITY_REVIEW.md` rows 128-175 and 130-158 (measured costs),
`docs/RAPID_TRIGGER_DEADZONE.md` (RT engine), and
`scripts/latency_budget.py` (the model in this document).

## 1. What the bench measures today

`GET_BENCH` (`0xA2`) returns 15 words plus the enabled flag:

| Word | Meaning |
|---|---|
| 0-4 | pass period min / max / last / avg / samples |
| 5-6 | matrix-scan body max / avg |
| 7-8 | explicit post-scan gap max / avg (period minus previous body) |
| 9-10 | exit hook -> `0x0800FB40` entry max / avg |
| 11-12 | `0x0800FB40` tail -> next scan entry max / avg |
| 13-14 | stock post-scan routine duration max / avg |

Extra pages through `0xA8` expose the post-scan duration per emitted
`FN_KEY_EVENT` count, correlation counters (post runs vs pending-flag stores),
the OTG register block and the TIM4 registers.

This is a good picture of **how long a column pass and the post-scan routine
take**. It is not a picture of **how long a key press takes to reach the host**.

## 2. The latency chain, measured vs missing

```
switch moves
  -> ADC sample for that key        (one per column visit)
  -> 4-sample filter + EMA         (measured: 0.8 sample to ARM,
  -> RT / normal evaluation        1.0-1.1 to RELEASE)
  -> HID report queued
  -> post-scan bookkeeping         (200 Hz TIM4, up to 5 ms wait)
  -> USB IN transfer              (125 us frame)
  -> host
```

| Stage | Measured? | Evidence |
|---|---|---|
| Column visit gap | model only | `scripts/check_prio_model.py`; no on-device per-key gap |
| ADC / filter / RT lag | model only | RT pipeline: 0.8 press / 1.0-1.1 release samples |
| HID report queue -> IN completion | measured (I1) | hardware: avg 30-33 us, max 96-104 us |
| Actuation crossing -> IN completion | page 7 built (I1 extension) | includes scan wait + filter; not hardware-validated |
| Wait for the 200 Hz post tick | measured (I5) | hardware: avg 1.7 us, max 1.8 us (not 5 ms) |
| Post-scan wait before it runs | **no** | only its duration is measured, not the wait for a pending event |
| USB transfer | assumed | 125 us frame from the descriptor |
| HCLK | instrumented (I5) | firmware-decoded value at `0x20000170`, sanity-checked; `--clock-mhz` still overrides |

## 3. Gaps, ranked by how much they block a decision

**G1 - No key-edge-to-USB-IN latency.** This is the only number that answers
"is a press 0.5 ms or 6 ms?". The bench can show a 46 us pass and a 54 us
post-scan routine while a press still waits milliseconds for the next 200 Hz
post tick. Without this, scan-side tuning cannot be judged.

**G2 - No per-handler attribution inside the scan body.** The scan body
includes the stuck-key watchdog, the recorder, the RT/SnapTap evaluation and
the ADC filter. A regression in one of them shows up as a generic body max.

**G3 - Max/avg only, no distribution.** The review itself records that
identical firmware (same checksum) produced ~115 us and ~204 us max in
different runs. Percentiles from a histogram would survive that noise; a single
max does not.

**G4 - No per-column cost.** The priority pass is row-filtered and cheaper than
a full background pass (row 158), but the bench averages both into one body
max, so the priority scheduler's real cost is invisible.

**G5 - Interrupt/USB housekeeping only inferred.** The ~86 us 1 kHz cost was
derived from averages and polling-rate sweeps, not bracketed in an ISR.

**G6 - Clock is a constant.** Every microsecond figure scales with 216 MHz.

## 4. Composed latency model

`scripts/latency_budget.py` reuses the verified priority scheduler, the
measured pass period (45.9 us), the RT pipeline's filter latencies and the
200 Hz post quantum. Run: `python scripts/latency_budget.py`.

Key output (200,000 passes per configuration):

```
headline pass rate        :    21786 Hz
per-key sample rate (idle) :     1556 Hz  (one sample per 14-column sweep)
priority key sample rate  :    10893 Hz  (1 priority column, 1:1)

scan-direct p95 press latency (wait + filter + USB):
  no priority                                 1.28 ms
  1 priority column: target 0.37 ms, background 2.27 ms
  2 priority columns: target 0.46 ms, background 2.44 ms
  3 priority columns: target 0.87 ms, background 1.86 ms
  5 priority columns: target 1.36 ms, background 1.86 ms

with the 200 Hz post path (worst):
  no priority                                 6.28 ms
  1 priority column: target 5.37 ms, background 7.27 ms
  post-scan quantum is 5.00 ms = 80% of the worst press path
```

### What this changes

1. **The headline "20-28 kHz scan rate" is a per-column pass rate.** A single
   key is sampled once per full 14-column sweep: ~1.5 kHz idle. The analog
   signal is much slower than the loop number suggests, and the filter lag is
   measured in those samples, not in passes.
2. **The post-scan quantum dominates.** If a press is serviced by the 200 Hz
   TIM4 path, the 5 ms wait is 80 % of the worst path. Optimising the 54 us
   routine (or the pass rate) is rounding error next to removing that wait.
3. **Priority scan is a trade, not a win.** One or two priority columns cut
   the target key's wait by ~3-4x (scan-direct) but raise the background wait
   by ~50-90 %. More than two columns has poor return (5 columns is worse than
   no priority for the target in this model).
4. **USB polling rate is not a lever at this scale.** 125 us is 2.5 % of the
   post quantum.

## 4a. First hardware run (FUN60 Pro, 2026-12-16)

Flashed the 0xFE80 build (pages 1-5) and ran `monsgeek-web bench --ms 1500`:

```
freq=21325 Hz avg=46.89us min=36.87us max=214.91us jitter=178.05us (32177 samples)
scan body: max=52.46us avg=41.38us | post-scan: max=174.65us avg=5.50us
  0x0800FB40 duration: max=71.23us avg=59.06us
  pass-period buckets (log2, bucket 0 = <128 cycles): 6:1216 7:30839 8:162 9:147
  scan-body max by column: col0=63.4us col8=52.1us col6=51.8us
  handler cost: ADC max=5.2/avg=1.0us | WD max=5.7/avg=1.7us
  HCLK: 216.000 MHz (decoded by firmware from RCC)
  ISR: USB IN max=4.3us avg=3.0us (5/5 runs) | TIM4 max=0.0us avg=0.0us (0/303 runs)
```

- **HCLK is now measured, not assumed:** the firmware's RCC decode gives
  216.000 MHz, consistent with the earlier external 216.36 MHz estimate.
- **The long tail is the 200 Hz post path:** 95.8 % of passes are in
  37.9-75.8 us; buckets 8-9 hold ~309 passes in 1.5 s, i.e. ~200/s.
- **Watchdog optimisation:** the at-rest path now returns before the 14-column
  loop (it cannot do anything with no pressed bits). Same 1.5 s protocol:
  watchdog average **4.3 -> 1.7 us**, scan body average **44.45 -> 41.38 us**,
  pass rate **20.1 -> 21.3 kHz**. Max/jitter moved the other way
  (135 -> 215 us), which the review warns is environment-dependent, so the
  average-based deltas are the reliable part.
- **Post-wait is small, not 5 ms.** The dead TIM4 bracket was replaced with a
  pending-edge -> post-entry timer. On hardware: **max 1.8 us, avg 1.7 us over
  55 waits / 55 arms**. The 200 Hz tick does not delay key processing; the 5 ms
  figure in the model was a worst-case assumption. With the measured ~33 us
  report path the model's worst press case drops from 6.28 ms to ~1.2 ms
  (background) or ~0.28 ms with one priority column.
- **Full edge → IN measured:** page 7 reports **35.6 us avg / 86.8 us max**
  (50 samples), with the post-tick wait at 1.8 us and the report path as the
  rest. This is the firmware-observed end-to-end number; host/OS latency is
  outside it.
- **Raw bench pages can be one page stale.** One run reported HCLK 0.001 MHz
  and a histogram bucket of 1.5 billion while the echoed summary page was
  valid - the no-echo pages accepted the previous page's 64-byte answer. The
  host now requires two identical reads per page, checks the histogram sum
  against the summary's sample count, and rejects an HCLK outside 1-400 MHz.
  Re-runs are stable (216.000 MHz, buckets 6/7/8/9 only).
- **Priority Scan A/B (per-column pass counts):** the adaptive cycle is
  visible on hardware. Boosts are relative to the same run's background
  columns; "net" is relative to the no-priority baseline.

  | priority cols | target passes | target/background | target net | background net | pass rate |
  |---|---|---|---|---|---|
  | 0 | - | - | 1x | 1x | 20.6 kHz |
  | 1 (col 0, 1.5 s) | 15,580 | 13.0x | 6.56x | 0.50x | 21.9 kHz |
  | 2 (A, D) | 7,253 | 8.0x | 4.86x | 0.61x | 25.0 kHz |
  | 3 (W, A, S, D) | 3,860 / 3,307 | 3.5x | 2.58x | 0.74x | 22.8 kHz |

  The 1:1 schedule (1-2 columns) gives the biggest target boost and the
  biggest background penalty; 2:1 (3+ columns) softens both but still only
  nets ~2.6x for the target. Use Priority Scan only on keys that matter.
- **Turbo A/B:** off 19.8 kHz, on 20.6 kHz, dim 20.6 kHz (one 1 s run each).
  ADC/WD handler costs are unchanged (1.1/1.7 us) while the post-scan average
  drops 7.48 -> 6.15 us, so the gain is LED/post work, not key processing.
  Turbo was restored to off afterwards.

## 4b. Synthetic stock vs patch comparison

`scripts/compare_stock_patch.py` composes the verified filter, RT-pipeline and
priority-scheduler models. The stock filter is a model of the documented
8-sample boxcar + fixed 2-EMA path (the exact EMA weights are not published),
so treat its absolute numbers as approximate and the direction as the result.

```
A. Filter precision and step latency
            filter jitter  track trackmax release  step spike
stock 8-box + 2EMA   0.54  28.80       83   76.08     3 (41, 13)
       patch tuned   0.58   5.89       29   15.03     1 (-1, 0)

B. RT release precision (release depth in raw counts, act 0.80 mm)
          engine   mean spread refires chatter
  stock relative  204.3  176.0       0       0
   patch bounded   58.3    4.0       0       0

C. Scan wait (worst gap before the key's column is visited)
                config max passes  max us mean us
   stock (no priority)         14     643     643
  patch 1 priority col          3     138      92
 patch 2 priority cols          4     184     161

D. Composed press latency = gap x filter step latency x pass + report
    stock (no priority) step= 3 samples  typical=  1.96 ms  worst=  1.96 ms
 patch (1 priority col) step= 1 samples  typical=  0.12 ms  worst=  0.17 ms
patch (2 priority cols) step= 1 samples  typical=  0.19 ms  worst=  0.22 ms
```

Reading it:

- **Precision:** the patch's tracking error is ~5x lower (28.8 -> 5.9 counts)
  and its release-leg error ~5x lower (76 -> 15). Stock wins jitter by a hair
  (0.54 vs 0.58 counts) because an 8-sample boxcar is smoother - at the cost
  of the lag.
- **RT release consistency:** stock releases at ~2.04 mm on average with a
  1.76 mm spread depending on how hard the key was hit; the bounded patch
  releases at ~0.58 mm with a 0.04 mm spread (it is peak-independent).
- **Latency:** the worst column gap is 14 passes on stock vs 3 with one
  priority column. Multiplied by the filter's step latency in samples, the
  composed press estimate is ~1.96 ms stock vs ~0.12-0.17 ms patched.
  These are model estimates, not hardware measurements; the hardware part
  (`press->IN` ~32 us) covers only the report path after the filter.

## 5. Instrumentation worth adding (ranked)

### I1 - Edge-to-USB-IN latency (implemented)

- Edge: `press_hid_key` at `0x080078FC` (6-byte hook; `push {r4}` +
  `sub.w r2, r0, #0xe0`).
- Completion: the OTG IN handler at `0x08015CDE` (4-byte hook, immediately
  before `bl 0x0801501C`; `r2` is the endpoint number and `r3` the length).
  The path was verified by disassembling `fw_at32.bin`: IRQ 77 vector
  `0x08010A35` -> OTG dispatcher `0x08015DEC` -> IN handler `0x08015C04`.
- `GET_BENCH` page 2 returns 8 per-endpoint maxima, the EP1 average/count,
  the edge count and the last endpoint. Capability bit 13 `bench_in_lat`.
- This settles G1 once flashed: it tells us whether the post path or the scan
  wait dominates a real press, and the per-endpoint maxima verify that EP1 is
  the boot-keyboard report endpoint.
- Page 7 (shares `bench_in_lat`) closes the remaining loop: the press edge
  carries the post wait of the run that processes it, and the EP1 IN completion
  adds the report path. Unlike the press→IN page this includes the wait before
  the report was queued. Hardware: **35.6 us avg / 86.8 us max** (50 samples).
  The first version used one global edge timestamp and mis-paired unmatched
  edges with later reports (50 ms average); it was replaced, not trusted.

### I2 - Per-handler cycle brackets (implemented)

`GET_BENCH` page 4 (capability bit 15 `bench_perf`) returns `[max, avg, count]`
for five brackets: ADC filter, RT eval, SnapTap eval, stuck-key watchdog and
the on-device recorder. The wrappers are timed only while bench mode is on and
live in `.text2` (the 4 KB patch hole is at 92%). The recorder is only timed
while it is actually capturing, so its inactive branch cannot dominate the
average. Not hardware-validated.

### I3 - Scan-period histogram (implemented)

Log2 buckets (16 x u32) accumulated in `bench_state_sample`. Gives
p50/p95/p99 instead of a noise-prone max, and makes A/B runs comparable when
the environment drifts.

Implemented in `bench_core.h` + `handlers.c`: `GET_BENCH` page 1
(`cmd_buf[3] = 1`) returns the buckets as raw u32 at `cmd_buf[2]`, capability
bit 12 `bench_hist`. The host exposes `p50_us` / `p95_us` / `p99_us` from the
bucket upper edges (factor-2 accurate). `scripts/check_bench_model.py` pins
the C and Python implementations on 3,006 operations including every bucket
boundary. Not yet flashed, so the values themselves are unverified on
hardware.

### I4 - Per-column body max (implemented)

Capture the column at scan entry (`CUR_COL_ADDR`, stock `0x20002925`), update
`g_scan_max_by_col[14]` at the exit hook where the body duration is already
computed. `GET_BENCH` page 3 returns the 14 maxima (capability bit 14
`bench_col`); the CLI prints the three slowest columns. Shows whether the worst
pass is a dense column or interrupt noise. Not hardware-validated.

### I5 - ISR brackets and real HCLK (implemented)

- **HCLK:** the stock clock routine at `0x080146B0` already decodes the RCC PLL
  registers (`0x40023804/08/A0/A4`), applies the AHB prescaler from the shift
  table at `0x0801E4A0` and stores the result at `0x20000170`. The patch reads
  that value (sanity range 1-400 MHz, fallback 216 MHz) and the host uses it for
  every us conversion unless `--clock-mhz` is given.
- **ISR brackets:** USB IN handler `0x08015C04` -> `0x08015D24`, TIM4 main path
  `0x08011842` -> `0x0801187A`. `GET_BENCH` page 5 returns HCLK, both maxima/
  averages/counts and the entry counts. The TIM4 handler's other early returns
  are not bracketed; the entry vs completion counts show how many were missed.
- The 16-bit capability field is full, so page 5 shares capability bit 15
  `bench_perf` with page 4 rather than spending a bit that does not exist.
- Not hardware-validated.

## 6. What to optimise now, with the evidence available

1. **Get key events out of the 200 Hz path** (or make it event-driven) before
   touching scan optimisations. Potential: ~5 ms -> ~0.1 ms for affected
   events.
2. **Keep priority scan at 1-2 columns** and accept the background trade only
   when the boosted keys are the ones that matter.
3. **Leave USB polling, Turbo and LED work alone for latency** - the measured
   post-scan max did not move with polling rate or LED activity.
4. **Do not tune the ADC filter for speed at the cost of chatter** before I3
   exists: the max-based comparisons cannot see the difference.

## 7. Reproduce

```bash
python scripts/latency_budget.py                 # model in this document
python scripts/check_firmware_models.py          # all firmware model checks
python scripts/check_prio_model.py               # scheduler model alone
node scripts/check-web-ui.js                     # web UI static checks
```

Hardware-only: flashing the patch and reading `GET_BENCH` / `0xA8` pages with
`iot_driver bench` or `monsgeek-web bench`.
