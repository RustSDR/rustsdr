# Spec: RTL2832U + Rafael Micro R820T/R820T2/R828D (and FCI FC2580, Fitipower FC0013) USB receiver driver

- **Spec author:** a spec author (read the GPL reference sources listed below). **Must not implement this spec.**
- **Implementer:** the implementer. Implement from this document only; never open the reference sources.
- **Sources:** (all rows also in `KNOWLEDGE.md` § Provenance)
  - osmocom rtl-sdr, commit `797f8143266d`: `src/librtlsdr.c`, `src/tuner_r82xx.c`, `include/rtl-sdr.h`, `include/tuner_r82xx.h`, `include/reg_field.h`, `include/tuner_e4k.h`, `include/tuner_fc0012.h`, `include/tuner_fc0013.h`, `include/tuner_fc2580.h`, `src/tuner_e4k.c` (detection only), `src/rtl_eeprom.c` (EEPROM layout), `src/rtl_test.c` (test-mode pattern), `src/tuner_fc2580.c` and the FC2580 parts of `src/librtlsdr.c` (tuner hooks, gain list, open/direct-sampling/offset-tuning paths) for section 12; `src/tuner_fc0013.c` and the FC0013 parts of `src/librtlsdr.c` (tuner hooks, gain list, tuner clock, open/direct-sampling/offset-tuning paths) for section 13.
  - rtlsdrblog rtl-sdr-blog, commit `81c394da3c97`: the same files, for the RTL-SDR Blog V4 / V4L differences, bias tee and EEPROM-forced bias tee.
    - General knowledge of the osmocom rtl-sdr wiki's tuner table (FC2580 and FC0013 usable ranges), only in 12.10, 13.11 and open questions.
  - No public R820T, FC2580 or FC0013 register datasheet was used. Where this spec names what a bit "does", that comes from the reference's own descriptions and is marked as such; the *values* are what matters.

## Implementation status

- **Implemented in:** `plugins/devices/rtlsdr/src/` (`rtl.rs` driver over an async control-transfer port, `calc.rs` register maths, `fc2580.rs`, `fc0013.rs`, `lib.rs` device plugin for nusb and WebUSB). USB transport and bulk streaming: `adapters/usb/src/lib.rs`. The rtl_tcp server (`plugins/devices/rtltcp/src/server.rs`) shares a local stick over the network.
- **Done:** 1 (ids, endpoint, cu8 format), 2, 3, 4, 5 (an unknown tuner opens in direct sampling mode 1), E4000 and FC0012 (ported from osmocom's `tuner_e4k.c` and `tuner_fc0012.c` in `e4k.rs` and `fc0012.rs`, not in this spec; untested on hardware), 6, 7, 8 (R820T/R820T2/R828D, Blog V4 and V4L input switching, generic R828D input), 9.1–9.5, 10.1, 10.3 (GPIO 0), 10.5, 11, 12 and 13.
- **Partial:** 8.8: a separate bandwidth setting (`bandwidth_hz`, 200 kHz to 8 MHz) sets the IF filter on R82xx and E4000; without it the filter follows the sample rate. 5.2: no user crystal override.
- **Not implemented:** 10.2, 12.9, 13.10 offset tuning; Blog fork automatic direct sampling (10.1); EEPROM read and write (10.4) and the EEPROM-forced bias tee (10.3); isochronous or other transfer types.
- **Added (not in this spec):** a `dither` setting (R0x12 bit 4, 1 = off) that coherent receivers turn off; a check that stops with an error when the stick keeps replaying one sample block (`repeats` in `lib.rs`).
- **Tests:** `calc.rs`: `fir_matches_spec`, `if_registers_match_spec`, `resampler_matches_spec`, `ppm_matches_spec`, `pll_matches_worked_examples`, `mux_rows`, `bandwidth_matches_spec`, `gains_match_spec`. `rtl.rs` (recording fake USB): `open_detects_r820t_and_matches_shadow_after_init`, `baseband_init_writes_fir_and_dummy_reads`, `tune_100mhz_writes_example_a_burst`, `rate_2048k_then_tune_matches_example_c`, `gain_manual_and_auto`, `direct_sampling_selects_i_or_q_branch`, `bias_tee_toggles_gpio0_level`. `fc2580.rs`: `spec_12_11_vectors`, `crystal_28_8_and_filter_bytes`, `hz_resolution_and_range`. `fc0013.rs`: `spec_13_12_vectors`, `range_edges_and_gap`, `tracking_and_gain`. `lib.rs`: `start_then_only_changed_settings_reach_the_stick`, `cu8_centres_on_127_5`, `finds_a_replayed_block_only`, and the hardware-only `live_dongle_streams_without_drops` (ignored by default).
- **Deviations from this spec:**
  - The bias tee is turned off on close (11.3).
  - Direct sampling mode 0 is refused when no tuner was detected (10.1): there is no tuner to bring back.
  - PLL not locked is an error, at init and on every tune (8.5, 8.6); an LO below 27.66 MHz is an error (open questions 4, 6).
  - FC2580: internal AGC at init instead of voltage mode (12.4); PLL maths in Hz rather than kHz (same registers on whole-kHz frequencies, 12.11); ppm also corrects the tuner crystal (12.3); range 1–1850 MHz; no gain list, so the app hides the gain slider (12.8).
  - FC0013: 948.6–950 MHz is tuned with the ×2 row instead of being refused (13.11).
  - Streaming: 16 bulk transfers of 64 KiB. A single failed transfer clears the endpoint and streaming goes on; the stick is dropped when it is unplugged or 3 transfers in a row fail (11.2 describes the reference rule).
  - The rtl_tcp server accepts a bias-tee command only from this machine (loopback), and drops a client that stops reading for 5 s.
- **`shortcut:` limits in the code:**
  - `rtl.rs`: no 5 ms wait before each FC2580 filter-calibration poll; USB latency covers it.
  - `rtl.rs`: FC2580 uses the band's own filter after each tune (VHF 6.8, UHF 7.8, L 1.53 MHz), not one picked from a wanted bandwidth.
  - `lib.rs` (browser): tuning and setting errors come back from the next `read` and stop the source.
  - `plugins/devices/rtltcp/src/lib.rs`: rtl_tcp does not say if a stick is a Blog V4, so HF up-conversion below 24 MHz is refused on an R82xx; no browser support (no raw TCP).

Conventions in this document:

- Hex is `0x..`. "Rxx" means tuner (R82xx) register `0xxx`, e.g. R0x1a.
- "Set R0x05 bits 3:0 to v" means a read-modify-write on the driver's own copy of the register (see 8.2): `new = (old & ~mask) | (v & mask)`.
- "Demod p1 0x15 ← 0x01" means a demodulator register write, page 1, address 0x15, value 0x01, 1 byte (section 2.3).
- "SYS 0x3001", "USB 0x2148" are registers in the SYS and USB blocks (section 2.2).
- Frequencies in Hz unless stated. `floor` means truncation toward minus infinity, `trunc` truncation toward zero.

---

## Behaviour

### 1. USB device, endpoints, sample format

#### 1.1 Known vendor/product ids

Match a device if its (VID, PID) is in this table. The name is informational.

| VID | PID | Name |
|---|---|---|
| 0x0bda | 0x2832 | Generic RTL2832U |
| 0x0bda | 0x2838 | Generic RTL2832U OEM (most "RTL-SDR" dongles, incl. RTL-SDR Blog V3/V4) |
| 0x0413 | 0x6680 | DigitalNow Quad DVB-T PCI-E card |
| 0x0413 | 0x6f0f | Leadtek WinFast DTV Dongle mini D |
| 0x0458 | 0x707f | Genius TVGo DVB-T03 USB dongle (Ver. B) |
| 0x0ccd | 0x00a9 | Terratec Cinergy T Stick Black (rev 1) |
| 0x0ccd | 0x00b3 | Terratec NOXON DAB/DAB+ USB dongle (rev 1) |
| 0x0ccd | 0x00b4 | Terratec Deutschlandradio DAB Stick |
| 0x0ccd | 0x00b5 | Terratec NOXON DAB Stick - Radio Energy |
| 0x0ccd | 0x00b7 | Terratec Media Broadcast DAB Stick |
| 0x0ccd | 0x00b8 | Terratec BR DAB Stick |
| 0x0ccd | 0x00b9 | Terratec WDR DAB Stick |
| 0x0ccd | 0x00c0 | Terratec MuellerVerlag DAB Stick |
| 0x0ccd | 0x00c6 | Terratec Fraunhofer DAB Stick |
| 0x0ccd | 0x00d3 | Terratec Cinergy T Stick RC (Rev.3) |
| 0x0ccd | 0x00d7 | Terratec T Stick PLUS |
| 0x0ccd | 0x00e0 | Terratec NOXON DAB/DAB+ USB dongle (rev 2) |
| 0x1554 | 0x5020 | PixelView PV-DT235U(RN) |
| 0x15f4 | 0x0131 | Astrometa DVB-T/DVB-T2 |
| 0x15f4 | 0x0133 | HanfTek DAB+FM+DVB-T |
| 0x185b | 0x0620 | Compro Videomate U620F |
| 0x185b | 0x0650 | Compro Videomate U650F |
| 0x185b | 0x0680 | Compro Videomate U680F |
| 0x1b80 | 0xd393 | GIGABYTE GT-U7300 |
| 0x1b80 | 0xd394 | DIKOM USB-DVBT HD |
| 0x1b80 | 0xd395 | Peak 102569AGPK |
| 0x1b80 | 0xd397 | KWorld KW-UB450-T USB DVB-T Pico TV |
| 0x1b80 | 0xd398 | Zaapa ZT-MINDVBZP |
| 0x1b80 | 0xd39d | SVEON STV20 DVB-T USB & FM |
| 0x1b80 | 0xd3a4 | Twintech UT-40 |
| 0x1b80 | 0xd3a8 | ASUS U3100MINI_PLUS_V2 |
| 0x1b80 | 0xd3af | SVEON STV27 DVB-T USB & FM |
| 0x1b80 | 0xd3b0 | SVEON STV21 DVB-T USB & FM |
| 0x1d19 | 0x1101 | Dexatek DK DVB-T Dongle (Logilink VG0002A) |
| 0x1d19 | 0x1102 | Dexatek DK DVB-T Dongle (MSI DigiVox mini II V3.0) |
| 0x1d19 | 0x1103 | Dexatek Technology Ltd. DK 5217 DVB-T Dongle |
| 0x1d19 | 0x1104 | MSI DigiVox Micro HD |
| 0x1f4d | 0xa803 | Sweex DVB-T USB |
| 0x1f4d | 0xb803 | GTek T803 |
| 0x1f4d | 0xc803 | Lifeview LV5TDeluxe |
| 0x1f4d | 0xd286 | MyGica TD312 |
| 0x1f4d | 0xd803 | PROlectrix DV107669 |

Device index N = the N-th matching device in bus enumeration order. Devices can also be selected by USB serial-number string descriptor.

#### 1.2 Interface and endpoints

- Use **interface 0**. On Linux a kernel DVB driver (`dvb_usb_rtl28xxu`) may own it; detach it before claiming (and optionally re-attach on close). Nothing to detach on macOS/Windows (WinUSB).
- Control transfers on endpoint 0 carry all register traffic (section 2).
- Samples arrive on **bulk IN endpoint 0x81**.
- Transfer length must be a **multiple of 512 bytes**. The reference default is **15 concurrent transfers of 262 144 bytes (16·32·512)** each, timeout 0 (infinite). Any multiple of 512 works; smaller buffers lower latency, more in flight reduces drops. A synchronous single bulk read of a multiple of 512 bytes also works.
- Control transfer timeout: 300 ms.

#### 1.3 Sample format

- Stream of **unsigned 8-bit** bytes, interleaved **I, Q, I, Q, …** (byte 0 is I).
- Zero is **127.5**. Convert with `x = (byte − 127.5) / 127.5` → range about [−1, +1].
- Byte rate = 2 × sample rate.
- The first samples after a buffer reset may be stale; the stream is continuous, no headers or framing.
- **Test mode** (section 9.4) replaces samples with an incrementing 8-bit counter (each byte = previous + 1, wrapping at 256). Gaps in the counter reveal dropped data.

---

### 2. Control-transfer register access

All register access uses **vendor** control transfers to the device, **bRequest = 0**.

| Direction | bmRequestType | Data stage |
|---|---|---|
| Read | 0xC0 (device-to-host, vendor, device) | IN, `len` bytes |
| Write | 0x40 (host-to-device, vendor, device) | OUT, `len` bytes |

#### 2.1 Blocks

Registers live in "blocks". The block number goes into the high byte of wIndex.

| Block | Number | Used for |
|---|---|---|
| DEMOD | 0 | (demod uses its own addressing, 2.3) |
| USB | 1 | USB endpoint/FIFO control |
| SYS | 2 | Power, GPIO |
| TUN | 3 | (not used) |
| ROM | 4 | (not used) |
| IR | 5 | (not used) |
| IIC | 6 | I2C master (tuner, EEPROM) |

#### 2.2 Block (USB / SYS / IIC) access

| Field | Read | Write |
|---|---|---|
| wValue | register address (16 bit), or I2C address for IIC | same |
| wIndex | `block << 8` | `(block << 8) | 0x10` |

So wIndex bit 4 (0x10) is the write flag.

Byte order:

- **Writes** of a 1-byte value send that byte. Writes of a 2-byte value send the **high byte first** then the low byte (e.g. "write 0x1002, 2 bytes" sends `10 02`). To avoid any doubt, this spec gives raw byte sequences for every 2-byte write.
- **Reads**: byte 0 of the response is the register at the given address. Only 1-byte reads are needed by this driver.

USB block registers (16-bit addresses):

| Address | Name (descriptive) |
|---|---|
| 0x2000 | USB system control |
| 0x2010 | USB control |
| 0x2014 | USB status |
| 0x2144 | EPA (bulk endpoint) config |
| 0x2148 | EPA control (FIFO reset / stall) |
| 0x2158 | EPA max packet size |
| 0x215a | EPA max packet size 2 |
| 0x2160 | EPA FIFO config |

SYS block registers:

| Address | Name | Notes |
|---|---|---|
| 0x3000 | Demod control | 0xE8 = power on demod + ADCs; 0x20 = power off |
| 0x3001 | GPIO output value (GPO) | bit n = level of GPIO n |
| 0x3002 | GPIO input value (GPI) | |
| 0x3003 | GPIO output enable (GPOE) | bit n = 1 → output driver enabled |
| 0x3004 | GPIO direction (GPD) | bit n = 1 → input, 0 → output |
| 0x3005 / 0x3006 | Sys interrupt enable / status | unused |
| 0x3007 / 0x3008 | GPIO config 0 / 1 | unused |
| 0x3009 / 0x300a | Sys interrupt enable / status 1 | unused |
| 0x300b | Demod control 1 | 0x22 at power-on |
| 0x300c | IR suspend | unused |

#### 2.3 Demodulator register access (paged)

The demod has pages 0..4 (this driver uses pages 0, 1 and 0x0a for the dummy read). Address is 8 bits.

| Field | Read | Write |
|---|---|---|
| wValue | `(addr << 8) | 0x20` | `(addr << 8) | 0x20` |
| wIndex | `page` | `0x10 | page` |

- 1-byte write: data = the byte. 2-byte write: high byte first (byte for `addr`, then byte for `addr+1`).
- **After every demod write, do a dummy 1-byte demod read of page 0x0a, address 0x01** (wValue 0x0120, wIndex 0x000a) and discard the result. The demod needs it; the reference does this unconditionally after each demod write. A write is successful when the OUT transfer reports `len` bytes.

Example: "Demod p1 0x01 ← 0x14" is OUT, bmRequestType 0x40, bRequest 0, wValue 0x0120, wIndex 0x0011, data `14`; then IN, 0xC0, 0, wValue 0x0120, wIndex 0x000a, 1 byte.

#### 2.4 GPIO helpers

- **Make GPIO n an output:** read SYS 0x3004, clear bit n, write it back; read SYS 0x3003, set bit n, write it back.
- **Set GPIO n level:** read SYS 0x3001, set or clear bit n, write it back.
- (Optional) make GPIO n an input: set bit n in 0x3004, clear bit n in 0x3003. Read level from 0x3002.

---

### 3. I2C to the tuner through the RTL2832U

#### 3.1 I2C repeater (gate)

The tuner sits behind an I2C repeater in the demod. It must be **enabled before any tuner I2C traffic and disabled afterwards**:

| Action | Write |
|---|---|
| Repeater ON | Demod p1 0x01 ← 0x18 |
| Repeater OFF | Demod p1 0x01 ← 0x10 |

(Demod p1 0x01 also holds the soft-reset bit, section 4: 0x14 = reset asserted, 0x10 = normal.) The EEPROM (address 0xA0) is reachable without the repeater.

Wrap each public tuner operation (init, tune, set gain, set gain mode, set bandwidth, standby) in repeater ON … OFF. Leaving the repeater on is harmless for correctness; the Blog fork leaves it on after several operations.

#### 3.2 I2C transactions

I2C uses the IIC block (6) of section 2.2. The I2C address is the **8-bit (write) form**, placed in wValue.

| Operation | Transfer |
|---|---|
| Write `[reg, d0, d1, …]` | OUT, wValue = i2c_addr, wIndex = 0x0610, data = register address byte followed by data bytes |
| Set read pointer | OUT, wValue = i2c_addr, wIndex = 0x0610, data = `[reg]` (1 byte) |
| Read n bytes | IN, wValue = i2c_addr, wIndex = 0x0600, length n |

Generic "read register" (used for tuner probing): set read pointer then read 1 byte. A write succeeds when the transfer reports the full length.

#### 3.3 I2C addresses

| Device | 8-bit address | 7-bit |
|---|---|---|
| R820T / R820T2 (and V4L) | 0x34 | 0x1a |
| R828D (incl. RTL-SDR Blog V4) | 0x74 | 0x3a |
| E4000 | 0xC8 | 0x64 |
| FC0012, FC0013 | 0xC6 | 0x63 |
| FC2580 | 0xAC | 0x56 |
| EEPROM | 0xA0 | 0x50 |

#### 3.4 R82xx-specific I2C rules

- **Write length:** at most **8 bytes per I2C transfer including the register-address byte**, i.e. at most 7 data bytes. Longer writes to consecutive registers are split: first chunk to `reg` with 7 bytes, next chunk to `reg+7`, and so on (the tuner auto-increments).
- **Reads always start at register 0x00**: write the single byte `0x00`, then read n bytes; byte k of the response is register k. The driver only ever reads status registers 0..4 this way.
- **Every byte read from an R82xx is bit-reversed**: bit 7 ↔ bit 0, 6 ↔ 1, 5 ↔ 2, 4 ↔ 3. Reverse each received byte before interpreting it. (Example: received 0x96 → 0x69.) The probe in section 5 compares the **raw** byte (not reversed) against 0x69.
- Registers 0x05..0x1f are effectively write-only (reads start at 0x00 and only the status registers are used); the driver keeps a **shadow copy** of them (8.2).

---

### 4. RTL2832U baseband initialisation (in order)

Done at open, right after claiming the interface.

0. **Liveness check:** USB 0x2000 ← `09` (1 byte). If this control transfer fails, issue a USB port reset of the device and continue.

Then:

| # | Write | Bytes / value | Purpose |
|---|---|---|---|
| 1 | USB 0x2000 | `09` | USB system control init |
| 2 | USB 0x2158 | `00 02` | EPA max packet size (0x0200 = 512 in little-endian register) |
| 3 | USB 0x2148 | `10 02` | EPA control: hold FIFO in reset/stall |
| 4 | SYS 0x300b | `22` | Demod control 1 (power-on) |
| 5 | SYS 0x3000 | `E8` | Demod control: power on demod and ADCs |
| 6 | Demod p1 0x01 | `14` | Soft reset asserted (bit 2) |
| 7 | Demod p1 0x01 | `10` | Soft reset released |
| 8 | Demod p1 0x15 | `00` | Spectrum inversion off |
| 9 | Demod p1 0x16 | `00 00` (2 bytes) | Adjacent-channel rejection off |
| 10 | Demod p1 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b | `00` each (six 1-byte writes) | Clear DDC shift and IF frequency registers |
| 11 | Demod p1 0x1c … 0x2f | 20 FIR bytes, one 1-byte write each (4.1) | Decimation FIR |
| 12 | Demod p0 0x19 | `05` | SDR mode on, digital AGC off |
| 13 | Demod p1 0x93 | `F0` | Init FSM state-holding register |
| 14 | Demod p1 0x94 | `0F` | Init FSM state-holding register |
| 15 | Demod p1 0x11 | `00` | AGC (en_dagc) off (reportedly no effect) |
| 16 | Demod p1 0x04 | `00` | RF and IF AGC loops off |
| 17 | Demod p0 0x61 | `60` | PID filter off |
| 18 | Demod p0 0x06 | `80` | ADC I/Q datapath default (no swap) |
| 19 | Demod p1 0xb1 | `1B` | Zero-IF mode on + DC cancellation + IQ estimation/compensation |
| 20 | Demod p0 0x0d | `83` | Disable 4.096 MHz clock output on pin TP_CK0 |

#### 4.1 FIR coefficients

The demod runs a symmetric 32-tap low-pass FIR at the crystal rate. Only the first 16 taps are programmed (outer tap first, innermost last); the other 16 mirror them. Taps 0–7 are 8-bit signed, taps 8–15 are 12-bit signed.

Default taps (these are the values that work; the DVB driver uses different ones):

| Tap | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
|---|---|---|---|---|---|---|---|---|
| Value | −54 | −36 | −41 | −40 | −32 | −14 | 14 | 53 |

| Tap | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15 |
|---|---|---|---|---|---|---|---|---|
| Value | 101 | 156 | 215 | 273 | 327 | 372 | 404 | 421 |

Packing into 20 bytes (byte i goes to demod p1 address 0x1c + i):

- Bytes 0–7: taps 0–7 as two's-complement bytes.
- Bytes 8–19: taps 8–15 taken in pairs (a, b) = (8,9), (10,11), (12,13), (14,15). Each pair is 24 bits, big-endian, a in the top 12 bits and b in the low 12 bits (both two's complement, 12 bits):
  - byte 0 of the pair = bits 11..4 of a
  - byte 1 = (bits 3..0 of a) << 4 | (bits 11..8 of b)
  - byte 2 = bits 7..0 of b
- Reject (do not write) if any 8-bit tap is outside −128..127 or any 12-bit tap is outside −2048..2047.

Resulting bytes for the defaults (test vector), addresses 0x1c..0x2f:

```
ca dc d7 d8 e0 f2 0e 35 06 50 9c 0d 71 11 14 71 74 19 41 a5
```

---

### 5. Tuner detection

After baseband init (section 4):

1. Read the USB **manufacturer** and **product** string descriptors (ASCII). They are needed for RTL-SDR Blog model detection (5.1).
2. Repeater ON.
3. Probe in this exact order; stop at the first match. Each probe is "read 1 byte from register R at address A" (3.2), compared **raw** (no bit reversal):

| Order | Tuner | I2C addr | Check reg | Expected | Notes |
|---|---|---|---|---|---|
| 1 | Elonics E4000 | 0xC8 | 0x02 | 0x40 | |
| 2 | Fitipower FC0013 | 0xC6 | 0x00 | 0xA3 | |
| 3 | Rafael R820T / R820T2 | 0x34 | 0x00 | 0x69 | Also RTL-SDR Blog V3 and V4L |
| 4 | Rafael R828D | 0x74 | 0x00 | 0x69 | Also RTL-SDR Blog V4 |
| — | *before probes 5–6:* make GPIO 4 an output, set GPIO 4 = 1, then GPIO 4 = 0 (tuner reset pulse) | | | | |
| 5 | FCI FC2580 | 0xAC | 0x01 | 0x56 after masking with 0x7F | |
| 6 | Fitipower FC0012 | 0xC6 | 0x00 | 0xA1 | On match, make GPIO 6 an output (V/U band filter switch on those boards) |

4. If nothing matches, the tuner is "unknown": enable direct-sampling mode on input I (section 10.1) so the device is still usable for HF on modified hardware.
5. **FC2580** is supported: see section 12. **FC0013** is supported: see section 13. Note that the FC0013 probe (order 2) runs before the GPIO 4 reset pulse, so no GPIO is touched for an FC0013.
6. E4000, FC0012: supported by a direct port of the reference's tuner files (`plugins/devices/rtlsdr/src/e4k.rs`, `fc0012.rs`), not described in this spec.

#### 5.1 RTL-SDR Blog model detection

Exact, case-sensitive string compare of the USB descriptors read in step 1:

| Manufacturer | Product | Model | Tuner found |
|---|---|---|---|
| `RTLSDRBlog` | `Blog V4` | RTL-SDR Blog V4 | R828D |
| `RTLSDRBlog` | `Blog V4L` | RTL-SDR Blog V4 Lite | R820T |
| anything else | | generic | |

#### 5.2 Tuner crystal

- RTL2832U crystal (`xtal_rtl`): **28.8 MHz** nominal. A user override is allowed only within 28.8 MHz ± 1 kHz.
- Tuner crystal (`xtal_tuner`): by default the same 28.8 MHz (the tuner is clocked from the RTL's crystal).
- **Exception:** R828D that is **not** an RTL-SDR Blog V4 → tuner crystal **16 MHz**. The Blog V4 (R828D) uses **28.8 MHz**.
- An application may override the tuner crystal; 0 means "same as RTL crystal".

---

### 6. Per-tuner demod setup (R820T / R820T2 / R828D; FC2580 and FC0013 at the end)

Right after detection, with the repeater still ON:

| # | Write | Value | Why |
|---|---|---|---|
| 1 | Demod p1 0xb1 | `1A` | Zero-IF mode **off** (DC cancel + IQ comp stay on) — R82xx outputs a low IF, not baseband |
| 2 | Demod p0 0x08 | `4D` | Only the In-phase ADC input enabled (real IF signal on one ADC) |
| 3 | Set IF frequency (6.1) | 3 570 000 Hz | R82xx default IF (3.57 MHz is its DVB-T 6 MHz-mode IF; 4.57 MHz for 7/8 MHz) |
| 4 | Demod p1 0x15 | `01` | **Spectrum inversion on** (R82xx IF is low-side-inverted) |

Then run the R82xx tuner init (section 8.3), then Repeater OFF.

Then (Blog fork only, optional feature): read the whole EEPROM (section 10.4); if byte 7 bit 1 (0x02) is **clear**, force the bias tee on permanently (10.3).

For **FC2580** and **FC0013** (and the other non-R82xx tuners) the reference writes **nothing** tuner-specific here; the demod stays as baseband init (section 4) left it. The resulting state, which an implementation should write explicitly:

| Setting | Register | Value for FC2580 and FC0013 | Note |
|---|---|---|---|
| Zero-IF (baseband input) | Demod p1 0xb1 | `1B` (on, + DC cancel + IQ comp) | already set by 4 step 19 |
| ADC inputs | Demod p0 0x08 | `CD` (In-phase **and** Quadrature ADC) | **not written by the reference at open** (only when leaving direct sampling); write it, because a previous session may have left `4D` |
| IF frequency (6.1) | p1 0x19..0x1b | 0 → `00 00 00` | already cleared by 4 step 10; nonzero only with offset tuning (12.9, 13.10) |
| Spectrum inversion | Demod p1 0x15 | `00` (off) | already set by 4 step 8 |
| I/Q datapath | Demod p0 0x06 | `80` (no swap) | already set by 4 step 18 |

Then run the FC2580 init (12.4) with the repeater still ON, then Repeater OFF. The FC2580 outputs complex baseband (zero IF) on both ADCs.

For FC0013 the demod table is the same (zero IF, both ADCs, IF 0, no spectrum inversion); then run the FC0013 init (13.4) with the repeater still ON, then Repeater OFF.

#### 6.1 Demod IF frequency (DDC) registers

The demod's digital down-converter shifts the spectrum by the IF. To shift by `f_if` Hz:

- `xtal = trunc(28 800 000 × (1 + ppm / 1e6))` — the **ppm-corrected** RTL crystal (5.2, 7.3).
- `v = −trunc(f_if × 2^22 / xtal)` (compute the product in floating point or 64-bit, truncate the positive quotient, then negate). v is a 22-bit two's-complement value.
- Demod p1 0x19 ← (v >> 16) & 0x3F
- Demod p1 0x1a ← (v >> 8) & 0xFF
- Demod p1 0x1b ← v & 0xFF

Test vectors (xtal 28.8 MHz, ppm 0):

| f_if (Hz) | v | p1 0x19 | 0x1a | 0x1b |
|---|---|---|---|---|
| 0 | 0 | 00 | 00 | 00 |
| 1 625 000 | −236 657 | 3C | 63 | 8F |
| 2 300 000 | −334 961 | 3A | E3 | 8F |
| 3 570 000 | −519 918 | 38 | 11 | 12 |
| 4 570 000 | −665 554 | 35 | D8 | 2E |

---

### 7. Sample rate and ppm correction

#### 7.1 Allowed rates

Accept `rate` only if **225 001 ≤ rate ≤ 300 000** or **900 001 ≤ rate ≤ 3 200 000** (Hz). Reject others. (Above ~2.56 Msps samples may be dropped by USB; 3.2 Msps is the hard maximum.)

#### 7.2 Resampler ratio

Uses the **nominal** (not ppm-corrected) RTL crystal, `X = 28 800 000` (or the user-set RTL crystal).

1. `ratio = floor(X × 2^22 / rate)`, then clear the two lowest bits: `ratio &= 0x0FFFFFFC`.
2. The hardware sign-extends bit 27: `ratio_hw = ratio | ((ratio & 0x08000000) << 1)`.
3. Actual rate: `real_rate = X × 2^22 / ratio_hw` (floating point). Report this (rounded down to integer) as the current sample rate.
4. Write:
   - Demod p1 0x9f ← (ratio >> 16) as 2 bytes, high byte first
   - Demod p1 0xa1 ← (ratio & 0xFFFF) as 2 bytes, high byte first

Full set-rate procedure, in order:

1. Validate (7.1), compute ratio and real_rate.
2. Store real_rate as current rate.
3. Tuner bandwidth (R82xx): if the user set an explicit bandwidth use it, else use real_rate; run section 8.8 inside Repeater ON/OFF. (This also rewrites the demod IF registers and retunes.) FC2580: see 12.7 (no IF change, no retune). FC0013: nothing (13.6).
4. Write the ratio registers (step 4 above).
5. Write the ppm sample-clock correction (7.3).
6. Soft reset: Demod p1 0x01 ← 0x14, then ← 0x10.
7. (Offset tuning is not used with R82xx.)

Test vectors (X = 28.8 MHz):

| Requested | ratio | p1 0x9f bytes | p1 0xa1 bytes | Real rate |
|---|---|---|---|---|
| 250 000 | 0x0CCCCCCC | `0C CC` | `CC CC` | 250 000.0004 |
| 960 000 | 0x07800000 | `07 80` | `00 00` | 960 000 |
| 1 000 000 | 0x07333330 | `07 33` | `33 30` | 1 000 000.0265 |
| 1 024 000 | 0x07080000 | `07 08` | `00 00` | 1 024 000 |
| 1 800 000 | 0x04000000 | `04 00` | `00 00` | 1 800 000 |
| 2 048 000 | 0x03840000 | `03 84` | `00 00` | 2 048 000 |
| 2 400 000 | 0x03000000 | `03 00` | `00 00` | 2 400 000 |
| 2 560 000 | 0x02D00000 | `02 D0` | `00 00` | 2 560 000 |
| 3 200 000 | 0x02400000 | `02 40` | `00 00` | 3 200 000 |

#### 7.3 ppm crystal correction

A single integer `ppm` corrects both clocks.

**(a) Sample clock** (demod):
- `offs = trunc(−ppm × 2^24 / 1e6)` as a signed 16-bit value.
- Demod p1 0x3f ← offs & 0xFF
- Demod p1 0x3e ← (offs >> 8) & 0x3F

| ppm | p1 0x3e | p1 0x3f |
|---|---|---|
| 0 | 00 | 00 |
| +1 | 3F | F0 |
| −1 | 00 | 10 |
| +50 | 3C | BA |
| −50 | 03 | 46 |

**(b) Tuner and DDC**: everywhere a crystal frequency is used for frequency synthesis — the R82xx PLL reference (8.5) and the demod IF registers (6.1) — use `trunc(xtal_nominal × (1 + ppm/1e6))`. **Exception: the FC2580 PLL (12.6) uses a fixed 16.384 MHz with no ppm correction** in the reference; see 12.3. The FC0013 PLL (13.5) does use the ppm-corrected tuner crystal (13.3).

**When ppm changes:** write (a); recompute the corrected tuner crystal; if a centre frequency is set, retune (which rewrites the PLL). The reference does **not** rewrite the demod IF registers on a ppm change (they are refreshed on the next sample-rate/bandwidth change); an implementation may refresh them immediately — that is more correct. Setting the same ppm twice is a no-op.

---

### 8. R82xx tuner (R820T, R820T2, R828D)

#### 8.1 Register map (fields used)

Registers 0x00–0x04 are read-only status (read via 3.4, bit-reversed). Registers 0x05–0x1f are written.

| Reg | Bits | Meaning (as described by the reference) |
|---|---|---|
| 0x00 | all | Chip ID; raw read 0x69 |
| 0x02 | 6 | PLL lock (1 = locked) |
| 0x02 | 5:0 | VCO band / xtal check value |
| 0x04 | 5:4 | VCO fine-tune indicator |
| 0x04 | 3:0 | Filter calibration code |
| 0x05 | 7 | Loop-through: 1 = off |
| 0x05 | 6 | Cable-1 input enable (1 = on) |
| 0x05 | 5 | Air-in input: 0 = enabled, 1 = disabled |
| 0x05 | 4 | LNA gain mode: 0 = auto, 1 = manual |
| 0x05 | 3:0 | LNA gain index (manual) |
| 0x06 | 6 | Power detector (pre-detect) |
| 0x06 | 5:4 | Filter gain / "+3 dB, 6 MHz" |
| 0x06 | 3 | Cable-2 input enable (1 = on) |
| 0x07 | 7 | Image-rejection polarity |
| 0x07 | 4 | Mixer gain mode: 1 = auto, 0 = manual |
| 0x07 | 3:0 | Mixer gain index (manual) |
| 0x08, 0x09 | 5:0 | Image rejection (phase/gain) adjust — set to 0 on every tune |
| 0x0a | 6:5 | Filter current |
| 0x0a | 4 | Filter Q / IF bandwidth group bit |
| 0x0a | 3:0 | Filter calibration code |
| 0x0b | 7:5 | IF high-pass corner selection |
| 0x0b | 4 | Filter calibration trigger |
| 0x0b | 3:0 | IF low-pass filter code |
| 0x0c | 7, 4:0 | VGA control; bits 3:0 = VGA gain code |
| 0x0d | all | LNA AGC thresholds (high/low) |
| 0x0e | all | Mixer AGC thresholds (high/low) |
| 0x0f | 7 | Filter extension widest |
| 0x0f | 2 | Calibration clock enable |
| 0x10 | 7:5 | PLL output divider select (D) |
| 0x10 | 4 | Reference divide-by-2 (always 0 here) |
| 0x10 | 3, 1:0 | Xtal drive / load capacitor |
| 0x11 | 5:3 | Charge-pump current |
| 0x12 | 7:5 | VCO current (smaller code = more current) |
| 0x12 | 4 | Sigma-delta dither: 1 = disabled (Blog fork) |
| 0x12 | 3 | SDM power: 1 = SDM off (integer-N), 0 = on |
| 0x13 | 5:0 | Version / init flag (written 49) |
| 0x14 | 7:6, 5:0 | PLL integer: SI (bits 7:6), NI (bits 5:0) |
| 0x15 | all | SDM fraction low byte |
| 0x16 | all | SDM fraction high byte |
| 0x17 | 5:4 | Divider buffer current |
| 0x17 | 3 | "Open drain" (Blog V4: notch filters, 1 = on) |
| 0x19 | 6:5 | RF poly-filter current |
| 0x1a | 7:6 | RF mux (tracking-filter path; 01 = bypass) |
| 0x1a | 5:4 | AGC clock |
| 0x1a | 3:2 | PLL autotune clock (00 = 128 kHz, bit 3 = 1 → 8 kHz) |
| 0x1a | 1:0 | Poly-mux (RF filter band: 2 = low, 1 = mid, 0 = high) |
| 0x1b | all | Tracking-filter band (high nibble, low nibble) |
| 0x1c | 7:3 | Mixer "top" (AGC take-over point); bit 2 discharge mode |
| 0x1d | 7:6, 2:0 | LNA top / detector bandwidth; 5:3 LNA top |
| 0x1e | 6:5 | Channel-filter extension; 4:0 LNA discharge current |
| 0x1f | 7 | Loop-through attenuation |

#### 8.2 Shadow registers

Keep a 27-byte copy of registers 0x05..0x1f. Every write updates the copy; every masked change is computed from the copy (never from a read). You may skip an I2C write if the bytes are already equal to the copy (the reference does; it is an optimisation only, but **do not** skip writes that are meant to re-trigger hardware, e.g. 0x0b bit 4 — those always change value, so this is safe).

**Initial register table** (registers 0x05..0x1f):

| Reg | 05 | 06 | 07 | 08 | 09 | 0a | 0b | 0c | 0d | 0e | 0f | 10 | 11 | 12 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Value | 83 | 32 | 75 | C0 | 40 | D6 | 6C | F5 | 63 | 75 | 68 | 6C | 83 | 80 |

| Reg | 13 | 14 | 15 | 16 | 17 | 18 | 19 | 1a | 1b | 1c | 1d | 1e | 1f |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Value | 00 | 0F | 00 | C0 | 30 | 48 | CC | 60 | 00 | 54 | AE | 4A | C0 |

Blog fork variant: register 0x06 = **0x30** instead of 0x32.

(The reference also writes three zero bytes to registers 0x20, 0x21, 0x22 as part of the same burst; harmless, optional.)

#### 8.3 Tuner init (after detection, repeater ON)

1. Write the initial table (8.2) to registers 0x05..0x1f as a burst, split into chunks of ≤ 7 data bytes (0x05–0x0b, 0x0c–0x12, 0x13–0x19, 0x1a–0x1f). Shadow = table.
2. Set the xtal-capacitor selection to "high cap, 0 pF" (used by 8.4: the xtal bits of 0x10 are always set to 0 on tune). (The reference has an xtal auto-check routine but does not use it.)
3. **Standard setup + filter calibration** (8.6). This also sets the current IF to 3 570 000 Hz.
4. **System/AGC setup** (8.7).
5. Mark tuner as initialised (standby is skipped if never initialised).

#### 8.4 Frequency-dependent front-end ("mux") settings

Applied on every tune, **using the LO frequency** (RF + IF, see 8.9), in whole MHz (`MHz = trunc(lo / 1e6)`). Pick the last row whose start ≤ MHz.

| Start (MHz) | R0x17 bit 3 ("open drain") | R0x1a bits 7:6,1:0 value (mask 0xC3) | R0x1b (tracking filter) | Xtal cap (20 pF / 10 pF / 0 pF) |
|---|---|---|---|---|
| 0 | 1 (0x08) | 0x02 | 0xDF | 2 / 1 / 0 |
| 50 | 1 | 0x02 | 0xBE | 2 / 1 / 0 |
| 55 | 1 | 0x02 | 0x8B | 2 / 1 / 0 |
| 60 | 1 | 0x02 | 0x7B | 2 / 1 / 0 |
| 65 | 1 | 0x02 | 0x69 | 2 / 1 / 0 |
| 70 | 1 | 0x02 | 0x58 | 2 / 1 / 0 |
| 75 | 0 (0x00) | 0x02 | 0x44 | 2 / 1 / 0 |
| 80 | 0 | 0x02 | 0x44 | 2 / 1 / 0 |
| 90 | 0 | 0x02 | 0x34 | 1 / 1 / 0 |
| 100 | 0 | 0x02 | 0x34 | 1 / 1 / 0 |
| 110 | 0 | 0x02 | 0x24 | 1 / 1 / 0 |
| 120 | 0 | 0x02 | 0x24 | 1 / 1 / 0 |
| 140 | 0 | 0x02 | 0x14 | 1 / 1 / 0 |
| 180 | 0 | 0x02 | 0x13 | 0 / 0 / 0 |
| 220 | 0 | 0x02 | 0x13 | 0 / 0 / 0 |
| 250 | 0 | 0x02 | 0x11 | 0 / 0 / 0 |
| 280 | 0 | 0x02 | 0x00 | 0 / 0 / 0 |
| 310 | 0 | 0x41 | 0x00 | 0 / 0 / 0 |
| 450 | 0 | 0x41 | 0x00 | 0 / 0 / 0 |
| 588 | 0 | 0x40 | 0x00 | 0 / 0 / 0 |
| 650 | 0 | 0x40 | 0x00 | 0 / 0 / 0 |

Writes, in order:

1. R0x17 bit 3 ← column 2 (mask 0x08).
2. R0x1a mask 0xC3 ← column 3 (0x02 = filter path, low poly-band; 0x41 = bypass, mid; 0x40 = bypass, high).
3. R0x1b ← column 4 (full byte).
4. R0x10 mask 0x0B ← xtal-cap value. With the "high cap 0 pF" selection used by this driver the value is the 0 pF column with no drive bit, i.e. **always 0x00**. (Other selections — 30/20 pF: 20 pF column | 0x08; 10 pF: 10 pF column | 0x08; low 0 pF: 0 pF column | 0x08 — are unused.)
5. R0x08 mask 0x3F ← 0.
6. R0x09 mask 0x3F ← 0.

#### 8.5 PLL programming

Input: LO frequency `f` (Hz); reference `xr` = ppm-corrected tuner crystal (5.2, 7.3).

Constants: VCO range **1 770 000 kHz ≤ f_vco < 3 540 000 kHz**. `P` ("VCO power reference") = **2 for R820T/R820T2**, **1 for R828D and for the Blog V4L** (R820T with product string `Blog V4L`).

Steps:

1. `f_khz = (f + 500) / 1000` (integer division, i.e. rounded to nearest kHz).
2. R0x1a mask 0x0C ← 0x00 (PLL autotune 128 kHz).
3. Choose the output divider: try `M = 2, 4, 8, 16, 32, 64` in that order; take the first with `1 770 000 ≤ f_khz × M < 3 540 000`. Let `D = log2(M) − 1` (M=2→0, 4→1, 8→2, 16→3, 32→4, 64→5). Valid LO range is therefore ~27.66 MHz to 1.77 GHz. (If no M fits — LO below 27.656 MHz — the reference silently proceeds with M = 128, D = 0; treat this as an error.)
4. Read status registers 0..4 (5 bytes, bit-reversed). `t = (reg4 >> 4) & 0x3`. If `t > P` then `D = D − 1`; if `t < P` then `D = D + 1`. (Hardware VCO fine-tune correction; with t == P the divider stays as chosen. Note D changes but M used below does not.)
5. Fractional-N computation (exact rounding):
   - `f_vco = f × M` (Hz, 64-bit).
   - `W = floor((xr + 65536 × f_vco) / (2 × xr))` — this is `round(65536 × f_vco / (2·xr))`.
   - `N = W / 65536` (integer part), `F = W mod 65536` (fraction, 16 bits).
   - If `N > 128/P − 1` (i.e. N > 63 for R820T, N > 127 for R828D) → error "no valid PLL values".
6. Split N: `NI = (N − 13) / 4` (integer division), `SI = N − 4·NI − 13` (0..3). Register 0x14 = `NI + (SI << 6)`.
7. Build registers 0x10..0x16 from the shadow, modified:
   - 0x10: bit 4 ← 0; bits 7:5 ← D.
   - 0x12: bits 7:5 ← 0b100 (0x80, "VCO current 100"); bit 3 ← 1 if F == 0 else 0.
   - 0x14 ← as in step 6.
   - 0x15 ← F & 0xFF; 0x16 ← F >> 8.
   - 0x11, 0x13: unchanged from shadow.
   Write all 7 bytes as one I2C burst starting at 0x10 (7 data bytes = exactly one transfer).
8. **Lock check** (up to 2 tries): read status registers 0..2 (3 bytes, bit-reversed). Locked if `reg2 & 0x40`. If not locked on the first try, set R0x12 bits 7:5 ← 0b011 (mask 0xE0, value 0x60; more VCO current) and read again. The reference does not wait between writing and checking (a 10 ms sleep is present but disabled); an implementation may wait ~1–10 ms before each check.
9. If still not locked: report "PLL not locked" (the reference returns success but records no-lock; the caller then skips the rest of the tune — see 8.9). Recommended: surface lock state to the caller.
10. If locked: R0x1a mask 0x08 ← 0x08 (PLL autotune 8 kHz).

**Blog fork variant of the PLL** (affects V4 users of that fork; optional):

- R0x10 bit 4 and bits 7:5 are written as separate masked single-register writes rather than one burst.
- Before computing, R0x12 is written as a whole byte `0x06 | dither` where `dither` = 0x10 if dithering is disabled else 0x00 (VCO current code 000 = maximum). On a failed first lock, the same full-byte value is rewritten instead of the 0x60 masked write.
- R0x12 mask 0x18 ← (0x08 if fraction is zero else 0) | dither.
- The fraction is found by a successive-approximation in kHz units (truncating the residual VCO frequency to kHz, then adding 32768, 16384, … while subtracting matching fractions of 2·xr) — this gives F within a few LSB of the exact formula above. Use the exact formula.
- Registers written as 0x14, then 0x16 (high), then 0x15 (low), single writes.

#### 8.6 Standard setup and IF filter calibration (part of init)

1. Shadow ← initial table (8.2) — **no I2C write here**; the chip already holds it from 8.3 step 1.
2. R0x0c mask 0x0F ← 0x00.
3. R0x13 mask 0x3F ← 49 (0x31).
4. R0x1d mask 0x38 ← 0x00.
5. Current IF ← 3 570 000 Hz.
6. Calibration, up to 2 attempts:
   1. R0x0b mask 0x60 ← 0x6B (i.e. bits 6:5 ← 11).
   2. R0x0f mask 0x04 ← 0x04 (calibration clock on).
   3. R0x10 mask 0x03 ← 0x00 (xtal cap 0 pF for PLL).
   4. Program the PLL (8.5) to **56 000 000 Hz**. If that fails, abort init with the error. If it does not lock, the reference silently stops here (rest of 8.6 skipped) — recommended: treat as an error.
   5. R0x0b mask 0x10 ← 0x10 (start calibration).
   6. (wait ~1–2 ms; the reference has this delay disabled)
   7. R0x0b mask 0x10 ← 0x00 (stop).
   8. R0x0f mask 0x04 ← 0x00 (calibration clock off).
   9. Read status registers 0..4; `code = reg4 & 0x0F`. If `code` is neither 0 nor 0x0F, calibration succeeded → leave the loop.
7. If `code == 0x0F` set `code = 0` ("narrowest").
8. R0x0a mask 0x1F ← 0x10 | code.
9. R0x0b mask 0xEF ← 0x6B.
10. R0x07 mask 0x80 ← 0x00.
11. R0x06 mask 0x30 ← 0x10 (Blog fork: 0x30).
12. R0x1e mask 0x60 ← 0x60.
13. R0x05 mask 0x80 ← loop-through value: **Blog fork writes bit 7 = 1 (loop-through off)**; osmocom writes a value that clears bit 7. Recommended: bit 7 = 1 (see Open questions).
14. R0x1f mask 0x80 ← 0x00.
15. R0x0f mask 0x80 ← 0x00.
16. R0x19 mask 0x60 ← 0x60.

PLL test vector for the calibration tune (56 MHz, xr 28.8 MHz, P = 2, t = 2): M = 32, D = 4, f_vco = 1 792 000 000, N = 31, F = 7282 (0x1C72), NI = 4, SI = 2 → register burst 0x10..0x16 = `8C 83 80 31 84 72 1C`.

#### 8.7 System / AGC setup (part of init)

1. R0x1d mask 0xC7 ← 0xE5.
2. R0x1c mask 0xF8 ← 0x24.
3. R0x0d ← 0x53.
4. R0x0e ← 0x75.
5. Record "current input" = 0 (used by input switching, 8.10).
6. R0x05 mask 0x60 ← 0x00 (air-in on, cable-1 off).
7. R0x06 mask 0x08 ← 0x00 (cable-2 off).
8. R0x11 mask 0x38 ← 0x38.
9. R0x17 mask 0x30 ← 0x30 (Blog fork: 0x20 — its comment says "PLL drop-out 2.0 V for better L-band").
10. R0x0a mask 0x60 ← 0x40.
11. R0x1d mask 0x38 ← 0x00.
12. R0x1c mask 0x04 ← 0x00.
13. R0x06 mask 0x40 ← 0x00 (pre-detect off).
14. R0x1a mask 0x30 ← 0x30 (AGC clock 250 Hz).
15. R0x1d mask 0x38 ← 0x18 (LNA top = 3).
16. R0x1c mask 0x04 ← 0x04 (i.e. bit 2 of 0x24).
17. R0x1e mask 0x1F ← 14 (0x0E).
18. R0x1a mask 0x30 ← 0x20 (AGC clock 60 Hz).

Shadow after init (osmocom values, filter cal code assumed 0, PLL at 56 MHz, lock achieved) — test vector:

```
05:03 06:12 07:75 08:C0 09:40 0A:D0 0B:6B 0C:F0 0D:53 0E:75 0F:68
10:8C 11:BB 12:80 13:31 14:84 15:72 16:1C 17:30 18:48 19:EC 1A:68
1B:00 1C:24 1D:DD 1E:6E 1F:40
```

(With the recommended loop-through-off, 0x05 = 0x83. With Blog values 0x06 = 0x30 and 0x17 = 0x20. 0x0A low nibble = actual calibration code.)

#### 8.8 Bandwidth / IF filter selection

Input: bandwidth `B` (Hz; the user's value or the current sample rate). Output: new current IF frequency `f_if`.

Low-pass filter table (code → bandwidth contribution):

| Index | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 |
|---|---|---|---|---|---|---|---|---|---|---|
| LPF BW (Hz) | 1 700 000 | 1 600 000 | 1 550 000 | 1 450 000 | 1 200 000 | 900 000 | 700 000 | 550 000 | 450 000 | 350 000 |
| Code (bits 3:0) | 15 | 14 | 13 | 12 | 11 | 10 | 9 | 8 | 7 | 6 |

Two high-pass sections: HP1 = 350 000 Hz, HP2 = 380 000 Hz.

Decision:

| Condition | R0x0a bit 4 | R0x0b | f_if |
|---|---|---|---|
| B > 7 000 000 | 1 | 0x0B | 4 570 000 |
| 6 000 000 < B ≤ 7 000 000 | 1 | 0x2A | 4 570 000 |
| 2 430 000 < B ≤ 6 000 000 | 1 | 0x6B | 3 570 000 |
| B ≤ 2 430 000 | 0 | computed below | computed below |

Narrow case (B ≤ 2.43 MHz):

1. Start: reg = 0x80, f_if = 2 300 000, used = 0.
2. If B > 2 050 000 (1.7 M + HP1): B −= 380 000, f_if += 380 000, used += 380 000. Otherwise reg |= 0x20.
3. If B > 1 700 000: B −= 350 000, f_if += 350 000, used += 350 000. Otherwise reg |= 0x40.
4. Find the first index i (0..9) with B > LPF[i]; then take i − 1 (if none, i = 10 → 9). reg |= code of that index (= 15 − index). used += LPF[that index].
5. f_if −= used / 2 (integer).

Writes: R0x0a mask 0x10 ← bit-4 value; R0x0b mask 0xEF ← reg (bit 4, the calibration trigger, is preserved).

After the tuner part, in this order:

1. Set the demod IF registers to f_if (6.1).
2. Retune the current centre frequency (8.9) so the LO moves with the new IF.

Test vectors:

| B (Hz) | R0x0a bit 4 | R0x0b | f_if (Hz) |
|---|---|---|---|
| 250 000 | 0 | 0xE6 | 2 125 000 |
| 1 024 000 | 0 | 0xEB | 1 700 000 |
| 1 400 000 | 0 | 0xEC | 1 575 000 |
| 1 800 000 | 0 | 0xAC | 1 750 000 |
| 2 048 000 | 0 | 0xAF | 1 625 000 |
| 2 400 000 | 0 | 0x8F | 1 815 000 |
| 2 560 000 | 1 | 0x6B | 3 570 000 |
| 3 200 000 | 1 | 0x6B | 3 570 000 |
| 6 500 000 | 1 | 0x2A | 4 570 000 |
| 8 000 000 | 1 | 0x0B | 4 570 000 |

#### 8.9 Centre-frequency tuning procedure (R82xx)

Input: requested RF `f_rf`. Wrap in Repeater ON/OFF. If direct sampling is active, do 10.1 instead.

1. **Blog V4 / V4L HF upconversion:** if the model is Blog V4 or Blog V4L and `f_rf < 28 800 000`, use `f_tune = f_rf + 28 800 000`; else `f_tune = f_rf`. (The V4 has a built-in 28.8 MHz upconverter for HF.)
2. `f_lo = f_tune + f_if` (current IF, 3.57 MHz after init, or as set by 8.8).
3. Front-end settings for f_lo (8.4).
4. PLL for f_lo (8.5). On error → fail. If not locked → stop here (the reference returns success with "no lock"); report it.
5. Model-specific input switching (8.10).
6. On success record `f_rf` as the current frequency; on failure record 0.

#### 8.10 Input / band switching

Band thresholds use the **requested** `f_rf` (not the upconverted or LO frequency).

**RTL-SDR Blog V4 (R828D, product `Blog V4`):**

1. Notch filters (R0x17 bit 3, overrides 8.4 step 1): **0x00 (notch off)** if `f_rf ≤ 2.2 MHz`, or `85 MHz ≤ f_rf ≤ 112 MHz`, or `172 MHz ≤ f_rf ≤ 242 MHz`; otherwise **0x08 (notch on)**.
2. Band: **HF** if `f_rf ≤ 28.8 MHz`; **VHF** if `28.8 MHz < f_rf < 250 MHz`; **UHF** otherwise.
3. If band is HF (on every tune, not only on change): R0x1a mask 0xC3 ← 0x40 (bypass tracking filter); R0x1b ← 0x00.
4. Only if band differs from the remembered input:
   - Remember band.
   - R0x06 mask 0x08 ← 0x08 if HF else 0x00 (cable-2 = HF input).
   - Make GPIO 5 an output and set it to **0 for HF, 1 otherwise** (upconverter path switch on newer batches).
   - R0x05 mask 0x40 ← 0x40 if VHF else 0x00 (cable-1 = VHF input).
   - R0x05 mask 0x20 ← 0x00 if UHF else 0x20 (air-in = UHF input).

Note the edge at exactly 28.8 MHz: band = HF but no upconversion (step 1 uses `<`). Keep or fix consistently; see Open questions.

**RTL-SDR Blog V4L (R820T, product `Blog V4L`):**

1. Band: **HF** if `f_rf ≤ 28.8 MHz`, else **UHF**. (No notch control.)
2. If HF (every tune): R0x1a mask 0xC3 ← 0x40; R0x1b ← 0x00.
3. Only on band change: remember band; make GPIO 5 an output and set it to **0 for HF, 1 otherwise**; R0x05 mask 0x40 ← 0x40 if HF else 0x00 (cable-1 = HF here); R0x05 mask 0x20 ← 0x00 if UHF else 0x20.
4. P = 1 in the PLL (8.5).

**Other R828D dongles (not Blog V4):** input value = 0x00 (air-in) if `f_rf > 345 MHz`, else 0x60 (cable-1). If different from the remembered input, remember it and write R0x05 mask 0x60 ← value.

**Plain R820T/R820T2:** nothing.

The remembered input starts at 0 after init (8.7), which differs from every band code, so the first tune always applies the switch. Re-init (e.g. leaving direct sampling) resets it.

#### 8.11 Standby (on close, and when entering direct sampling)

Only if the tuner was initialised. Single-register writes:

| Reg | 06 | 05 | 07 | 08 | 09 | 0a | 0c | 0f | 11 | 17 | 19 |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Value | B1 | A0 | 3A | 40 | C0 | 36 | 35 | 68 | 03 | F4 | 0C |

(Write in that order.) After standby, a full init (8.3) is needed before tuning again.

#### 8.12 Worked tuning examples (test vectors)

Assumptions: R820T, tuner crystal 28.8 MHz, ppm 0, P = 2, the VCO fine-tune readback t = 2 (so D is not adjusted), shadow as in 8.7 (osmocom values, cal code 0). "Burst" is the 7-byte I2C write to registers 0x10..0x16 in 8.5 step 7. R0x1a "final" is the value after the 8 kHz autotune bit is set.

**Example A — 100 MHz, IF 3.57 MHz (right after open, before any sample-rate call):**

| Quantity | Value |
|---|---|
| f_lo | 103 570 000 Hz → 8.4 row "100 MHz" |
| Front-end | R0x17 = 0x30 (bit 3 = 0), R0x1a after mux = 0x2A, R0x1b = 0x34, R0x10 bits 3,1:0 = 0 |
| M, D | 32, 4 |
| f_vco | 3 314 240 000 Hz |
| W = N·65536 + F | N = 57, F = 35 317 (0x89F5) |
| NI, SI | 11, 0 → R0x14 = 0x0B |
| Burst 0x10..0x16 | `84 BB 80 31 0B F5 89` |
| R0x1a final | 0x2A |

**Example B — 433.92 MHz, IF 3.57 MHz:**

| Quantity | Value |
|---|---|
| f_lo | 437 490 000 Hz → row "310 MHz" |
| Front-end | R0x17 = 0x30, R0x1a after mux = 0x69, R0x1b = 0x00 |
| M, D | 8, 2 |
| f_vco | 3 499 920 000 Hz |
| N, F | 60, 49 971 (0xC333) |
| NI, SI | 11, 3 → R0x14 = 0xCB |
| Burst | `44 BB 80 31 CB 33 C3` |
| R0x1a final | 0x69 |

**Example C — 100 MHz after setting 2.048 Msps (IF becomes 1.625 MHz, 8.8):**

| Quantity | Value |
|---|---|
| Demod IF regs | p1 0x19..0x1b = `3C 63 8F` |
| R0x0a bit 4 / R0x0b | 0 / 0xAF |
| f_lo | 101 625 000 Hz |
| M, D | 32, 4 |
| N, F | 56, 30 037 (0x7555) |
| NI, SI | 10, 3 → R0x14 = 0xCA |
| Burst | `84 BB 80 31 CA 55 75` |

**Example D — 433.92 MHz at 2.048 Msps (IF 1.625 MHz):** f_lo 435 545 000; M 8, D 2; N 60, F 32 267 (0x7E0B); burst `44 BB 80 31 CB 0B 7E`.

**Example E — 1090 MHz at 2.048 Msps:** f_lo 1 091 625 000; row "650 MHz" (R0x1a mux = 0x40 bits → final 0x68); M 2, D 0; N 37, F 59 221 (0xE755); NI 6, SI 0; burst `04 BB 80 31 06 55 E7`.

If the fine-tune readback t ≠ P, only bits 7:5 of byte 0x10 change (D ± 1).

---

### 9. Gain

#### 9.1 Advertised gain list (tenths of dB)

For R820T/R820T2/R828D the driver reports 29 gains:

```
0, 9, 14, 27, 37, 77, 87, 125, 144, 157, 166, 197, 207, 229, 254, 280,
297, 328, 338, 364, 372, 386, 402, 421, 434, 439, 445, 480, 496
```

This list is a **hard-coded table** in the reference, reported verbatim (29 values). It equals the cumulative sums of the step tables below (alternating LNA step, mixer step, LNA step, … starting from 0) **except that the sum 483 (lna 14, mix 14) is omitted**: the walk goes …, 445 (lna 13, mix 13), 480 (lna 14, mix 13), [483 (lna 14, mix 14) — not listed], 496 (lna 15, mix 14). Report exactly the 29 values above.

#### 9.2 Step tables (tenths of dB, measured at 928 MHz)

| Index | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| LNA step | 0 | 9 | 13 | 40 | 38 | 13 | 31 | 22 | 26 | 31 | 26 | 14 | 19 | 5 | 35 | 13 |
| Mixer step | 0 | 5 | 10 | 10 | 19 | 9 | 10 | 25 | 17 | 10 | 8 | 16 | 13 | 6 | 3 | −8 |
| VGA step (informational) | 0 | 26 | 26 | 30 | 42 | 35 | 24 | 13 | 14 | 32 | 36 | 34 | 35 | 37 | 35 | 36 |

Step k is the gain added when going from index k−1 to k. The VGA table (base −4.7 dB) is not used for control; the VGA is set to a fixed code.

#### 9.3 Manual gain (requested gain G, tenths of dB)

1. R0x05 mask 0x10 ← 0x10 (LNA manual).
2. R0x07 mask 0x10 ← 0x00 (mixer manual).
3. (The reference reads status registers 0..3 here and ignores the result; optional.)
4. R0x0c mask 0x9F ← 0x08 (fixed VGA, ~16.3 dB).
5. Choose indices: start lna = 0, mix = 0, total = 0. Repeat at most 15 times: if total ≥ G stop; lna += 1, total += LNA step[lna]; if total ≥ G stop; mix += 1, total += mixer step[mix].
   The loop runs for iteration counter i = 0 … 14 (exactly 15 iterations at most). Each iteration has two stop checks, both `total ≥ G`, one before the LNA increment and one before the mixer increment. Indices therefore never exceed 15. There is no other cap.
   Result: the first cumulative sum (including 483) that is ≥ G. For G > 496 the loop runs out: lna 15, mix 15, total 488 (the last mixer step is −8).
6. R0x05 mask 0x0F ← lna.
7. R0x07 mask 0x0F ← mix.

Examples: G = 0 → lna 0, mix 0. G = 200 → total reaches 207 at lna 6, mix 6. G = 480 → lna 14, mix 13. G = 481…483 → lna 14, mix 14 (483, not in the advertised list). G = 496 → lna 15, mix 14. G = 497 or more → lna 15, mix 15. G = 300 → 328: lna 9, mix 8.

Setting the gain mode to manual (without a value) is the same procedure with G = 0 (lna 0, mix 0, minimum gain). Applications then set the desired gain.

#### 9.4 Automatic tuner gain

1. R0x05 mask 0x10 ← 0x00 (LNA auto).
2. R0x07 mask 0x10 ← 0x10 (mixer auto).
3. R0x0c mask 0x9F ← 0x0B (fixed VGA, ~26.5 dB).

#### 9.5 RTL2832 digital AGC and test mode (demod p0 0x19)

| Mode | Demod p0 0x19 |
|---|---|
| Normal SDR, digital AGC off (default) | 0x05 |
| Digital AGC on | 0x25 |
| Test mode (counter pattern, 1.3) | 0x03 |

Turning test mode off writes 0x05 (which also turns digital AGC off). Digital AGC and tuner gain mode are independent.

---

### 10. Extras

#### 10.1 Direct sampling (HF via the ADC, bypassing the tuner)

Modes: 0 = off (normal quadrature via tuner), 1 = I-branch ADC input, 2 = Q-branch ADC input (on the RTL-SDR Blog V3 the HF input is wired to the Q branch).

Enable (mode 1 or 2):

1. Repeater ON, tuner standby (8.11), Repeater OFF.
2. Demod p1 0xb1 ← 0x1A (Zero-IF off).
3. Demod p1 0x15 ← 0x00 (spectrum inversion off).
4. Demod p0 0x08 ← 0x4D (only one ADC).
5. Demod p0 0x06 ← 0x80 for mode 1, **0x90 for mode 2** (swap I/Q ADC, selecting the other input).
6. Remember mode; retune the current frequency.

Tuning in direct-sampling mode: the "centre frequency" is put straight into the demod DDC — write the IF registers (6.1) with `f_if = f_rf`. No tuner access. Useful range 0 – 14.4 MHz (Nyquist of 28.8 MHz); higher values alias.

Disable (mode 0):

1. Repeater ON, tuner init (8.3), Repeater OFF.
2. For R82xx: IF registers ← 3 570 000 (6.1) (the reference uses the fixed 3.57 MHz here, matching the IF that init resets to); Demod p1 0x15 ← 0x01.
   (Other tuners incl. FC2580 and FC0013: IF ← 0, p0 0x08 ← 0xCD, p1 0xb1 ← 0x1B. FC2580 and FC0013 have no standby, see 12.8 and 13.9, so step 1 of "Enable" is a no-op for them, and step 1 here re-runs 12.4 / 13.4.)
3. Demod p0 0x06 ← 0x80.
4. Retune the current frequency.

The implementation refuses mode 0 with an error when no tuner was detected (5 step 4): there is no tuner to init, so the stick stays in direct sampling. It also re-applies the IF filter for the current rate after leaving direct sampling (R82xx), and the app re-applies gain mode and gain afterwards.

Note for R82xx the reference does **not** rewrite p1 0xb1 or p0 0x08 when leaving direct sampling — they are already 0x1A / 0x4D for R82xx, so nothing is lost. After leaving direct sampling, the tuner IF filter is back at the init setting (IF 3.57 MHz) until the next sample-rate or bandwidth change; an implementation should re-apply 8.8 for the current rate.

**Blog fork automatic direct sampling (optional):** when the user's direct-sampling mode is 0, the tuner is an R820T and the model is **not** Blog V4L, tuning below 24 MHz automatically switches to mode 2, and tuning ≥ 24 MHz switches back to mode 0 (only when the state changes).

#### 10.2 Offset tuning

Not supported for R820T/R828D (the reference returns an error). The reference does allow it for FC2580 and FC0013, see 12.9 and 13.10. The Blog fork instead maps "offset tuning on/off" to "bias tee on/off" for these tuners so that applications without a bias-tee control can toggle it. For other tuners it shifts the IF to `rate/2 × 1.7`; not needed here.

#### 10.3 Bias tee

- Standard bias tee is on **GPIO 0**: make GPIO 0 an output (2.4), then set GPIO 0 = 1 (on) or 0 (off).
- Generic variant: any GPIO n may be used the same way.
- RTL-SDR Blog V4/V4L use GPIO 5 internally for the HF upconverter switch (8.10). Do not expose GPIO 5 as a bias tee on those models.
- **EEPROM-forced bias tee (Blog fork):** at open, if EEPROM byte 7 bit 1 (0x02, "IR endpoint enabled") is **0**, the bias tee is forced on and every request to turn GPIO 0 off is ignored (GPIO 0 is kept at 1). Default EEPROMs have the bit set (normal behaviour). Optional feature; if implemented, document it to users.

#### 10.4 EEPROM

- 256-byte I2C EEPROM at address **0xA0** on the IIC block; the repeater is not needed.
- **Read** `len` bytes from `offset` (offset + len ≤ 256): I2C write of the single byte `[offset]`, then `len` single-byte I2C reads (the address auto-increments).
- **Write** (optional; dangerous): for each byte: set pointer `[addr]`, read 1 byte; if it differs, I2C write `[addr, value]`, then wait **5 ms** (needed by some EEPROMs, e.g. 24LC02).

Layout:

| Offset | Content |
|---|---|
| 0–1 | Header `0x28 0x32` |
| 2–3 | USB VID, little-endian |
| 4–5 | USB PID, little-endian |
| 6 | 0xA5 = serial-number string present; otherwise 0x00 |
| 7 | Flags: base 0x14; bit 0 = remote wakeup; bit 1 = IR endpoint enabled |
| 8 | 0x02 |
| 9… | Three USB string descriptors back to back: manufacturer, product, serial |
| 78 | Length of IR configuration (0x00) |

Each string descriptor: byte 0 = total length L in bytes including the 2-byte header; byte 1 = 0x03; then (L − 2)/2 UTF-16LE characters (only ASCII is used: low byte = character, high byte = 0). The next descriptor starts right after. All three strings must end before offset 78.

The RTL2832U firmware serves these strings as the USB manufacturer/product/serial descriptors; model detection (5.1) uses the USB descriptors, not the EEPROM directly.

#### 10.5 Reset buffer

Before streaming, flush the endpoint FIFO:

1. USB 0x2148 ← `10 02`
2. USB 0x2148 ← `00 00`

---

### 11. Streaming, stop, close

#### 11.1 Typical open-to-stream sequence

1. Open/claim (1.2), baseband init (4), tuner detect (5), per-tuner setup and tuner init (6, 8.3).
2. Set sample rate (7) — this also sets the IF filter and IF (8.8).
3. Set centre frequency (8.9).
4. Gain mode / gain (9), optional ppm (7.3), bias tee (10.3), digital AGC (9.5).
5. Reset buffer (10.5).
6. Submit bulk IN transfers on 0x81 (1.2) and resubmit each as it completes; deliver data in order.

Changing frequency, gain, ppm or rate during streaming is allowed (all are control transfers). A rate change soft-resets the demod.

#### 11.2 Stop

Cancel all outstanding bulk transfers and wait until every one has completed or reported cancelled before freeing buffers. If transfers keep failing (reference: as many consecutive errors as there are buffers, or a "no device" error), treat the device as lost and stop.

The implementation clears the endpoint after a single failed transfer and keeps streaming; it treats the device as lost when it is unplugged or 3 transfers in a row fail (`adapters/usb/src/lib.rs`).

#### 11.3 Close

1. Make sure streaming is stopped (wait for all transfers).
2. If the device is not lost: Repeater ON, tuner standby (8.11; FC2580: nothing, 12.8; FC0013: nothing, 13.9), Repeater OFF; SYS 0x3000 ← `20` (power off demod and ADCs).
3. Release interface 0; re-attach the kernel driver if it was detached; close the handle.

GPIO state (e.g. bias tee) is not reset on close by the reference; the bias tee stays in its last state while the dongle is powered. Consider turning it off on close if the user enabled it (behavioural choice).

The implementation turns the bias tee off on close (GPIO 0 = 0), so a powered antenna or LNA does not stay on after the app lets go of the stick.

---

### 12. FCI FC2580 tuner

Found on some older DVB-T sticks, e.g. 0x1d19:0x1101 (Logilink VG0002A) and 0x1d19:0x1102 (MSI DigiVox mini II V3.0). Detected by probe 5 in section 5 (I2C 0xAC, register 0x01, `(value & 0x7F) == 0x56`). Public tuner-type number (as in `rtl-sdr.h` and the rtl_tcp header): **4**.

The reference driver for this tuner is a thin, vendor-derived one: no gain control, no standby, no PLL lock check, no ppm correction. This section describes exactly what it does; deviations recommended for our driver are marked **Recommended**.

Conventions in this section: "T0x18" means FC2580 register 0x18. "T0x18 ← 0x2E" is one I2C write of that byte. `xk` is the tuner crystal in **kHz** (12.3). `fk` is the LO frequency in **kHz**.

#### 12.1 I2C access

- 8-bit register addresses, 8-bit values. Address 0xAC (8-bit write form), through the repeater (3.1).
- **Write:** one register per transfer, data `[reg, value]` (2 bytes). The reference never uses multi-byte bursts; whether the chip auto-increments is unknown, so do not rely on it.
- **Read:** set the read pointer with a 1-byte write `[reg]`, then read 1 byte (3.2). The byte is used **as received** — no bit reversal (unlike the R82xx, 3.4), no "reads start at 0".
- No shadow copy is needed: every write is a full byte; the only read is the filter calibration status (12.5).
- Error handling in the reference: every write and read in an operation is always attempted; if any failed, the operation as a whole reports failure at the end. Stopping at the first failure is equally acceptable.

#### 12.2 Registers touched

Meanings are not documented by any source read; the few names below come from the reference's own comments. Values are what matters.

| Reg | Written by | Meaning (from reference comments, where any) |
|---|---|---|
| 0x00, 0x09, 0x0B, 0x0C, 0x0E, 0x12, 0x14, 0x16, 0x1F, 0x21, 0x22, 0x3F, 0x58 | init only | undocumented ("confidential") |
| 0x02 | init, tune | bits 7:6 band (00 UHF, 01 L, 10 VHF); bit 3 VCO band (1 = high VCO); bit 5 external clock (always 0); bits 2:1 = 11 |
| 0x18 | tune | bits 5:4 reference divider R code; bits 3:0 = PLL fraction K bits 19:16 |
| 0x1A, 0x1B | tune | PLL fraction K bits 15:8, 7:0 |
| 0x1C | tune | PLL integer N (8 bits) |
| 0x25, 0x27–0x2D, 0x30, 0x44, 0x50, 0x53, 0x5F, 0x61–0x63, 0x67–0x6F | tune (band table) | front-end / band settings; 0x2D in UHF = LNA output load cap |
| 0x2E | filter | filter calibration control (0x09 = start/run, 0x01 = idle) |
| 0x2F | filter (read) | calibration monitor; bits 7:6 both 1 = calibration done |
| 0x36, 0x37, 0x39 | filter | channel filter mode, filter calibration count, filter option |
| 0x45, 0x4C | init | IF AGC mode, HOLD_AGC polarity |
| 0x4B | tune, only if `xk ≥ 28 000` | AGC clock pre-divider |

#### 12.3 Crystal

- The reference uses a **fixed tuner crystal of 16 384 000 Hz** for this tuner (its comment: "at least on the Logilink VG0002A"). It does **not** use the RTL crystal, the user's tuner-crystal override (5.2), or the ppm correction (7.3) for the FC2580.
- All tuner arithmetic is in kHz: `xk = (16 384 000 + 500) / 1000 = 16 384` (integer division).
- On a ppm change the reference still retunes, but the FC2580 registers come out identical; only the sample clock (7.3 a) changes.
- **Recommended:** keep 16.384 MHz as the default, but allow the tuner crystal to be overridden (and ppm applied to it as in 7.3 b, i.e. `xk = round(trunc(16 384 000 × (1 + ppm/1e6)) / 1000)`), since the formulas below are written for any `xk`. See Open questions 13–14.

#### 12.4 Init (after detection, repeater ON)

Single-register writes, in this order:

| # | Reg | Value |
|---|---|---|
| 1 | 0x00 | 0x00 |
| 2 | 0x12 | 0x86 |
| 3 | 0x14 | 0x5C |
| 4 | 0x16 | 0x3C |
| 5 | 0x1F | 0xD2 |
| 6 | 0x09 | 0xD7 |
| 7 | 0x0B | 0xD5 |
| 8 | 0x0C | 0x32 |
| 9 | 0x0E | 0x43 |
| 10 | 0x21 | 0x0A |
| 11 | 0x22 | 0x82 |
| 12 | 0x45 | 0x20 (IF AGC "voltage control mode") |
| 13 | 0x4C | 0x02 (HOLD_AGC polarity for that mode) |
| 14 | 0x3F | 0x88 |
| 15 | 0x02 | 0x0E |
| 16 | 0x58 | 0x14 |
| 17 | channel filter, mode 8 (7.8 MHz), 12.5 | |

The vendor code has an alternative "internal AGC" mode that replaces rows 12–13 with T0x45 ← 0x10, T0x4C ← 0x00. The reference never selects it.

The implementation writes the internal-AGC values (T0x45 ← 0x10, T0x4C ← 0x00) in rows 12–13, because the voltage mode left a real 0x1d19:0x1102 stick about 39 dB quieter than the ADC floor (`fc2580::INIT`, commit b9555c4).

The reference ignores a failed init at open (the device still opens). **Recommended:** fail the open, or report the tuner as unusable.

#### 12.5 Channel filter and its calibration

Four filter modes. `C` is a per-mode constant; T0x37 = `trunc(C × xk / 1 000 000)` (integer arithmetic, fits 32 bits), taken as a byte.

| Mode | Nominal bandwidth | T0x36 | C (for T0x37) | T0x37 at xk = 16 384 | T0x37 at xk = 28 800 | T0x39 |
|---|---|---|---|---|---|---|
| 1 | 1.53 MHz (T-DMB) | 0x1C | 4151 | 68 = 0x44 | 119 = 0x77 | 0x00 |
| 6 | 6 MHz | 0x18 | 4400 | 72 = 0x48 | 126 = 0x7E | 0x00 |
| 7 | 6.8 MHz ("7 MHz") | 0x18 | 3910 | 64 = 0x40 | 112 = 0x70 | 0x80 |
| 8 | 7.8 MHz ("8 MHz") | 0x18 | 3300 | 54 = 0x36 | 95 = 0x5F | 0x80 |

(Worked: 4151 × 16 384 = 68 009 984 → 68; 3910 × 16 384 = 64 061 440 → 64; 3300 × 16 384 = 54 067 200 → 54; 4400 × 16 384 = 72 089 600 → 72.)

Procedure for mode m:

1. T0x36 ← column, T0x37 ← computed, T0x39 ← column, T0x2E ← 0x09 (start calibration).
2. Up to **5** times: (wait 5 ms — the vendor value; the reference has the wait disabled and relies on USB latency) read T0x2F. If `(value & 0xC0) == 0xC0` the calibration is done: stop polling. Otherwise re-trigger with T0x2E ← 0x01 then T0x2E ← 0x09, and poll again.
3. T0x2E ← 0x01 (always, whether or not calibration finished).

A calibration that never reports done is **not** an error in the reference. **Recommended:** keep going but log a warning; wait ~5 ms before each poll.

Mode 6 is never used by the reference (listed for completeness).

#### 12.6 Tuning (PLL and band settings)

Input: the requested RF in Hz, `f`. The FC2580 is a zero-IF tuner: **LO = RF** (minus the offset-tuning shift, 12.9, if that is on). Wrap in Repeater ON/OFF (3.1). If direct sampling is active, do 10.1 instead.

**Step 1 — kHz and band.** `fk = (f + 500) / 1000` (integer division: rounded to the nearest kHz; tuning resolution is therefore 1 kHz).

| Band | Condition | VCO multiplier `M` (f_vco = M × fk) | T0x02 bits 7:6 |
|---|---|---|---|
| VHF | `fk ≤ 400 000` | 12 | 10 (0x80) |
| UHF | `400 000 < fk ≤ 1 000 000` | 4 | 00 |
| L | `fk > 1 000 000` | 2 | 01 (0x40) |

`fv = M × fk` (VCO frequency, kHz).

**Step 2 — reference divider.** Using integer kHz:

| Condition | R | R code in T0x18 bits 5:4 |
|---|---|---|
| `fv ≥ 152 × xk` (= 2 490 368 at xk 16 384) | 1 | 0x00 |
| `76 × xk ≤ fv < 152 × xk` (≥ 1 245 184) | 2 | 0x10 |
| `fv < 76 × xk` | 4 | 0x20 |

Comparison frequency `fc = xk / R` (integer division; exact for 16 384: 16 384 / 8 192 / 4 096).

**Step 3 — integer and fraction.**

- `N = floor(fv / (2·fc))` (equivalently `floor(floor(fv/2) / fc)`). N goes into T0x1C as one byte.
- `fd = fv − 2·fc·N` (kHz, `0 ≤ fd < 2·fc`).
- Fraction with 20 bits, rounded half-up, computed exactly as follows (the truncations matter only when `fc` is not a multiple of 16):
  - `d = floor(2·fc / 16)`, `h = floor(fc / 16)`.
  - `K = floor(fd × 65 536 / d)`; `rem = fd × 65 536 − K × d`; if `rem ≥ h` then `K = K + 1`.
  - (Use at least 32-bit unsigned; `fd × 65 536 < 2^32` for any crystal up to ~32 MHz. 64-bit is fine.)
- For xk = 16 384, `d` = 2 048 / 1 024 / 512 for R = 1 / 2 / 4, so `K = fd × 32` (R = 1), `fd × 64` (R = 2), `fd × 128` (R = 4) exactly and the rounding never triggers.
- Resulting LO: `fk_actual = (N + K / 2^20) × 2·fc / M`.

**Step 4 — VCO band bit.** T0x02 base = 0x0E. If `fv ≥ 2 600 000` (kHz, i.e. 2.6 GHz) bit 3 stays 1, else bit 3 ← 0 (base 0x06). Then bits 7:6 ← band code from Step 1. So T0x02 ∈ {0x06, 0x0E} for UHF, {0x86, 0x8E} for VHF, {0x46, 0x4E} for L.

**Step 5 — band table writes** (the reference writes these on **every** tune, not only when the band changes). Single writes, in the order listed (left to right, top to bottom):

VHF:

| Reg | 27 | 28 | 29 | 30 | 50 | 53 | 5F | 61 | 62 | 63 | 67 | 68 | 69 | 6A | 6B | 6C | 6D | 6E | 6F |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Value | 77 | 33 | 40 | 09 | 8C | 50 | 0F | 07 | 00 | 15 | 03 | 05 | 10 | 12 | 08 | 0A | 78 | 32 | 54 |

then channel filter **mode 7** (12.5).

UHF (three sub-ranges by `fk`: low `< 538 000`, mid `538 000 ≤ fk < 794 000`, high `≥ 794 000`):

| Reg | 25 | 27 | 28 | 29 | 30 | 50 | 53 | 5F | 61 | 62 | 67 | 68 | 69 | 6A | 63 | 6B | 6C | 6D | 6E | 6F |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| low | F0 | 77 | 53 | 60 | 09 | 8C | 50 | 13 | 07 | 06 | 06 | 08 | 10 | 12 | 15 | 0B | 0C | 78 | 32 | 14 |
| mid | F0 | 77 | 53 | 60 | 09 | 8C | 50 | 15 | 03 | 03 | 03 | 05 | 0C | 0E | 15 | 0B | 0C | 78 | 32 | 14 |
| high | F0 | 77 | 53 | 60 | 09 | 8C | 50 | 15 | 07 | 06 | 07 | 09 | 10 | 12 | 15 | 0B | 0C | 78 | 32 | 14 |

(Note the column order: 0x63 is written after 0x6A.) Then channel filter **mode 8** (12.5).

L band:

| Reg | 2B | 2C | 2D | 30 | 44 | 50 | 53 | 5F | 61 | 62 | 63 | 67 | 68 | 69 | 6A | 6B | 6C | 6D | 6E | 6F |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Value | 70 | 37 | E7 | 09 | 20 | 8C | 50 | 0F | 0F | 00 | 13 | 00 | 02 | 0C | 0E | 08 | 0A | A0 | 50 | 14 |

then channel filter **mode 1** (12.5).

**Step 6 — PLL writes**, in this order:

1. Only if `xk ≥ 28 000`: T0x4B ← 0x22. (Not written with the 16.384 MHz crystal.)
2. T0x02 ← value from Step 4.
3. T0x18 ← R code | (K >> 16) (K bits 19:16 in bits 3:0).
4. T0x1A ← (K >> 8) & 0xFF.
5. T0x1B ← K & 0xFF.
6. T0x1C ← N & 0xFF.
7. UHF only: T0x2D ← 0x9F if `fk ≤ 794 000`, else 0x8F. (Note `fk = 794 000` exactly uses the "high" band table row but 0x9F here.)

There is no lock check and no status read. On success record `f` as the current frequency; if any I2C transfer failed, record 0 and report the error.

No frequency limits are checked by the reference (N is simply truncated to 8 bits). **Recommended:** see 12.10.

#### 12.7 Bandwidth

- The reference's "set bandwidth" for FC2580 **ignores the requested value** and always runs channel filter **mode 1** (1.53 MHz) (12.5). It does not change the demod IF and does not retune.
- It is called from set-sample-rate (7.2 step 3) and set-bandwidth. Because every tune (12.6 Step 5) re-runs the band's own filter mode (VHF 7, UHF 8, L 1), the filter actually in effect is **whatever ran last**: after "set rate then tune" it is the band's mode; after "tune then set rate" it is mode 1 until the next tune.
- **Recommended:** make it deterministic, e.g. pick the filter mode from the wanted bandwidth `B` (B ≤ 1.53 MHz → 1, ≤ 6 MHz → 6, ≤ 6.8 MHz → 7, otherwise 8; with B = 0 meaning the sample rate) and re-apply it at the end of every tune, after Step 5. With sample rates ≤ 3.2 Msps and a zero-IF tuner, a 1.53 MHz filter attenuates the outer part of rates above ~1.5 Msps, so mode 7 or 8 (the reference's normal state after a tune in VHF/UHF) is the safer default. This is a design choice not taken from the reference; see Open question 15.

#### 12.8 Gain, standby, close

- **Gain:** the reference has **no gain control** for the FC2580. Set-gain and set-gain-mode do nothing and report success. The advertised gain list is a single entry: **`[0]`** (count 1). The tuner runs with the IF AGC mode set at init (T0x45 = 0x20, "voltage control"), while the RTL2832's own RF/IF AGC loops are off (section 4 step 16); the effective tuner gain is whatever that combination gives. The RTL digital AGC (9.5) still works.
  **Recommended:** report "no tuner gain control" to the UI (hide or disable the gain slider), accept and ignore gain calls, keep the RTL digital AGC available.
- **Standby / exit:** nothing. The reference writes no FC2580 registers on close or when entering direct sampling. Close still powers down the demod (11.3).
- **After leaving direct sampling** the full init (12.4) is re-run, then the demod is restored as in 10.1 "Disable" (IF 0, p0 0x08 0xCD, p1 0xb1 0x1B, p0 0x06 0x80) and the current frequency is retuned.

#### 12.9 Offset tuning (optional)

The reference allows offset tuning for FC2580 (it refuses it only for R82xx and in direct sampling):

1. `offs = trunc(rate / 2) × 170 / 100` (integer, `rate` = current real sample rate in whole Hz) when on, 0 when off.
2. Demod IF registers (6.1) ← `offs`.
3. Filter: the reference calls its bandwidth hook with `2 × offs` (on) or the user bandwidth / rate (off) — for FC2580 this is always mode 1 (12.7).
4. If the current frequency > offs: retune; the tuner LO is then `f − offs` (12.6 uses `f − offs` instead of `f`).
5. A later sample-rate change recomputes `offs` and repeats this.

Not needed for a first implementation.

#### 12.10 Frequency range (not enforced by the reference)

- Formally, any `fk` whose `N` fits in 8 bits produces register values. In practice the VCO only locks in part of that range and there is no lock indicator.
- General knowledge (osmocom rtl-sdr wiki tuner table, not re-checked): FC2580 usable range about **146–308 MHz and 438–924 MHz**, with a gap. This agrees with the formulas above if the VCO works over roughly 1.75–3.7 GHz: VHF 146–308 MHz × 12 = 1.75–3.70 GHz; UHF 438–924 MHz × 4 = 1.75–3.70 GHz; the gap 308–438 MHz falls between VHF × 12 (too high) and UHF × 4 (too low). L-band (× 2) would then cover roughly 1000–1850 MHz; the reference was written for T-DMB L-band (~1452–1492 MHz). These limits are an inference, not a datasheet value.
- **Recommended:** allow the whole 1 kHz-resolution range the formulas accept (e.g. 1 MHz … 1.85 GHz, refusing anything where N > 255), advertise ~146–924 MHz plus L-band as the nominal range, and do not error on frequencies in the gap (the user may want to try).

#### 12.11 Worked tuning examples (test vectors)

Assumptions: xk = 16 384 (the reference crystal), no offset tuning. Computed by hand from 12.6. "Band rows" refers to 12.6 Step 5. "PLL" lists T0x02, T0x18, T0x1A, T0x1B, T0x1C in write order.

| RF | fk | Band (row) | M | fv (kHz) | R / fc / 2·fc | N | fd | K (dec / hex) | PLL `02 18 1A 1B 1C` | Then | Filter mode |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 88.0 MHz | 88 000 | VHF | 12 | 1 056 000 | 4 / 4 096 / 8 192 | 128 | 7 424 | 950 272 / 0xE8000 | `86 2E 80 00 80` | — | 7 |
| 100.0 MHz | 100 000 | VHF | 12 | 1 200 000 | 4 / 4 096 / 8 192 | 146 | 3 968 | 507 904 / 0x7C000 | `86 27 C0 00 92` | — | 7 |
| 145.0 MHz | 145 000 | VHF | 12 | 1 740 000 | 2 / 8 192 / 16 384 | 106 | 3 296 | 210 944 / 0x33800 | `86 13 38 00 6A` | — | 7 |
| 162.025 MHz | 162 025 | VHF | 12 | 1 944 300 | 2 / 8 192 / 16 384 | 118 | 10 988 | 703 232 / 0xABB00 | `86 1A BB 00 76` | — | 7 |
| 433.92 MHz | 433 920 | UHF (low) | 4 | 1 735 680 | 2 / 8 192 / 16 384 | 105 | 15 360 | 983 040 / 0xF0000 | `06 1F 00 00 69` | T0x2D ← 9F | 8 |
| 600.0 MHz | 600 000 | UHF (mid) | 4 | 2 400 000 | 2 / 8 192 / 16 384 | 146 | 7 936 | 507 904 / 0x7C000 | `06 17 C0 00 92` | T0x2D ← 9F | 8 |
| 868.0 MHz | 868 000 | UHF (high) | 4 | 3 472 000 | 1 / 16 384 / 32 768 | 105 | 31 360 | 1 003 520 / 0xF5000 | `0E 0F 50 00 69` | T0x2D ← 8F | 8 |
| 869.525 MHz | 869 525 | UHF (high) | 4 | 3 478 100 | 1 / 16 384 / 32 768 | 106 | 4 692 | 150 144 / 0x24A80 | `0E 02 4A 80 6A` | T0x2D ← 8F | 8 |
| 1090.0 MHz | 1 090 000 | L | 2 | 2 180 000 | 2 / 8 192 / 16 384 | 133 | 928 | 59 392 / 0x0E800 | `46 10 E8 00 85` | — | 1 |

Intermediate checks:

- 88 MHz: 128 × 8 192 = 1 048 576 ≤ 1 056 000 < 129 × 8 192 = 1 056 768; fd = 7 424; K = 7 424 × 128. Check: (128 + 950 272/1 048 576) × 8 192 / 12 = 128.90625 × 8 192 / 12 = 88 000 kHz.
- 100 MHz: 146 × 8 192 = 1 196 032; fd = 3 968; K = 3 968 × 128.
- 145 MHz: fv = 1 740 000 ≥ 1 245 184 → R = 2; 106 × 16 384 = 1 736 704; fd = 3 296; K = 3 296 × 64.
- 162.025 MHz: 118 × 16 384 = 1 933 312; fd = 10 988; K = 10 988 × 64 = 703 232 = 10 × 65 536 + 0xBB00.
- 433.92 MHz: band UHF since fk > 400 000; 105 × 16 384 = 1 720 320; fd = 15 360; K = 15 360 × 64 = 15 × 65 536. fv < 2 600 000 → T0x02 = 0x06.
- 600 MHz: fv = 2 400 000 < 2 490 368 → R = 2; 146 × 16 384 = 2 392 064; fd = 7 936.
- 868 MHz: fv ≥ 2 490 368 → R = 1; 105 × 32 768 = 3 440 640; fd = 31 360; K = 31 360 × 32; fv ≥ 2 600 000 → T0x02 bit 3 = 1 → 0x0E.
- 869.525 MHz: 106 × 32 768 = 3 473 408; fd = 4 692; K = 4 692 × 32 = 150 144 = 2 × 65 536 + 0x4A80.
- 1090 MHz: 133 × 16 384 = 2 179 072; fd = 928; K = 928 × 64 = 59 392.

Full write sequence for 433.92 MHz (repeater ON first): UHF "low" row of 12.6 Step 5 (0x25 F0, 0x27 77, 0x28 53, 0x29 60, 0x30 09, 0x50 8C, 0x53 50, 0x5F 13, 0x61 07, 0x62 06, 0x67 06, 0x68 08, 0x69 10, 0x6A 12, 0x63 15, 0x6B 0B, 0x6C 0C, 0x6D 78, 0x6E 32, 0x6F 14); filter mode 8 (0x36 18, 0x37 36, 0x39 80, 0x2E 09, poll 0x2F, 0x2E 01); 0x02 06; 0x18 1F; 0x1A 00; 0x1B 00; 0x1C 69; 0x2D 9F; repeater OFF.

Rounding of the input: 100 000 499 Hz → fk 100 000; 100 000 500 Hz → fk 100 001.

**Alternative crystal (only if 12.3's crystal turns out to be 28.8 MHz; xk = 28 800).** Thresholds: 76·xk = 2 188 800, 152·xk = 4 377 600. 100 MHz: fv = 1 200 000 → R = 4, fc = 7 200, 2·fc = 14 400; N = 83 (83 × 14 400 = 1 195 200); fd = 4 800; d = 900, h = 450; 4 800 × 65 536 = 314 572 800; K = floor(314 572 800 / 900) = 349 525, rem = 300 < 450 → K = 349 525 = 0x55555. Writes: VHF row, filter mode 7 with T0x37 = 0x70, **T0x4B ← 0x22**, then PLL `86 25 55 55 53`. Check: (83 + 349 525/2^20) × 14 400 / 12 = 100 000.0 kHz (to 0.4 Hz).

Filter-mode bytes (xk 16 384): mode 1 → `36:1C 37:44 39:00`; mode 6 → `36:18 37:48 39:00`; mode 7 → `36:18 37:40 39:80`; mode 8 → `36:18 37:36 39:80`; each followed by 0x2E ← 09, the poll, 0x2E ← 01.

#### 12.12 Typical open-to-stream sequence (FC2580)

1. Baseband init (4), detection (5) → FC2580.
2. Demod settings for FC2580 (6 table; write p0 0x08 ← 0xCD).
3. Init (12.4), Repeater OFF.
4. Set sample rate (7.2) — FC2580 bandwidth step per 12.7.
5. Set centre frequency (12.6).
6. Gain calls: no-op (12.8). Optional ppm (7.3 a only), digital AGC (9.5), bias tee (10.3; whether these boards have a bias tee on GPIO 0 is unknown).
7. Reset buffer (10.5), stream (11.1).

---

### 13. Fitipower FC0013 tuner

Found on early generic RTL2832U sticks, e.g. 0x0bda:0x2838 with product string "RTL2838UHIDIR" and no serial number (the user's stick). Detected by probe 2 in section 5 (I2C 0xC6, register 0x00 = 0xA3), before the GPIO 4 reset pulse. Public tuner-type number (as in `rtl-sdr.h` and the rtl_tcp header): **3**.

The reference driver is small: a fixed init table, a PLL calculation with a VCO calibration, a band/tracking-filter switch, an LNA gain table and a manual/auto bit. There is no standby, no bandwidth control, no lock check and no explicit delays. This section describes exactly what it does; deviations recommended for our driver are marked **Recommended**.

Conventions in this section: "T0x14" means FC0013 register 0x14. "T0x14 ← 0x50" is one I2C write of that byte. "RMW T0x07: set bit 4" means read the register from the chip (13.1), change the bits, write the whole byte back.

#### 13.1 I2C access

- 8-bit register addresses, 8-bit values. Address **0xC6** (8-bit write form; 7-bit 0x63), through the repeater (3.1). The FC0012 shares this address; the chip-ID register 0x00 tells them apart (0xA3 = FC0013, 0xA1 = FC0012).
- **Write:** one register per transfer, data `[reg, value]` (2 bytes). The reference never uses bursts; do not rely on auto-increment.
- **Read:** set the read pointer with a 1-byte write `[reg]`, then read 1 byte (3.2). The byte is used **as received**: no bit reversal (unlike the R82xx, 3.4), any register can be read directly.
- **No shadow copy is needed.** The reference reads the chip for every read-modify-write (T0x07, T0x0D, T0x11, T0x14, T0x1D) and reads T0x0E as a status value (VCO calibration result), so reads must return the chip's real contents. T0x1D is never written by init, so its other bits keep the chip's power-on value, which is unknown; a shadow would have to read it once anyway. **Recommended:** read from the chip, as the reference does.
- Error handling in the reference: init and tuning stop at the first failed transfer and report failure. The gain and gain-mode calls attempt every transfer and report failure at the end; if their read fails they carry on with 0x00 as the read value (which clears the band bits of T0x14, 13.7). **Recommended:** stop at the first failure everywhere.

#### 13.2 Registers touched

Meanings come from the reference's own comments where it has any; no datasheet was read. Values are what matters.

| Reg | Written by | Meaning (from reference comments, where any) |
|---|---|---|
| 0x00 | never (probe read only) | chip ID, 0xA3 |
| 0x01 | init, tune | PLL "AM" value (low part of the integer divider, 13.5) |
| 0x02 | init, tune | PLL "PM" value (high part of the integer divider) |
| 0x03, 0x04 | init, tune | PLL fractional part ("XIN"), high byte, low byte |
| 0x05 | init, tune | output-divider code (bits 7:3); bits 2:0 always 111 ("modified for Realtek demod") |
| 0x06 | init, tune | bits 7:6 IF low-pass bandwidth (00 = 8 MHz, 01 = 7 MHz, 10 = 6 MHz); bit 5 "fix clock out"; bit 3 VCO select (1 = high VCO); bit 1 part of the output-divider code |
| 0x07 | init, tune (RMW) | bit 5 crystal select (1 for 27 or 28.8 MHz, 0 for 36 MHz); bit 4 VHF filter enable |
| 0x08 | init | AGC clock divide by 256, AGC gain 1/256, loop bandwidth 1/8 |
| 0x09 | init | loop-through: 0x6E = off, 0x6F = on |
| 0x0A | init | 0xB8 = LO test buffer off |
| 0x0B | init | (no meaning given) |
| 0x0C | init | AGC up/down mode (0xFC, "may need 0xF8"); bit 1 set "for dual master" |
| 0x0D | init, gain mode (RMW) | bit 3 = manual gain (1) / auto (0); init 0x01 "AGC not forcing & LNA forcing" |
| 0x0E | tune | VCO calibration: write 0x80 then 0x00 to run it; read bits 5:0 = calibration value |
| 0x0F, 0x12 | init (0x00) | (no meaning given) |
| 0x10 | init (0x00) | RC calibration value (bits 3:0); see note below |
| 0x11 | init, tune (RMW) | bit 2 set only when the ×64 multiplier is used |
| 0x13 | init, gain mode | IF gain; fixed 0x0A after any gain-mode call |
| 0x14 | init, tune (RMW), gain (RMW) | bits 7:5 band enables (tune writes 000 for VHF, 010 for UHF); bits 4:0 LNA gain code (13.7) |
| 0x15 | init | (no meaning given) |
| 0x1D | tune (RMW) | bits 4:2 VHF tracking filter (13.5 Step 1); other bits kept |

The reference also contains two RC-calibration helpers (T0x10, T0x0D ← 0x11 to force a value, T0x0D ← 0x01 to release) that **nothing calls**. Not needed.

#### 13.3 Crystal and ppm

- The FC0013 is clocked from the RTL2832U's crystal: tuner crystal = RTL crystal = **28.8 MHz** (5.2). The user's tuner-crystal override (5.2) applies.
- **ppm is applied to the tuner PLL** on every tune: `T = trunc(xtal_tuner × (1 + ppm / 1e6))` (7.3 b; computed in floating point, truncated to an integer number of Hz). At ppm 0, T = 28 800 000.
- The PLL compares at half the crystal: `H = floor(T / 2)` (14 400 000 at ppm 0) and `Hk = floor(H / 1000)` (14 400).
- On a ppm change the reference writes the sample-clock correction (7.3 a) and retunes (which recomputes 13.5 with the new T).
- Init T0x07 bit 5 = 1 selects "27 or 28.8 MHz crystal". The reference sets it unconditionally (a 36 MHz case exists only in disabled code).

#### 13.4 Init (after detection, repeater ON)

Single-register writes to registers 0x01 … 0x15 in ascending order (register 0x00 is not written):

| # | Reg | Value | Note |
|---|---|---|---|
| 1 | 0x01 | 0x09 | |
| 2 | 0x02 | 0x16 | |
| 3 | 0x03 | 0x00 | |
| 4 | 0x04 | 0x00 | |
| 5 | 0x05 | 0x17 | |
| 6 | 0x06 | 0x02 | IF filter bits 7:6 = 00 (8 MHz) until the first tune |
| 7 | 0x07 | **0x2A** | table value 0x0A with bit 5 (28.8 MHz crystal) set |
| 8 | 0x08 | 0xFF | |
| 9 | 0x09 | 0x6E | loop-through off |
| 10 | 0x0A | 0xB8 | |
| 11 | 0x0B | 0x82 | |
| 12 | 0x0C | **0xFE** | table value 0xFC with bit 1 ("dual master") set |
| 13 | 0x0D | 0x01 | bit 3 = 0: auto gain |
| 14 | 0x0E | 0x00 | |
| 15 | 0x0F | 0x00 | |
| 16 | 0x10 | 0x00 | |
| 17 | 0x11 | 0x00 | |
| 18 | 0x12 | 0x00 | |
| 19 | 0x13 | 0x00 | IF gain 0 until a gain-mode call writes 0x0A |
| 20 | 0x14 | 0x50 | UHF band bits, LNA code 0x10 (highest gain, 19.7 dB) |
| 21 | 0x15 | 0x01 | |

Byte string, registers 0x01..0x15: `09 16 00 00 17 02 2A FF 6E B8 82 FE 01 00 00 00 00 00 00 50 01`.

Alternatives named only in the reference's comments, never used: T0x09 0x6F (loop-through on), T0x0C 0xF8 base, T0x0D 0x02, T0x14 0x48 / 0x40 ("middle" / "low" gain).

The loop stops at the first failed write; the reference ignores a failed init at open (the device still opens). **Recommended:** fail the open, or report the tuner as unusable.

#### 13.5 Tuning (PLL, band, tracking filter, VCO calibration)

Input: the LO frequency `f` in whole Hz = requested RF minus the offset-tuning shift (13.10), if that is on. The FC0013 is a zero-IF tuner: LO = RF. Wrap in Repeater ON/OFF (3.1). If direct sampling is active, do 10.1 instead. Every frequency comparison below uses `f`.

**Step 1 — VHF tracking filter.** RMW T0x1D: keep bits 7:5 and 1:0 (AND 0xE3), OR in:

| Condition on f (Hz) | Track | OR value |
|---|---|---|
| f ≤ 177 500 000 | 7 | 0x1C |
| ≤ 184 500 000 | 6 | 0x18 |
| ≤ 191 500 000 | 5 | 0x14 |
| ≤ 198 500 000 | 4 | 0x10 |
| ≤ 205 500 000 | 3 | 0x0C |
| ≤ 219 500 000 | 2 | 0x08 |
| < 300 000 000 | 1 | 0x04 |
| ≥ 300 000 000 (UHF and above) | — | 0x1C |

(Note the last two rows: "< 300 MHz" is strict, the others inclusive. Below 177.5 MHz, including HF and FM broadcast, the value is the same as for UHF.)

**Step 2 — band select.**

| Condition | T0x07 | T0x14 |
|---|---|---|
| f < 300 000 000 (VHF) | RMW: set bit 4 (VHF filter on) | RMW: clear bits 7:5 (AND 0x1F) |
| f ≥ 300 000 000 | RMW: clear bit 4 (AND 0xEF) | RMW: bits 7:5 ← 010 (AND 0x1F, OR 0x40) |

The reference has a separate branch for f > 862 MHz ("GPS"), but it writes exactly the same as the 300–862 MHz branch. The LNA gain code (T0x14 bits 4:0) is preserved.

Order of the transfers for Steps 1–2: read 0x1D, write 0x1D, read 0x07, write 0x07, read 0x14, write 0x14.

**Step 3 — multiplier and divider codes.** First row whose condition holds (all strict `<`):

| f (Hz) | Multiplier M | T0x05 base | T0x06 base |
|---|---|---|---|
| < 37 084 000 | 96 | 0x82 | 0x00 |
| < 55 625 000 | 64 | 0x02 | 0x02 |
| < 74 167 000 | 48 | 0x42 | 0x00 |
| < 111 250 000 | 32 | 0x82 | 0x02 |
| < 148 334 000 | 24 | 0x22 | 0x00 |
| < 222 500 000 | 16 | 0x42 | 0x02 |
| < 296 667 000 | 12 | 0x12 | 0x00 |
| < 445 000 000 | 8 | 0x22 | 0x02 |
| < 593 334 000 | 6 | 0x0A | 0x00 |
| < 950 000 000 | 4 | 0x12 | 0x02 |
| otherwise | 2 | 0x0A | 0x02 |

The thresholds keep `f × M` below about 3.56 GHz (3.8 GHz for M = 4; M = 2 has no upper threshold).

**Step 4 — VCO frequency.** `V = f × M` in **64-bit** (the reference multiplies in 32 bits, which wraps for f above ~2.147 GHz; irrelevant inside the valid range, but use 64-bit). If `V ≥ 3 060 000 000`, the **high VCO** is selected: T0x06 base |= 0x08.

**Step 5 — integer divider, rounded to nearest.** `X = floor(V / H)`, `r = V − X × H`. If `r ≥ floor(H / 2)` then `X = X + 1`. (`r` keeps its value from before the increment; Step 7 uses it.)

**Step 6 — split X into T0x01 / T0x02.**

1. `P = floor(X / 8)`, `A = X − 8P`.
2. If `A < 2`: `A = A + 8`, `P = P − 1`.
3. If `P > 31`: T0x01 = `A + 8 × (P − 31)`, T0x02 = 31. Otherwise T0x01 = `A`, T0x02 = `P`.
4. If T0x01 > 15 or T0x02 < 11: **error** "no valid PLL combination"; stop here (Steps 1–2 have already been written; nothing else is). The current frequency is recorded as 0.

Always `X = T0x01 + 8 × T0x02`. The check passes exactly when **90 ≤ X ≤ 263**. **Recommended:** check that range directly on X. (The reference keeps P in 8 unsigned bits, so for X = 0 or 1 — LO below about 225 kHz — P wraps and its check passes with meaningless values. Rejecting X < 90 avoids that.)

**Step 7 — fraction.** From the remainder `r` of Step 5 (before rounding):

1. `rk = floor(r / 1000)` (kHz, truncated).
2. `F = floor(rk × 32 768 / Hk)` (integer division; `0 ≤ F < 32 768`; the product fits in 32 bits).
3. If `F ≥ 16 384`: `F = F + 32 768`.
4. T0x03 = `F >> 8`, T0x04 = `F & 0xFF`.

Interpretation (inference, not stated by the reference): T0x03:T0x04 is a 16-bit two's-complement fraction `s` in units of 1/32 768 of H. When the remainder is at least half of H, Step 5 rounded X up and Step 7 makes `s = F_before − 32 768` negative, so the VCO is `H × (X + s / 32 768)` in both cases, and the LO is that divided by M. Tuning error: the kHz truncation plus the 1/32 768 step give at most about (1 000 + 440) / M Hz below the request at ppm 0 (e.g. ≤ 45 Hz at M = 32, ≤ 720 Hz at M = 2).

At ppm 0, `F ≥ 16 384` holds exactly when `r ≥ 7 200 000 = H/2`, so Steps 5 and 7 agree. With ppm ≠ 0 the two tests use differently rounded thresholds (`floor(H/2)` vs `Hk`) and can disagree in a window of a few hundred Hz of `r` (about 1 in 40 000 frequencies at ±50 ppm), giving an LO error of a whole H / M. **Recommended:** decide step 3 of Step 7 with Step 5's test (add 32 768 exactly when X was rounded up) instead of `F ≥ 16 384`. This gives identical registers at ppm 0 and in all but that window.

**Step 8 — final T0x05 / T0x06.**

- T0x05 = base | 0x07.
- T0x06 = 0x80 | 0x20 | base (including 0x08 if high VCO). (0x80 = bandwidth bits 7:6 = 10, "6 MHz", because the reference always passes 6 MHz, 13.6; 0x20 = "fix clock out".) So T0x06 ∈ {0xA0, 0xA2, 0xA8, 0xAA}.

**Step 9 — PLL writes**, single writes in this order: T0x01, T0x02, T0x03, T0x04, T0x05, T0x06.

**Step 10 — T0x11.** RMW T0x11: set bit 2 (OR 0x04) if M = 64, otherwise clear it (AND 0xFB).

**Step 11 — VCO calibration.** T0x0E ← 0x80, T0x0E ← 0x00, T0x0E ← 0x00 (the reference writes 0x00 twice: "re-calibration if needed"), then read T0x0E; `c = value & 0x3F`. (A 10 ms wait before this read is disabled in the reference.)

**Step 12 — VCO re-selection (at most once, no further check).**

- High VCO selected (Step 4) and `c > 0x3C`: clear bit 3 of the Step 8 T0x06 value, write T0x06, then T0x0E ← 0x80, T0x0E ← 0x00.
- Low VCO selected and `c < 0x02`: set bit 3 of T0x06, write T0x06, then T0x0E ← 0x80, T0x0E ← 0x00.
- Otherwise nothing.

T0x0E is not read again; there is no lock indicator and no retry beyond this. On success record `f + offset` (the requested frequency) as current; on any failure record 0 and report the error.

**Recommended:** wait ~10 ms before the Step 11 read if calibration readings look unstable (Open question 23).

#### 13.6 Bandwidth / IF filter

- The reference's bandwidth hook does **nothing** and reports success; the requested bandwidth and the sample rate are ignored. It is still called from set-sample-rate (7.2 step 3), set-bandwidth and offset tuning, with no effect.
- Every tune passes a fixed 6 MHz to the PLL routine, so T0x06 bits 7:6 = 10 ("6 MHz" IF low-pass) after the first tune. Between init and the first tune they are 00 ("8 MHz").
- With a zero-IF tuner the 6 MHz channel filter is wider than any usable sample rate (≤ 3.2 Msps), so the RTL2832's own decimation filter does the real band-limiting.
- **Recommended:** do the same (always 6 MHz). Selecting 7/8 MHz (bits 7:6 = 01 / 00) is possible but has no use here. The real −3 dB widths are not known (Open question 24).

#### 13.7 Gain

**Advertised gain list** (tenths of dB, 23 values, reported verbatim):

```
-99, -73, -65, -63, -60, -58, -54, 58, 61, 63, 65, 67, 68, 70, 71,
179, 181, 182, 184, 186, 188, 191, 197
```

Negative values are real: the LNA can attenuate. The steps fall into three groups (about −10…−5 dB, +6…+7 dB, +18…+20 dB); the fine steps within a group are small.

**LNA code table** (T0x14 bits 4:0), in this order:

| # | Gain (0.1 dB) | Code |
|---|---|---|
| 1 | −99 | 0x02 |
| 2 | −73 | 0x03 |
| 3 | −65 | 0x05 |
| 4 | −63 | 0x04 |
| 5 | −63 | 0x00 |
| 6 | −60 | 0x07 |
| 7 | −58 | 0x01 |
| 8 | −54 | 0x06 |
| 9 | 58 | 0x0F |
| 10 | 61 | 0x0E |
| 11 | 63 | 0x0D |
| 12 | 65 | 0x0C |
| 13 | 67 | 0x0B |
| 14 | 68 | 0x0A |
| 15 | 70 | 0x09 |
| 16 | 71 | 0x08 |
| 17 | 179 | 0x17 |
| 18 | 181 | 0x16 |
| 19 | 182 | 0x15 |
| 20 | 184 | 0x14 |
| 21 | 186 | 0x13 |
| 22 | 188 | 0x12 |
| 23 | 191 | 0x11 |
| 24 | 197 | 0x10 |

The table has 24 rows; −63 appears twice (codes 0x04 and 0x00). The advertised list has −63 once. Code 0x00 is never selected (row 4 always matches first).

**Set gain G (tenths of dB):**

1. Walk the table top to bottom; pick the first row whose gain ≥ G. If none (G > 197), pick the last row (code 0x10).
2. RMW T0x14: keep bits 7:5 (AND 0xE0), OR the code.

So G is rounded **up** to the next table value. Examples: G = −100 → 0x02; G = −99 → 0x02; G = −64 → 0x04 (−6.3 dB); G = 0 → 0x0F (5.8 dB); G = 100 → 0x17 (17.9 dB); G = 197 → 0x10; G = 500 → 0x10. With T0x14 = 0x50 (UHF): G = 0 writes 0x4F; with T0x14 = 0x10 (VHF): G = 0 writes 0x0F.

The reference does **not** switch to manual mode in set-gain; it only writes the code. It records the requested G (not the snapped value) as the current gain.

**Gain mode (manual = 1, auto = 0):**

1. RMW T0x0D: manual → set bit 3 (OR 0x08); auto → clear bit 3 (AND 0xF7). From the init value 0x01: manual 0x09, auto 0x01.
2. T0x13 ← 0x0A (fixed IF gain; written in **both** modes).

Auto mode leaves the LNA to the chip's own AGC (inferred from the bit name; how it behaves with the RTL2832's RF/IF AGC loops off, section 4 step 16, is unknown — Open question 25). The RTL2832 digital AGC (9.5) is independent and still works.

**Recommended:** on "manual" call the gain mode then re-apply the last gain; on "auto" just the gain mode. Advertise the 23 values; let the UI snap to them.

**LNA/AGC settings:** only those in the init table (T0x08 AGC loop, T0x0C AGC up/down mode, T0x0D) and the two calls above. There is no separate mixer or IF gain control beyond the fixed T0x13 = 0x0A.

**Tracking filter / band switch:** the VHF tracking filter (T0x1D bits 4:2) and the VHF filter / UHF enable (T0x07 bit 4, T0x14 bits 7:5) are set by every tune (13.5 Steps 1–2); there is no separate "multi-tracking" switch.

#### 13.8 GPIO

None. The reference toggles **no GPIO** for the FC0013: its probe comes before the GPIO 4 reset pulse (section 5), and unlike the FC0012 (GPIO 6 V/U band switch) its tune hook does not touch GPIO 6. Bias tee (10.3) is generic GPIO 0; whether these boards have one is unknown.

#### 13.9 Standby, close, direct sampling

- **Standby / exit:** nothing. No FC0013 register is written on close or when entering direct sampling. Close still powers down the demod (11.3).
- **Entering direct sampling:** the demod steps of 10.1 only.
- **Leaving direct sampling:** the full init (13.4) is re-run, then the demod is restored as in 10.1 "Disable" (IF 0, p0 0x08 0xCD, p1 0xb1 0x1B, p0 0x06 0x80) and the current frequency is retuned. Re-running init resets T0x0D to 0x01 (auto), T0x13 to 0x00 and the LNA code to 0x10; the reference does **not** restore the user's gain mode or gain. **Recommended:** re-apply gain mode and gain after the retune.

#### 13.10 Offset tuning (optional)

Allowed by the reference, exactly as for the FC2580 (12.9): `offs = trunc(rate / 2) × 170 / 100` Hz (integer) when on, 0 when off; demod IF registers (6.1) ← offs; the bandwidth hook is called (no effect, 13.6); if the current frequency > offs, retune with LO `f − offs`. A later sample-rate change repeats it. The Blog fork's "offset tuning = bias tee" mapping applies only to R82xx, not to the FC0013. Not needed for a first implementation.

#### 13.11 Frequency range

- **What the formulas accept** (derived from 13.5 at ppm 0, checked by a 1 kHz sweep refined to 1 Hz): 90 ≤ X ≤ 263 holds for
  - **13 425 000 Hz ≤ f ≤ 948 599 999 Hz** and
  - **950 000 000 Hz ≤ f ≤ 1 897 199 999 Hz**.
  Lowest: 13.425 MHz × 96 = 1 288.8 MHz = 89.5 × H, rounds to X = 90. **Gap 948.6–950 MHz:** with M = 4, `4f ≥ 263.5 × H = 3 794.4 MHz` rounds X to 264 (invalid) until the M = 2 row starts at 950 MHz. Highest: 2f must stay below 3 794.4 MHz. Outside these the reference reports "no valid PLL combination" (except the wrap below ~225 kHz, 13.5 Step 6). With ppm ≠ 0 the edges move by the same relative amount.
- **General knowledge** (osmocom rtl-sdr wiki tuner table, not re-fetched): FC0013 usable range about **22 – 1100 MHz**; the wiki also mentions an L-band input on some chip variants that is not connected on most sticks. Below ~22 MHz and above ~1100 MHz the PLL values are produced but the VCO or front end may not work.
- **Recommended:** accept what the X check accepts (refuse anything else with an error before sending registers; this includes 948.6–950 MHz), advertise ~22–1100 MHz as the nominal range.
  The implementation does not refuse 948.6–950 MHz: it uses the M = 2 row there, as from 950 MHz, so the gap is closed (`fc0013::pll`, test `range_edges_and_gap`). Everything else outside 90 ≤ X ≤ 263 is refused before any register is sent.

#### 13.12 Worked tuning examples (test vectors)

Assumptions: tuner crystal 28.8 MHz, ppm 0 (T = 28 800 000, H = 14 400 000, Hk = 14 400, floor(H/2) = 7 200 000), no offset tuning, no Step 12 VCO switch. "PLL" lists T0x01..T0x06 in write order. Computed from 13.5 and checked with a scratch script written from this section.

| RF (Hz) | M | V = f·M | High VCO | X (r) | P, A | rk → F | PLL `01 02 03 04 05 06` | T0x1D bits 4:2 | Band | LO actual (Hz) |
|---|---|---|---|---|---|---|---|---|---|---|
| 24 000 000 | 96 | 2 304 000 000 | no | 160 (r 0) | 19, 8 | 0 → 0x0000 | `08 13 00 00 87 A0` | 0x1C | VHF | 24 000 000.0 |
| 100 000 000 | 32 | 3 200 000 000 | yes | 222 (r 3 200 000) | 27, 6 | 3 200 → 7 281 = 0x1C71 | `06 1B 1C 71 87 AA` | 0x1C | VHF | 99 999 989.3 |
| 145 000 000 | 24 | 3 480 000 000 | yes | 241 → **242** (r 9 600 000, rounded up) | 30, 2 | 9 600 → 21 845 + 32 768 = 54 613 = 0xD555 | `02 1E D5 55 27 A8` | 0x1C | VHF | 144 999 993.9 |
| 162 025 000 | 16 | 2 592 400 000 | no | 180 (r 400 000) | 22, 4 | 400 → 910 = 0x038E | `04 16 03 8E 47 A2` | 0x1C | VHF | 162 024 993.9 |
| 433 920 000 | 8 | 3 471 360 000 | yes | 241 (r 960 000) | 29, 9 | 960 → 2 184 = 0x0888 | `09 1D 08 88 27 AA` | 0x1C | UHF | 433 919 970.7 |
| 868 000 000 | 4 | 3 472 000 000 | yes | 241 (r 1 600 000) | 29, 9 | 1 600 → 3 640 = 0x0E38 | `09 1D 0E 38 17 AA` | 0x1C | UHF | 867 999 902.3 |
| 1 090 000 000 | 2 | 2 180 000 000 | no | 151 (r 5 600 000) | 18, 7 | 5 600 → 12 743 = 0x31C7 | `07 12 31 C7 0F A2` | 0x1C | UHF | 1 089 999 975.6 |

Intermediate checks:

- 100 MHz: 222 × 14 400 000 = 3 196 800 000, r = 3 200 000 < 7 200 000 (no rounding). P = 27, A = 6 (≥ 2, no adjustment). F = floor(3 200 × 32 768 / 14 400) = floor(7 281.78) = 7 281. LO = 14.4 MHz × (222 + 7 281/32 768) / 32.
- 145 MHz: 241 × 14 400 000 = 3 470 400 000, r = 9 600 000 ≥ 7 200 000 → X = 242. 242 = 8 × 30 + 2 → P 30, A 2. F = floor(9 600 × 32 768 / 14 400) = 21 845 ≥ 16 384 → 54 613 = 0xD555, i.e. s = −10 923. LO = 14.4 MHz × (242 − 10 923/32 768) / 24. T0x05 = 0x22 | 7 = 0x27; T0x06 = 0xA0 | 0x08 = 0xA8.
- 162.025 MHz (AIS): V < 3.06 GHz → low VCO, T0x06 = 0xA2. 180 = 8 × 22 + 4.
- 433.92 MHz: 241 = 8 × 30 + 1 → A < 2 → A 9, P 29. T0x05 = 0x22 | 7 = 0x27.
- 868 MHz: same X as 433.92 (V differs by 640 kHz). T0x05 = 0x12 | 7 = 0x17.
- 1090 MHz: 151 = 8 × 18 + 7. T0x05 = 0x0A | 7 = 0x0F; T0x06 = 0x80 | 0x20 | 0x02 = 0xA2.
- T0x11: bit 2 cleared in all these (none uses M = 64; e.g. 50 MHz would set it).
- T0x1D: all these are ≤ 177.5 MHz or ≥ 300 MHz → bits 4:2 = 111. Other tracking codes: 180 MHz → 0x18, 200 MHz → 0x0C, 250 MHz → 0x04.

**Full write sequence right after init (13.4), 100 MHz** (repeater ON first; T0x1D power-on value unknown, shown as `x`): read 0x1D, write 0x1D ← (x & 0xE3) | 0x1C; read 0x07 (0x2A), write 0x07 ← 0x3A; read 0x14 (0x50), write 0x14 ← 0x10; 0x01 06; 0x02 1B; 0x03 1C; 0x04 71; 0x05 87; 0x06 AA; read 0x11 (0x00), write 0x11 ← 0x00; 0x0E 80; 0x0E 00; 0x0E 00; read 0x0E (c); if c > 0x3C: 0x06 A2, 0x0E 80, 0x0E 00; repeater OFF.

**Same for 433.92 MHz right after init:** 0x1D as above; 0x07 ← 0x2A (bit 4 already clear); 0x14 ← 0x50; PLL `09 1D 08 88 27 AA`; 0x11 ← 0x00; calibration as above (high VCO: switch to 0xA2 if c > 0x3C).

**ppm example — 100 MHz at +50 ppm:** T = trunc(28 800 000 × 1.00005) = 28 801 440; H = 14 400 720; Hk = 14 400; X = 222, r = 3 200 000 000 − 222 × 14 400 720 = 3 040 160; rk = 3 040; F = floor(3 040 × 32 768 / 14 400) = 6 917 = 0x1B05. PLL `06 1B 1B 05 87 AA`.

**Range edges (ppm 0):** 13 424 999 Hz → V = 1 288 799 904, X = 89, P 11 → A 9, P 10 → T0x02 = 10 < 11 → error. 13 425 000 Hz → X = 90 (rounded up from 89, r = 7 200 000), F = 7 200 → 16 384 → 0xC000, PLL `02 0B C0 00 87 A0`. 1 897 199 999 Hz → X = 263, P 32, A 7 → T0x01 = 15, T0x02 = 31, valid. 1 897 200 000 Hz → X = 264 → T0x01 = 16 → error. 949 000 000 Hz → M = 4, V = 3 796 000 000, X = 263, r = 8 800 000 → X = 264 → error (the 948.6–950 MHz gap, 13.11).

**Gain codes:** see 13.7 examples.

#### 13.13 Typical open-to-stream sequence (FC0013)

1. Baseband init (4), detection (5) → FC0013 (probe 2; no GPIO reset).
2. Demod settings for FC0013 (6 table; write p0 0x08 ← 0xCD).
3. Init (13.4), Repeater OFF.
4. Set sample rate (7.2) — no tuner bandwidth action (13.6).
5. Set centre frequency (13.5).
6. Gain mode, then gain (13.7). Optional ppm (7.3; retunes with corrected crystal), digital AGC (9.5), bias tee (10.3).
7. Reset buffer (10.5), stream (11.1).

---

## Test vectors

All test vectors are computed from the formulas above (no hardware capture yet). The unit tests named in Implementation status check them against the code:

- FIR register bytes: section 4.1.
- Demod IF registers: section 6.1.
- Sample-rate ratio registers: section 7.2.
- ppm registers: section 7.3.
- R82xx calibration PLL burst: section 8.6.
- R82xx shadow after init: section 8.7.
- IF filter / bandwidth table: section 8.8.
- R82xx tuning examples A–E: section 8.12.
- Gain index mapping: section 9.3.
- FC2580 filter bytes, PLL registers and per-band writes: section 12.11.
- FC0013 init bytes, PLL registers, band/tracking writes and gain codes: sections 13.4, 13.7 and 13.12.

Hardware black-box captures (USB control-transfer logs of `rtl_sdr` against a real R820T and a Blog V4, e.g. with usbmon/Wireshark) can be added to `testdata/` later to confirm the byte sequences; recording the traffic of the unmodified tool is allowed black-box observation.

## Open questions

1. **Loop-through bit (R0x05 bit 7).** osmocom ends init with bit 7 = 0, the Blog fork with bit 7 = 1; the reference's own description says bit 7 = 1 means "loop-through off". Recommended 1, unverified on hardware. **Still open:** the code writes bit 7 = 1 (shadow R0x05 = 0x83 after init, test `open_detects_r820t_and_matches_shadow_after_init`); not checked on hardware.
2. **osmocom vs Blog init values** for R0x06 (0x12 vs 0x30 after init), R0x17 bits 5:4 (0x30 vs 0x20) and the R0x12 VCO current handling (0x80 vs 0x06). Both work on their target hardware; which is better on a V4 is not established. Baseline in this spec: osmocom values, Blog values listed as variants. **Still open:** the code uses the osmocom values (shadow R0x06 = 0x12 after init, same test).
3. **Delays.** The reference has disabled all sleeps in the R82xx code (PLL lock check, calibration trigger, AGC settling). Control-transfer latency is apparently enough. Whether explicit small delays are needed on fast hosts is unknown. **Still open:** the code has no delays in the R82xx, FC2580 or FC0013 paths. FC0013 tuning works without them on a real 0x0bda:0x2838 stick (commit 105e03b); no R82xx timing test.
4. **LO below 27.66 MHz** has no valid PLL divider; the reference proceeds with garbage values. This spec says: return an error. On a plain R820T this limits tuning to roughly ≥ 24 MHz (LO = RF + IF), and to ≥ 26.3 MHz at every sample rate (the IF drops to 1.45 MHz at the narrowest filters); the driver advertises 26.3–1766 MHz. **Resolved:** `calc::pll` returns an error ("LO must be ≥ 27.66 MHz"); test `pll_matches_worked_examples` checks 20 MHz is refused.
5. **Exactly 28.8 MHz on Blog V4/V4L:** band = HF but no upconversion. Probably an off-by-one in the reference; behaviour at exactly 28.8 MHz is unspecified. **Still open:** the code keeps the reference behaviour: upconversion when f < 28.8 MHz (`r82_tune`), HF band when f ≤ 28.8 MHz (`r82_input_switch`).
6. **PLL not locked** is reported as success by the reference (and during init, causes the rest of the filter setup to be skipped silently). This spec recommends errors/lock status instead; not tested whether retrying helps. **Resolved:** no lock is an error: `r82_init` aborts during filter calibration and `r82_tune` returns "tuner PLL did not lock". The driver keeps `pll_locked`. Whether retrying helps is still untested.
7. **Meaning of the USB block init values** (USB 0x2000 ← 0x09, the exact semantics of 0x2148 bits) and of demod p1 0x93/0x94 is not documented in any source I could read; treat them as required magic values.
8. **2-byte reads.** The reference assembles 2-byte register reads with byte 1 as the high byte, while 2-byte writes send the high byte first. Only 1-byte reads are needed, so this was not resolved.
9. **Xtal capacitor auto-check** exists in the reference but is unused (fixed "high cap 0 pF"); a dongle with a marginal crystal might benefit, not investigated.
10. **No public R820T register datasheet** was consulted; register "meanings" in 8.1 are from the reference's own descriptions and may be imprecise. Values are exact.
11. **Gain tables** were measured on an R820T at 928 MHz; actual gain on R828D/V4 and at other frequencies differs. The list is what applications expect, not a calibration. The reference's advertised list leaves out the reachable 483 step (lna 14, mix 14), probably by oversight. This spec keeps the reference's 29 values.
12. **Tuner crystal for the Blog V4** is taken from the USB product string. A V4 with a reprogrammed EEPROM would be misdetected and use 16 MHz; there is no hardware way to tell in the reference.
13. **FC2580 crystal.** The reference hard-codes 16.384 MHz for the tuner PLL, with a comment that this holds "at least on the Logilink VG0002A" (0x1d19:0x1101). The user's stick is 0x1d19:0x1102 (MSI DigiVox mini II V3.0); its tuner crystal is not confirmed. Quick hardware check: tune a known FM broadcast station (VHF row). If the tuner were actually clocked at 28.8 MHz, a 16.384 MHz assumption would put the real LO at 28.8/16.384 ≈ 1.758 × the requested frequency (100 MHz → ~175.8 MHz), which is impossible to miss. 12.11 has a 28.8 MHz test vector. **Still open:** the code uses 16.384 MHz (`fc2580::XTAL`). A real 0x1d19:0x1102 was used for the AGC change (commit b9555c4), but no test records its crystal.
14. **ppm and the FC2580.** The reference applies ppm only to the RTL sample clock, not to the FC2580 PLL (and the tuner's crystal may be a separate part from the RTL's). A frequency-offset calibration (e.g. `rustsdr calibrate`) will therefore have no effect on tuning accuracy if the reference behaviour is copied. Recommended in 12.3: apply ppm to the 16.384 MHz tuner crystal too; whether one ppm value fits both crystals on these boards is unknown. **Resolved:** ppm corrects the FC2580 tuner crystal too (`Rtl::fc_tune` uses the corrected crystal; the PLL runs in Hz, test `hz_resolution_and_range`). Whether one ppm value fits both crystals is still unknown.
15. **FC2580 bandwidth.** The reference ignores the requested bandwidth (always 1.53 MHz filter on a bandwidth/rate call) and the per-band filter (6.8 / 7.8 / 1.53 MHz) on every tune, so the effective filter depends on call order (12.7). The mapping proposed in 12.7 is our own suggestion, not from the reference; the real −3 dB widths of the modes are only the vendor's nominal labels. Measure on hardware (noise floor shape across the passband at 2.4 Msps). **Still open:** the code re-applies the band's own filter after every tune (VHF mode 7, UHF mode 8, L band mode 1; `shortcut:` in `rtl.rs`, test `spec_12_11_vectors`), so the result no longer depends on call order. The requested bandwidth is still ignored; not measured.
16. **FC2580 gain/AGC.** No gain control in the reference; the tuner IF AGC is in "voltage control" mode while the demod's IF AGC loop is off, so the actual gain is undetermined (likely a fixed voltage on the AGC pin). The unused "internal AGC" alternative (T0x45 ← 0x10, T0x4C ← 0x00) might give better behaviour; untested. The tuner has readable stage-gain status (a disabled signal-strength routine in the reference reads registers 0x71–0x74) but no manual gain path is known. **Resolved:** the code uses the internal AGC (T0x45 ← 0x10, T0x4C ← 0x00, `fc2580::INIT`); voltage mode left a real 0x1d19:0x1102 about 39 dB quieter than the ADC floor (commit b9555c4). No manual gain path: the gain list is empty and the app hides the gain slider.
17. **FC2580 frequency range and lock.** There is no lock indicator and no range check in the reference. The 146–308 / 438–924 MHz range in 12.10 is from general knowledge of the osmocom wiki, and the 1.75–3.7 GHz VCO range and L-band coverage are inferred from it, not from a datasheet. Also unknown: whether the VCO band bit at 2.6 GHz and the R thresholds still behave at the edges. The code accepts 1–1850 MHz and refuses N > 255 (test `hz_resolution_and_range`). **On a real stick** (a DVB-T stick, 1d19:1102): DAB at 227 MHz, DVB-T2 at 490 MHz and wM-Bus and Z-Wave at 868 MHz came in; nothing at 100 MHz (FM), at 392 MHz (a carrier 37 dB up on an R820T) or at 1090 MHz (near-full-scale noise). The driver now advertises 146–308 and 438–924 MHz. **Still open:** the exact edges. The tuner has no gain control and clipped 2–6 % of samples near strong stations.
18. **FC2580 delays.** The vendor code waits 5 ms before each filter-calibration poll; the reference has that wait disabled. Whether calibration completes without it on a fast host is unknown (a non-completing calibration is silently ignored). **Still open:** no wait (`shortcut:` in `rtl.rs`); a calibration that never reports done logs a warning and goes on.
19. **FC2580 (and FC0013) power-on value of demod p0 0x08.** The reference never writes p0 0x08 at open for non-R82xx tuners, so it relies on the chip's reset default (assumed 0xCD, the value it writes when leaving direct sampling). 6 recommends writing 0xCD explicitly. **Resolved:** the code writes p0 0x08 ← 0xCD explicitly at open and when leaving direct sampling (`Rtl::fc_demod_setup`).
20. **RTL-SDR Blog fork:** its FC2580 tuner files are byte-identical to osmocom at the cited commits, and its FC2580 hooks and gain list are the same; section 12 applies to both.
21. **FC0013 register meanings.** No FC0013 datasheet was read; the meanings in 13.2 come from the reference's comments only (several registers have none). Values are exact.
22. **FC0013 PLL interpretation.** That the divider is `X = T0x01 + 8 × T0x02` and that T0x03:T0x04 is a two's-complement fraction of H (13.5 Step 7) is inferred from the arithmetic, not documented. The recommended fix for the ppm rounding window (decide the +32 768 from Step 5's rounding) follows from that inference and is untested on hardware. **Still open:** the recommended rule is implemented (`fc0013::pll`; test `spec_13_12_vectors` includes the +50 ppm vector). On a real stick −24.25 ppm was measured and −0.13 ppm was left after setting ppm 24 (commit 105e03b); the rounding window itself is not tested on hardware.
23. **FC0013 delays and VCO calibration.** The reference has a 10 ms wait before reading the VCO calibration result disabled and relies on USB latency. It switches VCO at most once (thresholds 0x3C / 0x02 on T0x0E bits 5:0) and never re-reads or checks lock. Whether that is reliable on a fast host, and whether frequencies near the 3.06 GHz VCO boundary lock, is unknown. **Still open:** the code switches VCO at most once and does not wait, as the reference. Tuning works on a real 0x0bda:0x2838 stick (FM with RDS, GSM cells decoded; commit 105e03b); the 3.06 GHz boundary is not tested.
24. **FC0013 IF filter.** Always "6 MHz" after the first tune (8 MHz between init and the first tune); the requested bandwidth is ignored. The real −3 dB widths of the 6/7/8 MHz settings are unknown; with ≤ 3.2 Msps this should not matter, not measured.
25. **FC0013 auto gain.** In auto mode (T0x0D bit 3 = 0) the LNA is presumably run by the chip's own AGC, but the RTL2832's RF/IF AGC loops are off (section 4 step 16), so what drives it is unclear. Also unknown: whether an LNA code written in auto mode has any effect, and the IF gain is T0x13 = 0x00 until the first gain-mode call (an application that never calls gain mode runs with it). Measure on the user's stick: noise floor and a known signal in auto vs manual at a few gain values. **Still open:** the app re-applies gain mode and gain after leaving direct sampling (`apply` in `lib.rs`), as recommended in 13.9. Auto vs manual is not measured.
26. **FC0013 gain table.** The dB values come from the reference's table (origin: vendor/Linux driver, not re-measured); real gain versus frequency is unknown. The table lists −6.3 dB twice (codes 0x04 and 0x00); 0x00 is unreachable. The advertised list (23 values) omits the duplicate. Negative gains must be handled by the UI.
27. **FC0013 frequency range.** 22–1100 MHz is general knowledge of the osmocom wiki (not re-fetched). The formulas accept 13.425–948.6 MHz and 950–1897.2 MHz; the 948.6–950 MHz hole is an artefact of the multiplier thresholds, not a chip limit (a different M would work there, but the reference has no such row). Whether the VCO and front end work near the formula edges is unknown. The power-on value of T0x1D (only bits 4:2 are written) is also unknown. **Still open:** the code closes the 948.6–950 MHz gap with the M = 2 row (test `range_edges_and_gap`) and enforces the formula edges. Behaviour near the edges and the power-on value of T0x1D are still unknown.
28. **RTL-SDR Blog fork and FC0013.** `tuner_fc0013.c` and `tuner_fc0013.h` are byte-identical to osmocom at the cited commits; the FC0013 hooks and gain list are the same. Fork-only behaviour that still reaches an FC0013 stick: the EEPROM-forced bias tee at open (10.3) and leaving the repeater on after tune/gain calls (3.1). The fork's automatic direct sampling and offset-tuning-as-bias-tee apply to R82xx only. Section 13 applies to both.
29. **The user's stick (0x0bda:0x2838, "RTL2838UHIDIR", no serial).** Board wiring is unknown: whether GPIO 0 drives a bias tee, whether any GPIO switches a band filter (the reference toggles none for FC0013), and whether the chip is a variant with an unconnected L-band input. Treat bias tee as unavailable unless confirmed. **Still open:** the stick works with the FC0013 driver (FM with RDS, GSM cells, ppm calibration; commit 105e03b). Board wiring is still unknown. The app still offers the bias-tee setting on every stick.
