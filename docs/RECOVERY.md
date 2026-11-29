# MonsGeek FUN60 Pro (dev_id: 2304) — Firmware Recovery & Diagnosis Guide

> **Target Device**: MonsGeek FUN60 Pro (Wired Hall Effect Keyboard)  
> **MCU**: Artery AT32F405RCT7  
> **Normal USB Identity**: VID `0x3151`, PID `0x502D`, `bcdDevice 3.09`  
> **Stock dev_id**: `2304` (0x0900), Firmware `v309`  
> **Bootloader USB Identity**: VID `0x3151`, PID `0x502A` (RY Bootloader) / VID `0x2E3C`, PID `0xDF11` (Artery ROM DFU)  
> **Stock Image**: `firmwares/2304-v309/fw_at32.bin` (SHA-256: `237bbe74f2f718a08bf2b8bb9caf6ca026b86817b6baae6130e0a7794d72a6ac`)

---

## 1. Executive Summary & Root Cause Analysis

### 1.1 The Reported Symptoms
1. Flashing normal stock firmware fails.
2. Software bootloader entry (`ENTER_BOOTLOADER`) times out waiting for `3151:502A`.
3. Device reports corrupt identity: `dev_id: 0`, `version: v0112`.
4. Driver commands report abnormal travel depths (`0.0mm` and `640.0mm`).
5. BOOT0 strapping attempt produced kernel errors (`usbhid -110`) and re-enumerated as `3151:502D` instead of DFU mode.

---

### 1.2 Root Cause 1: Passive Feature Report Echo Loop
Live kernel `ioctl` testing on `/dev/hidraw8` (USB Interface 2, Vendor Configuration endpoint) confirmed that **the device is in an echo loop**:
- When the host sends any HID Feature Report (`HIDIOCSFEATURE`), the report sits in the USB endpoint SRAM buffer.
- When the host queries a Feature Report (`HIDIOCGFEATURE`), the USB controller returns the **exact incoming bytes** byte-for-byte.
- Testing verified:
  - Query `GET_USB_VERSION` (`0x8F 00 00 00 00 00 00 70`): device echoes back `8F 00 00 00 00 00 00 70`.
    - Bytes 1..2 are `0x00, 0x00` &rarr; driver parses **`dev_id = 0`**.
    - Byte 7 is the Bit7 checksum `0x70` (112 in decimal) &rarr; driver parses **`version = v0112`**.
  - Arbitrary payload `[0x12, 0x34, 0x56, 0x78, ...]` is echoed back identically.
  - Custom patch query `GET_PATCH_INFO` (`0xE7`) does not return the `0xCAFE` magic string; it merely echoes `0xE7`.

**Conclusion**: The CPU core is **not executing `vendor_command_dispatch()`**. Normal keyscan and USB HID keystroke reporting still function because the interrupt IN endpoint loop is separate, but background command processing is dead.

---

### 1.3 Root Cause 2: Why Keys Show 0.0mm and 640.0mm
1. **Fallback Misconfiguration**:
   Because `dev_id` is read as 0, `iot_driver` falls back to matching by VID `0x3151` and PID `0x502D`. The first matching entry in `devices.json` is a mouse/keyboard on the **YiChip** platform.
2. **Precision Scale Mismatch (10x Error)**:
   On YiChip devices or versions where `version < 768` (`112 < 768`), the driver scales magnetic actuation distances using `0.1 mm` precision rather than `0.01 mm` (RY5088 standard).
3. **Echoed Raw Data**:
   Queries for `GET_MULTI_MAGNETISM` (`0xE5`) return echoed packets or unpopulated SRAM data. When raw counts of 6400 (or shifted buffers) are scaled with the 10x factor error, they display as `640.0mm` and `0.0mm`.

---

### 1.4 Root Cause 3: Why Software Bootloader Entry Fails
- Flashing tools (`ry-flash`, `iot_driver firmware flash`, Akko Cloud Driver) initiate software DFU via vendor command:
  1. `0xC5 0x3A` (`ISP_PREPARE`)
  2. `0x7F 0x55 0xAA 0x55 0xAA` (`ENTER_BOOTLOADER`)
- Because the running firmware does not execute vendor commands, **`0x7F` is never processed**. The CPU never reboots into RongYuan bootloader PID `0x502A`. The flash tools wait 20 seconds and time out.

---

### 1.5 Root Cause 4: Firmware Patch Misidentification & Earlier Echo Brick
Disassembly of `firmwares/2304-v309/fw_at32.bin` vs earlier `fw_at32_patched.bin` established two critical facts:
1. **Bootloader vs Application Memory Boundary (`0x08005000`):**
   - `0x08000000–0x08004FFF` is the **RY Bootloader (`3151:502A`)** (contains `"HID IAP Interface"`, `"USB KEYBOARD BOOT"`, mailbox `0x08004800`, and `"AT32F405 8KMKB"` verification).
   - `0x08005000+` is the application image (`VTOR = 0x08005200`). There are **zero** calls or pointers from the application into `< 0x08005000` except writing the mailbox address `0x08004800` at `0x08012368`.
   - Earlier patch revisions mistakenly hooked `0x08001FE8` (and patched `0x08002058`), thinking it was `rt_eval_per_key` (`0x834`/`0x818` offsets). Disassembly proved `0x08001FE8` is actually `usbd_tx_fifo_empty_write()` inside the RY Bootloader's OTGHS driver (`0x818 = DAINT`, `0x834 = DIEPEMPMSK`, 44-byte endpoint structs). Flashing that image via `ry-flash` stripped `< 0x08005000` so the hook never ran in normal mode; flashing via `dfu-util` at `0x08000000` corrupted the RY bootloader's USB TX path.
2. **Echo Lockout (`dev_id = 0`, `v0112`):**
   - Whenever `vendor_command_dispatch()` (`0x08011BF8`) does not consume `0x20006D14` (`cmd_pending` / `cmd_buf + 2`), EP0 `HID_SET_REPORT` (`0x08012C80`) writes the incoming 64-byte frame to `0x20006D16` and `HID_GET_REPORT` reads it back unchanged — causing `0x8F` and `0x7F` to echo raw bytes and software DFU entry to time out after 20s.
   - Disassembly also confirmed neither `fw_at32.bin` nor `fw_at32_patched.bin` writes AT32 Option Bytes / User System Data (`0x1FFFF800`).

---

## 2. Recovery Strategies

Because software command processing (`0x7F`) is inactive during an echo lockout, recovery uses hardware DFU:

```
                      ┌─────────────────────────────────┐
                      │    Device In Broken Firmware    │
                      │  (Wired, VID:3151, PID:502D)    │
                      └────────────────┬────────────────┘
                                       │
                 ┌─────────────────────┴─────────────────────┐
                 │                                           │
       [Path A: Hardware BOOT1↔3.3V]              [Path B: ry-flash / 502A]
                 │                                           │
   Bridge PCB pad BOOT1 to J1 Pin 1 (3.3V)     When 502A bootloader is intact
       while plugging in USB-C                  or entered via 0x7F / mailbox
                 │                                           │
    Enumerates as Artery ROM DFU               Enumerates as RongYuan DFU
          VID 0x2E3C, PID 0xDF11                     VID 0x3151, PID 0x502A
                 │                                           │
         Flash with dfu-util                        Flash with ry-flash
```

---

## 3. Path A: Artery ROM DFU Flashing (Hardware-Verified on FUN60 Pro)

The AT32F405 MCU has an immutable factory ROM bootloader (`0x1FFF0000`) that runs before any flash code.

### 3.1 FUN60 Pro PCB Layout & Why Ground-Shorting Fails
Verified directly from PCB inspection (`FUN60_PRO(5088...) V0.1-20241121`, MCU `U5` marked `RY5088 526PA-000 2440AT` LQFP64):
- Directly above/right of `U5` is an unpopulated 5-pin SWD header **`J1`**, whose leftmost **Pin 1 has a square pad (`VCC 3.3V`)**.
- Immediately below `J1` Pin 1 is a **single circular pad labeled `BOOT1`** (next to `C22` and `C23`), surrounded by a GND copper pour under the black solder mask.
- **Important:** Shorting `BOOT1` to surrounding **GND copper** holds `BOOT0 = 0` (Normal Flash boot `3151:502D`), and any contact between **`J1` Pin 1 (`3.3V`)** and exposed GND copper shorts the `3.3V` rail, causing Linux `dmesg` errors:
  - `usb 1-3: new high-speed USB device ...` (`3151:502D` flash boot, **not** `new full-speed USB device`)
  - `Device not responding to setup address (-71)` / `device descriptor read/64, error -110` / `usb usb1-port3: attempt power cycle`
  - `usbhid 1-3:1.1` / `1-3:1.2` `-110` timeouts (~25.6s per interface = ~51s total, blocking `lsusb` on the kernel device lock while RGB stays off until port reset).

### 3.2 Verified BOOT1 → 3.3V Strapping Procedure
1. **Unplug the USB-C cable** completely.
2. Mask off any exposed bare copper between `BOOT1` and `J1` Pin 1 with a small strip of electrical/Kapton tape if the solder mask is scratched.
3. Using **fine-tipped tweezers** (or a single-strand jumper wire) angled from above, bridge:
   - **`BOOT1`** (center of the single circular pad) ↔ **`J1` Pin 1** (leftmost square through-hole pad = `3.3V`).
4. **While holding the bridge steady**, plug in the USB-C cable, wait ~2 seconds, then lift straight off.
5. Verify Full-Speed Artery DFU in Linux:
   ```bash
   lsusb
   # Expected: Bus 001 Device XXX: ID 2e3c:df11 Artery-Tech DFU in FS Mode
   ```

### 3.3 Flashing with `dfu-util` (Tested & Confirmed)
Once `2e3c:df11` appears, flash the full stock binary (`124,668` bytes, stops at `0x0801E6FB` before config `0x08028000` and calibration `0x08032000`):

```bash
cd /run/media/pdr0ca/SSD2/Other/Projetos/monsgeek-akko-linux/firmwares/2304-v309
sudo dfu-util -a 0 -d 2e3c:df11 -s 0x08000000:leave -D fw_at32.bin
```

*Note:* `dfu-util` reporting `Submitting leave request... dfu-util: Error during download get_status` at the very end is expected when using `:leave` — the AT32 disconnects USB immediately to boot flash before the final status query finishes. Verify afterward with `ry-flash --detect --json`:

```json
{"dev_id":2304,"display_name":"FUN60 PRO","name":"ry5088_akko_fun60pro_1m_8k","ok":true,"version":"v309"}
```

*(Note: Official Akko Cloud Driver may restore stock `v308` instead of `v309`.)*

---

## 4. Path B: RongYuan HID Bootloader (PID 502A)

If the device can enter RongYuan bootloader mode (`3151:502A`):

### 4.1 Check if 502A is Present
```bash
lsusb -d 3151:502a
```

### 4.2 Flash using ry-flash
`ry-flash` has been built and verified in the repository. When in `502A` mode, run:
```bash
cd /run/media/pdr0ca/SSD2/Other/Projetos/ry5088-flasher/flasher
cargo run -- --image /run/media/pdr0ca/SSD2/Other/Projetos/monsgeek-akko-linux/firmwares/2304-v309/fw_at32.bin --arm
```
`ry-flash` will:
1. Detect that the board is already in `502A`.
2. Extract the 0x5000 slice (`chip-id AT32F405 8KMKB`).
3. Stream the 64-byte chunks to flash.
4. Verify checksum ACK and wait for re-enumeration to normal mode (`3151:502D`).

---

## 5. Path C: Fixed `iot_driver` Flash Target Support

The native Linux driver `iot_driver` was also inspected and patched:
- **File**: `iot_driver_linux/src/flash.rs` and `iot_driver_linux/src/protocol.rs`
- **Issue**: `NORMAL_PID` was hardcoded to `0x5030` (MonsGeek M1 V5). FUN60 Pro uses `0x502D`.
- **Fix**: Update `find_flash_target` to allow `0x502D` (and the `0x5025..=0x5035` PID family).
- **Execution Command**:
  ```bash
  cd /run/media/pdr0ca/SSD2/Other/Projetos/monsgeek-akko-linux/iot_driver_linux
  cargo run -- firmware flash /run/media/pdr0ca/SSD2/Other/Projetos/monsgeek-akko-linux/firmwares/2304-v309/fw_at32.bin --yes
  ```

---

## 6. Post-Recovery Validation Checklist

After flashing the stock firmware and power-cycling the board:

1. **Verify USB Descriptors**:
   ```bash
   lsusb -v -d 3151:502d
   ```
   - VID: `3151`
   - PID: `502d`
   - bcdDevice: `3.09`

2. **Verify Device Identity & Version**:
   ```bash
   cd /run/media/pdr0ca/SSD2/Other/Projetos/ry5088-flasher/flasher
   cargo run -- --detect --json
   ```
   - **Expected**: `{"ok": true, "dev_id": 2304, "version": "v309", "display_name": "FUN60 Pro"}`

3. **Verify Magnetic Calibration & Actuation**:
   ```bash
   cd /run/media/pdr0ca/SSD2/Other/Projetos/monsgeek-akko-linux/iot_driver_linux
   cargo run -- info
   cargo run -- triggers
   ```
   - All keys should report healthy travel depths within `0.10mm` - `4.00mm`.
   - Actuation table values will match standard RongYuan scale.

4. **Recalibrate in Official App**:
   Because flashing stock firmware clears user calibration in flash:
   - Perform full-travel calibration (press each key fully once) in the Akko Cloud Driver or `iot_driver` calibration tool.
