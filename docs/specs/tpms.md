# Spec: TPMS (car tyre-pressure sensors, 433.92 MHz, some 315 MHz)

- **Spec author:** a spec author (clean room), who read the reference decoders listed below. **Must not implement this spec.**
- **Sources:** (row in `KNOWLEDGE.md` § Provenance)
  - rtl_433 @ 9abb1f4, https://github.com/merbanan/rtl_433, GPL-2.0-or-later. Read for facts only: `src/devices/tpms_*.c` (all 33 files), `src/devices/schraeder.c`, `src/devices/steelmate.c`, and, for what the reference's helpers mean, `src/bitbuffer.c` (Manchester and differential Manchester decoding), `src/bit_util.c` (CRC and sum helpers), `src/pulse_slicer.c` (zero-bit Manchester slicer), `src/pulse_detect_fsk.c` (which FSK frequency counts as a mark) and `include/rtl_433_devices.h` (which decoders are on by default). Nothing was copied: layouts are restated, the algorithms are standard ones described in words.
  - Test vectors are marked either **ref sample** (a payload printed in a comment of the file named; these come from real captures posted to the project) or **synthetic** (built by the spec author's scratch script from the layout in this spec, then decoded back by the same script; not committed). None come from our own hardware yet.

## Implementation status
- **Implemented in:** `plugins/channels/ism/src/tpms.rs` (all sensors, line bits, codings, checks, ID hash), routed from `plugins/channels/ism/src/decoders.rs`; `plugins/channels/ism/src/lib.rs` drops `pulses_us` for `tpms_…` decodes. Demo Citroën sensor on 433.92 MHz in `plugins/devices/demo`. The §2 CRC-8 is a local function in `tpms.rs`; the CRC-16 is the shared `crates/sdr-dsp/src/crc.rs` `crc16`.
- **Done:** §1 privacy (per-receiver keyed hash, 6 hex digits; no pulses, no raw dumps), §2–§3 (fitted clock within ±15 %, sync search anywhere, both FSK polarities, up to 3 padded closing-gap bits, next-sync retry), every decoder of §4 and §5.2–§5.26 in the §6 order, the two identify-only entries (`tpms_jansite`, `tpms_imars`), §7 output.
- **Partial / Not implemented:** none of the listed sensors is missing.
- **Added beyond §4-§5:** the Schrader motorcycle RDC3 from open question 5 (`tpms_schrader_motorcycle`) and Jansite TY-468 (`tpms_jansite_ty468`, pressure and temperature, no ID), which §5 lists as identify-only.
- **Tests:** in `tpms.rs`: `every_vector_decodes_through_the_router` (every vector in the table below, at the pulse level), `a_flipped_bit_or_a_broken_cell_is_rejected`, `spec_line_bits_and_reference_rows`, `sensor_fields`, `motorcycle_and_ty468`, `inverted_fsk_polarity_decodes`, `noise_is_not_a_tyre_sensor`, `id_hash_is_per_receiver`; in `lib.rs`: `tyre_sensor_through_rf` (one event, hashed ID, no pulses). TyreGuard 400, Gear Hive, Sefis M3 and Jansite TY588 have no vector in this spec; the tests use vectors built from the layouts here.
- **Deviations from this spec:**
  - Per-frame counters (Citroën/Hyundai repeat, TRW sequence, Mercedes and Gear Hive counters) are not put in the values, so a burst's copies fold into one event.
  - Pulse-count gates (§4) are wider than the starting values: 52 µs MC families 60–420, DMC and other mid-length families 40–260, OOK Schrader 30–140; Jansite Solar and truck 60–1024.
- **`shortcut:` limits in the code (`tpms.rs`):**
  - Per-frame counters left out of the values (above).
  - Truck (§5.19): matches only the last 64 of the 232 preamble line bits; temperature read as signed.
  - Steelmate: the row length (72/73/208/209 bits) is not checked.
  - TyreGuard 400: pressure given in kPa as §5.26 says, not PSI.
  - SmarTire: matches only the sync's last 14 line bits, since the leading `00` is lost at a burst start.
  - `decoders.rs` has one more, about non-TPMS ISM families; it does not touch this spec.

## Behaviour

### 1. Scope, purpose, privacy

Every car sold in the EU since 2014 has a tyre-pressure system. Most measure directly: a sensor on each valve sends pressure, temperature and a few status bits on 433.92 MHz (315 MHz in the US, Japan and Korea). They send every 15–60 s while the car moves, a burst of 2–11 copies each time, a few times an hour or not at all while it is parked, and a burst on demand when a workshop tool wakes them with 125 kHz LF. RustSDR only **listens** to TPMS; it never sends sensor frames or the LF wake-up.

**Privacy.** The sensor ID is unique to one sensor and does not change for the 5–10 years the sensor lasts. It is sent unencrypted every minute, so it can be used to follow a car. RustSDR treats it as personal data:

- The raw ID never leaves the decoder. It does not go in `Decoded.values`, events, logs, error text, recordings' metadata, MCP output, or the pulse view.
- `Decoded.id` holds a **per-session keyed hash** of the ID, exactly as the DECT decoder does for RFPIs: the key is random and new for every ISM receiver instance (never stored), the hash input is the protocol name plus the raw ID bits, and the output is shown as 6 hex digits (24 bits). Within one session the same sensor keeps the same hash, so the four wheels of one car can be told apart. Across sessions the hashes cannot be linked.
- Do not emit `Device.pulses_us` for TPMS decodes: the ID can be rebuilt from the pulse train. Also leave out every field that the reference prints as a raw hex dump of the frame ("code", "raw", "flags" dumps that include ID bits).
- Pressure, temperature, battery and motion state may be shown.

### 2. Conventions used in this spec

- **Line bits.** One line bit per half-bit period *T* (also called a chip). **1 = mark**, 0 = gap. With OOK, a mark is carrier on. With FSK, a mark is the **higher** frequency, which is what our front end (`frontend.rs`) gives as a mark. The reference does the same (its FSK detector calls the higher tone the pulse). Line-bit patterns are written in time order, as binary or as hex (MSB first).
- **Data rate.** All the Manchester-type codes below carry one data bit per two line bits, so data rate = 1 / (2T). For example, T = 52 µs gives 9.6 kbit/s (19.2 kchip/s).
- **MC-A** (Manchester, "G. E. Thomas"): line pair `10` → 1, `01` → 0. The first half-bit equals the data bit.
- **MC-B** (Manchester, "IEEE 802.3"): `01` → 1, `10` → 0.
  MC-A and MC-B are bit-inverses of each other, so flipping the FSK polarity turns one into the other. A pair with equal halves (`00` or `11`) is not Manchester. Decoding stops there, and the reference uses this as a validity check: a frame is only good if every pair it needs is valid.
- **ZB** (zero-bit Manchester, used by OOK Schrader-style sensors and a few FSK ones): the line level just before the first mark (idle = gap) is taken as the first half of data bit 0. Equivalently, put one 0 line bit in front of the burst and decode with MC-A from there. The decoded stream therefore always starts with 0. For ZB sensors, **all field offsets count that leading 0 as bit 0**. A mark→gap edge in the middle of a bit cell is a 1 and a gap→mark edge is a 0.
- **DMC** (differential Manchester): every two-line-bit cell starts with a level change from the previous half-bit. A second change in the middle of the cell means **0**; no change in the middle means **1**. It does not depend on polarity. A cell that starts without a level change ends the data.
- **Decoded bits** are numbered from 0 in time order. Byte bN is decoded bits 8N…8N+7, MSB first. Hex examples list decoded bytes in time order.
- **CRC-8(poly P, init I):** the plain MSB-first CRC: no reflection, no final XOR. Load the register with I. For each byte, XOR it into the register, then do 8 steps: if the top bit is set, shift left and XOR P, else just shift left (all 8-bit). "Residual 0" means running the same CRC over the data *and* the CRC byte gives 0, which is the same as "CRC over the data equals the CRC byte". **CRC-16(P, I)** is the same with a 16-bit register; each byte is XORed into the upper 8 bits. **CRC-7(P, I)** is a 7-bit CRC, MSB first; you can run it as a CRC-8 with poly P·2 and init I·2 and take the result shifted right by one.
- **XOR check**: XOR of the bytes named must be 0. **Sum check**: the sum of the bytes named, mod 256, equals the check byte.
- Output keys follow the existing decoders: `pressure_kpa` (gauge, kPa; 1 PSI = 6.894757 kPa), `temperature_c`, `battery_low`, plus the sensor-specific flags named in each section. If the reference gives PSI, give `pressure_kpa` = PSI × 6.894757 rounded to 0.1. Also keep the native value as `pressure_psi` when the reference gives it.

### 3. From a burst to bits

1. **Run lengths → line bits.** A burst is `[mark, gap, …, closing gap]` in µs. Every run except the last becomes n = round(w / T) line bits of its level, with n ≥ 1. The **closing gap** stands for an unknown number of gap half-bits. A frame whose last data half-bits are gap-level loses them into it, so when a decoder is short of bits at the end it may pad with 0 line bits, at most 3. The FSK test `nrz_frame_at_38k4` in `fsk.rs` shows the same thing.
2. **Clock.** Each sensor below has a nominal T, and real sensors are within a few percent of it. Estimate T from the preamble (its runs are 1T, or 1T/2T for DMC) and accept T within ±15 % of nominal. `fsk::bit_unit`'s fit is a usable alternative.
3. **Start of the burst.** The FSK front end starts a burst at the first mark, so any gap-level half-bits before it are lost. The OOK front end also starts at the first mark. So search for the sync pattern **anywhere** in the line bits, never assume it is at position 0. Then decode from the stated offset after it.
4. **FSK polarity.** If the radio's IQ is swapped, or the spectrum is inverted, every FSK line bit flips. The reference already shows this: its Porsche raw samples have the opposite polarity to the sync pattern its own decoder looks for. So for FSK sensors, search for the sync in the nominal polarity first. If it is not found, invert all line bits and search again. Decode in the polarity where the sync matched. Data in DMC is the same either way, but its sync pattern is not.
5. **Repeats.** One burst can hold several back-to-back frames (Jansite Solar, Q85, truck sensors). A decoder returns the first frame that passes all checks; the plugin's repeat merging counts the rest. If a frame fails, try the next sync match, as the reference does: it moves on by 1–2 line bits and searches again.
6. **Router fit.** Signature stays `fn(&[u32]) -> Option<Decoded>`. Each TPMS entry gets a pulse-count gate and no first-mark sync hint, because the first mark is part of a preamble whose run lengths vary. A Manchester or DMC frame of L line bits has between L/2 and L runs. The gates in the summary table use that, plus room for long preambles. Several sensors share a sync and coding (see §6), so put the ones with stronger checks (CRC) before the ones with 8-bit XOR or sum checks.

### 4. Summary

T = half-bit. "Sync" is in line bits (mark = 1) unless it says *decoded*. "Data" counts decoded bits after the sync.

| Protocol name | Vehicles (as reported) | Band | Mod | T µs | Coding | Sync | Data | Check |
|---|---|---|---|---|---|---|---|---|
| `tpms_citroen` | PSA (Citroën, Peugeot, DS); also Fiat, Mitsubishi; Jeep sends identical frames | 433.92 | FSK | 52 | MC-A | `…0101 0110` (0x…5556) | 80 | XOR b1…b9 |
| `tpms_hyundai_vdo` | Hyundai/Kia with VDO TG1C (i30 PDE) | 433.92 | FSK | 52 | MC-A | 0x55555556 (32) | 80 | CRC-8(0x07, 0xAA) b0…b8 |
| `tpms_renault` | Renault Clio, Captur, Zoe; maybe Dacia | 433.92 | FSK | 52 | MC-A | 0x…5556 | 72 | CRC-8(0x07, 0x00) b0…b7 |
| `tpms_renault_0435r` | Renault 40700 0435R / VDO S180052064Z (Mégane III, Scénic III, Laguna III, Fluence, Latitude, Zoe) | 433.92 | FSK | 52 | MC-A | 0x…5556 | 72 | XOR b0…b8 |
| `tpms_ford` | Ford Fiesta, Focus, Kuga, Escape, Transit (VDO S180084730Z) | 433.92 / 315 | FSK | 52 | MC-A | 0x…5556 | 64 | sum b0…b6 |
| `tpms_abarth124` | VDO TG1C: Abarth/Fiat 124 Spider, Mazda MX-5 ND; Q85 aftermarket | 433.92 | FSK | 52 | MC-A | 0x555556 (24) | 72 / 96 | XOR b0…b8 (+CRC-16 for Q85) |
| `tpms_toyota` | Toyota Auris/Corolla (Pacific PMV-C210) | 433.92 | FSK | 52 | DMC | `01010101001111` | 72 | CRC-8(0x07, 0x80) + inverted pressure |
| `tpms_kia` | Kia Rio III (UB) 2011–17, some Hyundai | 433.92 | FSK | 50 | MC-B | 0xED71 (16) | 69 | 5-bit CRC |
| `tpms_elantra2012` | TRW GQ4-44T: Hyundai Elantra 2012, Genesis; Honda Civic | 433.92 EU / 315 US | FSK | 49 | MC-B | 0x7155 (16) | 64 | CRC-8(0x07, 0x00) |
| `tpms_bmw` | BMW Gen4/Gen5 (HUF/Beru, Continental, Schrader), Audi | 433.92 | FSK | 25 | MC-A | 0xAA59 (16) | 88 / 64 | CRC-8(0x2F, 0xAA) |
| `tpms_bmw_g3` | BMW Gen2/Gen3 | 433.92 | FSK | 52 | DMC | 0xCCCD (16) | 88 / 80 | CRC-16(0x1021, 0x0000) |
| `tpms_porsche` | Porsche 987 Boxster/Cayman | 433.92 | FSK | 52 | DMC | first 30 bits of 0xCCCCCCCA, or their inverse | 80 | CRC-16(0x1021, 0xFFFF) |
| `tpms_schrader` | Schrader (FCC MRXGG4) | 433.92 / 315 | OOK | 120 | ZB | decoded `0111` | 68 total | CRC-8(0x07, 0xF0) |
| `tpms_schrader_eg53ma4` | Schrader EG53MA4: Opel/Vauxhall, Saab, Chevrolet (GM 13348393, 13540600) | 433.92 EU / 315 US | OOK | 123 | ZB | 40-bit lead-in | 120 total | sum |
| `tpms_schrader_smd3ma4` | Subaru (SMD3MA4); Schrader 3039 Nissan/Infiniti/Renault Koleos; MRXNIS315G3 | 433.92 / 315 | OOK | 120 | MC-A | 0xF5555555E (36) | 38 | 2-bit sum |
| `tpms_schrader_mrxbc5a4` | BMW (Schrader MRXBC5A4 / MRXBMW433TX1) | 433.92 | OOK | 123 | ZB | decoded 0x7FFF | 61 total | 2-bit check |
| `tpms_jansite_solar` | Jansite Solar (aftermarket) | 433.92 | FSK | 51 | MC-A | decoded 0xDD33 | 88 | CRC-16(0x8005, 0x0000) |
| `tpms_truck` | unbranded truck "SolarTPMS" set of 6 | 433.92 | FSK | 52 | MC-A | 232 bits 0x55…56 | 76 | XOR |
| `tpms_airpuxem` | Airpuxem TYH11_EU6_ZQ (white-label Jansite, SNP739D chip) | 433.92 | FSK | 52 | MC-A | 0x…555556 | 84 | CRC-8(0x2F, 0xAA) |

Mainly US (315 MHz), brief entries in §5.21–5.25: Pacific PMV-107J (Toyota), TRW GQ4-70T (Chrysler), TRW PPA-GF33 (Honda), GM aftermarket, Mercedes Sprinter. Other aftermarket kits, brief entries in §5.26: AVE, Steelmate, EezTire/Carchet/TST-507, TyreGuard 400, SmarTire, Gear Hive, Sefis M3, Jansite TY588, and three that are identify-only.

Pulse-count gates (runs, inclusive) to start from: 52 µs MC families 80–420; DMC families 80–260; BMW Gen4/5 90–260; OOK Schrader 30–130; Jansite Solar and truck up to 1024.
The implementation uses wider gates: 60–420 for the 52 µs MC families, 40–260 for DMC, BMW Gen4/5 and the other mid-length families, 30–140 for OOK Schrader, 60–1024 for Jansite Solar and truck (`tpms.rs` `MC`, `MID`, `SHORT`, `LONG`). Each decoder's own sync and check still decide.

### 5. Sensors

#### 5.1 VDO "55…56" family: shared framing

`tpms_citroen`, `tpms_hyundai_vdo`, `tpms_renault`, `tpms_renault_0435r`, `tpms_ford`, `tpms_abarth124`, `tpms_truck`, `tpms_airpuxem` (and identify-only Jansite TY02S) all use this framing:

- 2-FSK at 433.92 MHz (±38 kHz carrier tolerance stated for VDO parts), T ≈ 52 µs (Hyundai's FCC test report says 42 µs, but 52 works in the reference), 9.6 kbit/s.
- Preamble: alternating line bits ending `…0101 0101 0110`, i.e. hex 55 55 55 56. Decoded with MC-A, that is fifteen 0s and a 1. The reference looks for the last 16 line bits (0x5556), or 24 or 32 of them where noted. **Data starts at the line bit right after the final `0110`**, MC-A.
- After the data: some sensors send a trailer (Citroën: `01111110`), and the invalid pair in it ends the Manchester run.
- Fewest line bits needed after the sync, per the reference: Citroën 178, Ford 144, Renault 160 (including room for the trailer).

#### 5.2 `tpms_citroen`: Citroën / Peugeot (VDO), and Jeep

Data: 10 bytes (80 bits; the reference decodes up to 88).

| Byte | Field |
|---|---|
| b0 | state (meaning unknown; **not** in the check) |
| b1–b4 | ID, 32 bits |
| b5 high nibble | flags (seen 0, 1, 6, 8, B, C, E; C ≈ 26 %) |
| b5 low nibble | repeat counter (0–3 within a burst) |
| b6 | pressure: × 1.364 kPa |
| b7 | temperature: − 50 °C |
| b8 | "maybe battery" (unknown) |
| b9 | check: XOR of b1…b9 = 0 |

Also reject b6 = 0 or b7 = 0. Output: `state`, `flags`, `repeat`, `pressure_kpa`, `temperature_c`, `maybe_battery`.

**Jeep:** a 2021 Jeep Grand Cherokee (Continental sensors) sends exactly this frame. The only difference is that pressure is **× 2.728 kPa** (twice Citroën's). Nothing in the frame tells them apart, and the reference keeps Jeep off by default. Report as Citroën and add `pressure_kpa_if_jeep` = b6 × 2.728. Do not try to guess which car it is.

**Worked example (synthetic):** data `20 1a 2b 3c 4d 01 a9 46 5c f2`: state 0x20, ID 0x1A2B3C4D, flags 0, repeat 1, pressure 169 × 1.364 = 230.5 kPa, temperature 70 − 50 = 20 °C, battery byte 0x5C, XOR b1…b9 = 0.
Full line bits with the 32-bit preamble and trailer (200 bits): `55 55 55 56 59 55 56 99 59 9a 5a a5 65 a6 55 56 99 96 65 69 66 a5 aa 59 7e`.

#### 5.3 `tpms_hyundai_vdo`: Hyundai / Kia (VDO TG1C)

The byte layout is the same as Citroën (§5.2): state, ID 32, flags/repeat, pressure, temperature, battery. Differences:
- Pressure × **1.375** kPa (raw / 5 = PSI). Temperature − 50 °C.
- Check: **CRC-8(poly 0x07, init 0xAA) over b0…b8 = b9**. Unlike Citroën, b0 is covered.
- The reference matches all 32 preamble line bits (0x55555556) and needs 80 decoded bits. State was seen as 0x20–0x23 and flags as 0. A burst holds about 10–11 identical frames, about every 64 s.

**Worked example (synthetic):** `20 1a 2b 3c 4d 01 a7 46 5c 2f`: ID 0x1A2B3C4D, repeat 1, pressure 167 × 1.375 = 229.6 kPa, 20 °C, CRC 0x2F.

#### 5.4 `tpms_renault`: Renault Clio / Captur / Zoe

Data: 9 bytes (72 bits).

| Bits | Field |
|---|---|
| b0 bits 7–2 | flags, 6 bits (seen 0x30, 0x32, 0x34, 0x36; the lowest bit is set for about 2 min after power-up) |
| b0 bits 1–0, b1 | pressure, 10 bits, × 0.75 kPa |
| b2 | temperature: − 30 °C |
| b3, b4, b5 | ID, 24 bits, **little-endian** (ID = b5·65536 + b4·256 + b3) |
| b6, b7 | unknown, little-endian 16 bits; often 0xFFFF; on a Zoe 2: 0x9409 steady, 0x8C09 pressure falling |
| b8 | CRC-8(0x07, 0x00) over b0…b7 |

**Worked example (synthetic):** `d1 33 32 3c 2b 1a ff ff 21`: flags 0x34, pressure 0x133 = 307 × 0.75 = 230.25 kPa, temperature 50 − 30 = 20 °C, ID 0x1A2B3C, CRC 0x21.

#### 5.5 `tpms_renault_0435r`: Renault 0435R (VDO)

Data: 9 bytes.

| Byte | Field |
|---|---|
| b0, b1, b2 | ID, 24 bits, little-endian (ID = b2·65536 + b1·256 + b0) |
| b3 | flags: seen only 0xC0, or 0xD0 after an LF wake-up |
| b4 | pressure: raw / 0.75 kPa (i.e. × 4/3 kPa) |
| b5 | temperature: − 50 °C |
| b6 | radial acceleration: × 5 m/s²; 255 = overflow (above about 93 km/h on 15″ wheels) |
| b7 | check byte (makes the XOR of b0…b8 zero) |
| b8 | measurement tick: bit 7 = counting, bits 6–0 = count (from 0, every 4.5 s). From the 30th on, the byte is 0 |

Check: XOR of b0…b8 = 0. Plausibility, as in the reference: if b8 ≠ 0, then bit 7 must be set and the count must be ≤ 30, otherwise reject. Output `acceleration_ms2`, `tick`.

**Worked example (synthetic):** `3c 2b 1a c0 ac 46 0c ae 85`: ID 0x1A2B3C, flags 0xC0, pressure 172 / 0.75 = 229.3 kPa, 20 °C, 60 m/s², tick 5.

#### 5.6 `tpms_ford`: Ford (VDO)

Data: 8 bytes. A transmission is usually sent 4 times, and the copies can differ slightly. Modes: moving; at rest (once after stopping, then every 6 h); learn (12 frames after an LF tool).

| Byte | Field |
|---|---|
| b0–b3 | ID, 32 bits |
| b4 | pressure low 8 bits; the 9th bit is b6 bit 5 (0x20). Pressure = 9-bit value × 0.25 PSI |
| b5 | if bit 7 = 0: temperature = (b5 & 0x7F) − 56 °C. If bit 7 = 1: not a temperature (no `temperature_c`) |
| b6 | flags: 0x40 moving, 0x20 pressure bit 8, 0x08 learn, 0x04 normal; bits 1–0 unknown (usually 01 or 10) |
| b7 | sum of b0…b6 mod 256 |

The bits b6 & 0x4C must be 0x08 (learn), 0x04 (at rest) or 0x44 (moving), and b6 & 0x90 must be 0. The reference rejects anything else, because the 8-bit sum alone lets too much noise through. Output `moving`, `learn`, `pressure_psi`.

**Worked example (synthetic):** `1a 2b 3c 4d 86 4c 46 e6`: ID 0x1A2B3C4D, pressure 134 × 0.25 = 33.5 PSI = 231.0 kPa, 76 − 56 = 20 °C, moving, sum 0xE6.

#### 5.7 `tpms_abarth124`: VDO TG1C (Abarth/Fiat 124 Spider, Mazda MX-5 ND) and Shenzhen EGQ Q85

The reference matches 24 preamble line bits (0x555556). It picks the model from the length of the line-bit row: about 150–210 line bits means TG1C (72 data bits), about 210–400 means Q85 (96 data bits). In our terms: if 96 good Manchester bits follow, try Q85 first, else TG1C.

| Byte | TG1C | Q85 |
|---|---|---|
| b0–b3 | ID, 32 bits | ID |
| b4 | unknown (high nibble changes with status, low nibble static) | same |
| b5 | pressure × 1.38 kPa | pressure × 3 kPa |
| b6 | temperature − 50 °C | temperature − 55 °C |
| b7 | status (high nibble static, low nibble changes) | same |
| b8 | check: XOR of b0…b8 = 0 | same |
| b9 | — | 0x40 (fixed) |
| b10, b11 | — | CRC-16(0x1021, 0xFFFF) ("CCITT-FALSE") over b0…b9, sent **low byte first** |

Plausibility, as in the reference: TG1C temperature must be in −50…125 °C, Q85 in −20…80 °C. TG1C has the same 9-byte length and XOR check as `tpms_renault_0435r` (§6).

**Worked examples (synthetic):** TG1C `1a 2b 3c 4d 20 a7 46 01 80`: ID 0x1A2B3C4D, pressure 167 × 1.38 = 230.5 kPa, 20 °C, status 0x01. Q85 `1a 2b 3c 4d 20 4d 4b 01 67 40 74 ba`: pressure 77 × 3 = 231 kPa, 75 − 55 = 20 °C, CRC 0xBA74.

#### 5.8 `tpms_toyota`: Toyota (Pacific Industrial PMV-C210)

- FSK, T = 52 µs, **DMC**, 9.6 kbit/s.
- Sync: line bits `01010101001111` (14). The start may be lost (§3.3); the reference matches the 11 line bits `10101001111`. Data cells start with the very next line bit. Because the sync ends on a mark, that bit is a gap, which is the change at the start of the first cell.
- 72 DMC cells (144 line bits), then a 3-bit trailer.

| Bits | Field |
|---|---|
| 0–31 | ID |
| 32 | status bit |
| 33–40 | pressure P: PSI = P × 0.25 − 7 (so 28 = 0 PSI) |
| 41–48 | temperature: − 40 °C |
| 49–55 | status, 7 bits (zero filler so far) |
| 56–63 | pressure again, inverted (must equal NOT P) |
| 64–71 | CRC-8(0x07, 0x80) over bits 0–63 |

`status` output = (bit 32 as 0x80) | bits 49–55.

**Worked example (synthetic):** data `1a 2b 3c 4d d0 1e 00 5f b0`: ID 0x1A2B3C4D, status 0x80, P = 160 → 33.0 PSI = 227.5 kPa, 60 − 40 = 20 °C, inverted copy 0x5F, CRC 0xB0.
Line bits, sync + 72 cells (158 bits): `55 3d 53 4a b4 b2 b3 2a d4 d3 2d 55 53 35 55 55 2c cc b2 a8` (the last byte holds 6 bits). The pattern `101010011110` is at line bit 3 and data starts at line bit 14.

#### 5.9 `tpms_kia`: Kia Rio III and some Hyundai

- FSK, T ≈ 50 µs, **MC-B**, about 10 kbit/s. The reference suggests sampling at 1 MS/s for a clean signal. A packet is 154 line bits. Sensors start sending at about 40 km/h (accelerometer), 4–6 packets per burst, twice a minute.
- Sync: line bits 0xED71 (16), not Manchester. Then 138 line bits = 69 data bits, MC-B.

| Bits | Field |
|---|---|
| 0–3 | unknown (0xF in all captures) |
| 4–11 | pressure: raw / 5 PSI |
| 12–19 | temperature: − 50 °C |
| 20–51 | ID, 32 bits |
| 52–63 | unknown, 12 bits, changes every packet (the reference reports only the low 8) |
| 64–68 | check: 5 bits |

Check, as the reference does it: CRC-8(0x07, 0x76) over bits 0–63 (8 bytes) must equal the 5 received bits followed by `000`. The reference's author still saw some impossible values with a "good" CRC (see open questions).

**Worked example (synthetic, meets the 3-zero-bit rule as well):** 69 bits `fa 54 61 a2 b3 c4 d0 07 f0` (last byte: 5 bits `11110`): unknown 0xF, pressure 165 / 5 = 33.0 PSI = 227.5 kPa, 70 − 50 = 20 °C, ID 0x1A2B3C4D, unknown 0x007, CRC-8 = 0xF0.

#### 5.10 `tpms_elantra2012`: TRW GQ4-44T (Hyundai Elantra 2012, Genesis, Honda Civic)

- FSK, T ≈ 49 µs, **MC-B**, about 10 kbit/s. Sold for the EU and US markets.
- Sync: line bits `0111 0001 0101 0101` (0x7155). The reference notes a de-sync lead-in of mark/gap pairs of about 104/44, 52/48 and 144/148 µs. 64 data bits follow.

| Byte | Field |
|---|---|
| b0 | pressure: raw + 60 = kPa |
| b1 | temperature: − 50 °C |
| b2–b5 | ID, 32 bits |
| b6 | flags: bit 2 storage mode, bit 1 battery low, bit 0 triggered (LF); seen C0–C3, C5, E1 |
| b7 | CRC-8(0x07, 0x00) over b0…b6 |

**Worked example (synthetic):** `aa 46 1a 2b 3c 4d c0 b4`: 170 + 60 = 230 kPa, 20 °C, ID 0x1A2B3C4D, battery OK, not triggered.

#### 5.11 `tpms_bmw`: BMW Gen4/Gen5 (HUF/Beru, Continental, Schrader/Sensata) and Audi

- FSK, **T = 25 µs**, MC-A, 20 kbit/s. Our FSK path's 6 µs glitch limit lets 25 µs half-bits through.
- Sync: line bits `1010 1010 0101 1001` (0xAA59), found anywhere. MC-A data follows directly.
- Length: 88 decoded bits = BMW (11 bytes). 64–87 bits = Audi pressure alert (8 bytes, sent on a sudden pressure change).

| Byte | BMW (11 bytes) | Audi alert (8 bytes) |
|---|---|---|
| b0 | brand: 0x00 Audi alert, 0x03 HUF Gen5/Beru, 0x23 Schrader/Sensata, 0x80 Continental, 0x88 Audi | same |
| b1–b4 | ID | ID |
| b5 | pressure × 2.45 kPa | same |
| b6 | temperature − 52 °C | same |
| b7 | F1: warning flags (battery, fast deflation…, not yet decoded) | CRC |
| b8 | F2: maybe a sequence number | — |
| b9 | F3: for brand 0x03, nominal (target) pressure × 2.45 kPa | — |
| b10 | CRC | — |

Check: CRC-8(0x2F, 0xAA) residual 0 over all bytes (10 data bytes + CRC for BMW, 7 + CRC for Audi). Output `brand`, `flags1..3`; `nominal_kpa` only for brand 0x03.

**Worked examples (ref sample, `tpms_bmw.c`):**
- Line bits {207} `555554b2aab4b2b552acb4d332accb32b552aaacd334d32ad334`. The sync is at line bit 15. Data: `03 23 e1 36 a1 4a 3e 01 6b 68 6b`: HUF, pressure 74 × 2.45 = 181.3 kPa, 62 − 52 = 10 °C, F1 0x01, F2 0x6B, nominal 104 × 2.45 = 254.8 kPa, CRC 0x6B.
- Second BMW frame: `03 23 e1 36 a1 34 3d 01 74 68 cf` (52 × 2.45 = 127.4 kPa, 9 °C).
- Audi alert `00 20 c0 74 57 36 4c 23`: 54 × 2.45 = 132.3 kPa, 76 − 52 = 24 °C. Line bits {167} `5555552caaaaacaad2aab532b3352b5532d32cccfe` decode to a third Audi frame, `00 20 c0 74 57 1f 4d 2a` (CRC also good).

#### 5.12 `tpms_bmw_g3`: BMW Gen2 / Gen3

- FSK, T = 52 µs, **DMC**, 9.6 kbit/s.
- Sync: line bits `1100 1100 1100 1101` (0xCCCD). DMC cells start right after.
- 88 cells = Gen3 (11 bytes). 80–87 cells = Gen2 (10 bytes). One useless trailing bit follows.

| Byte | Field |
|---|---|
| b0–b3 | ID, 32 bits |
| b4 | pressure: (raw − 43) × 2.5 kPa |
| b5 | temperature: − 40 °C |
| b6 | F1 (seen fixed at 0xF8 on Gen3; maybe a brand) |
| b7 | F2 (maybe battery, pressure warning) |
| b8 | F3, Gen3 only (seen 0x03) |
| last 2 bytes | CRC-16(0x1021, 0x0000), residual 0 over the whole frame |

**Worked examples (ref sample, `tpms_bmw_g3.c`):** Gen3 `1c 50 f1 75 85 45 f8 02 03 73 42`: ID 0x1C50F175, (133 − 43) × 2.5 = 225 kPa, 69 − 40 = 29 °C. Gen2 `78 34 a9 7e 90 3c 80 51 6a 6e`: (144 − 43) × 2.5 = 252.5 kPa, 20 °C. Also Gen2 `1e 2a e7 fe 89 3a f8 51 71 0d` and `78 34 a9 7e 93 40 80 51 5c db`.

#### 5.13 `tpms_porsche`: Porsche 987 Boxster / Cayman

- FSK, T = 52 µs, **DMC**.
- Preamble, 30 line bits: `110011001100110011001100110010` (0xCCCCCCCA without its last 2 bits) or its inverse `001100110011001100110011001101`. The reference matches the 20-bit tail `0011 0011 0011 0011 0010`. Its own raw samples are in the inverse polarity, so search both (§3.4). DMC data starts at the line bit right after the 30-bit preamble.
- 80 cells.

| Byte | Field |
|---|---|
| b0–b3 | ID |
| b4 | pressure: kPa = floor(raw × 5 / 2) − 100 (41 = 0 kPa was the lowest seen) |
| b5 | temperature: − 40 °C |
| b6–b7 | status, 16 bits (unknown) |
| b8–b9 | CRC-16(0x1021, 0xFFFF), residual 0 over b0…b9 |

**Worked example (ref sample, `tpms_porsche.c`):** line bits {193} `333333354ab32d334b2d4ab2cab54cb34cb2aab4cd552ccd8`. Data starts at line bit 30: `23 d7 ad 23 62 3b bb 02 f0 5f`: ID 0x23D7AD23, 98 → 145 kPa, 59 − 40 = 19 °C, status 0xBB02. Second sample {193} `333333354ab32d334b2d4ab2caaab34cb34d554aacd2b2cd8` → `23 d7 ad 23 60 3b bb 02 1d 37` (140 kPa).

#### 5.14 `tpms_schrader`: Schrader (FCC MRXGG4)

- OOK, T ≈ 120 µs, **ZB**, about 4.2 kbit/s. A frame ends at a gap longer than about 480 µs.
- Exactly 68 decoded bits, counting the implicit leading 0. Bits 0–3 are a sync nibble (0111 in the sample). Bits 4–67 are 8 bytes b0…b7.

| Bits of b0…b7 | Field |
|---|---|
| b0 high nibble | 0xF ("preamble") |
| b0 low nibble + b1 high nibble | flags, 8 bits |
| b1 low nibble, b2, b3, b4 | ID, 28 bits |
| b5 | pressure × 2.5 kPa (25 mbar steps, 0–6.375 bar) |
| b6 | temperature − 50 °C |
| b7 | CRC-8(0x07, 0xF0) over b0…b6 |

**Worked example (ref sample, `schraeder.c`):** 68 bits `7 f6 70 3a 38 b2 00 49 49`. Flags 0x67, ID 0x03A38B2, 0 kPa, 73 − 50 = 23 °C, CRC 0x49.

#### 5.15 `tpms_schrader_eg53ma4`: Schrader EG53MA4 (Opel, Vauxhall, Saab, Chevrolet)

- OOK, T ≈ 123 µs, **ZB**. A frame ends at a gap longer than about 300 µs.
- Exactly 120 decoded bits, counting the implicit leading 0. Bits 0–39 are lead-in (content not checked). Bits 40–119 are 10 bytes b0…b9.

| Byte | Field |
|---|---|
| b0–b3 | flags / status, 32 bits (meaning unknown; may include more ID bits) |
| b4–b6 | ID, 24 bits |
| b7 | pressure × 2.5 kPa |
| b8 | temperature in **°F** (no offset): °C = (°F − 32) × 5/9 |
| b9 | sum of b0…b8 mod 256 |

Reject frames where b1, b2, b4, b5, b7 and b8 are all zero.

**Worked example (synthetic):** b0…b9 `00 00 00 00 1a 2b 3c 5c 44 21`: ID 0x1A2B3C, 92 × 2.5 = 230 kPa, 68 °F = 20.0 °C, sum 0x21.

#### 5.16 `tpms_schrader_smd3ma4`: Schrader SMD3MA4 (Subaru), Schrader 3039 (Nissan, Infiniti, Renault Koleos), MRXNIS315G3

- OOK, **line-coded at T = 120 µs** (the reference slices fixed 120 µs line bits, then Manchester-decodes them). Data is **MC-A**.
- Preamble, 36 line bits: `1111 0101 0101 0101 0101 0101 0101 0101 1110` (0xF5555555E). The reference matches its last 16 (0x555E). Its last two line bits `10` are the **first** Manchester cell: a fixed 1.
- 38 data bits, starting with that fixed 1. The row should be between 94 and 119 line bits long.

| Bit | Field |
|---|---|
| 0 | fixed 1 |
| 1–3 | flags: 0 learn (LF wake, 9 frames), 3 sudden pressure change (7–8 frames), 5 wake-up (8 frames), 7 driving (8 frames) |
| 4–27 | ID, 24 bits |
| 28–35 | pressure raw (see below) |
| 36–37 | check |

Check: split the 38 bits into 19 two-bit numbers, add them, and the result mod 4 must be **1**. There is **no temperature**, and every Manchester cell must be valid (that is part of the check). Reject an all-zero frame.

**One wire format, three pressure scales.** The reference cannot tell the sensors apart, so it runs separate decoders that all accept the same frames: SMD3MA4: PSI = raw × 0.2. MRXNIS315G3 / Redi-Sensor SE10001HP(R): PSI = raw × 0.25. Its older `tpms_nissan` decoder (same frame, decoded without the fixed leading 1): PSI = raw / 4 − 3. Emit one decode with `pressure_psi_smd3ma4` and `pressure_psi_nis315g3`, and no `pressure_kpa`, unless the user picks the sensor type (see open questions).

**Worked example (ref sample, `schraeder.c`):** the 37 bits after the fixed 1 are `698e08eb48` ({37}): flags 3 (alarm), ID 0x4C7047, raw 90 → 18.0 PSI (SMD3MA4) / 22.5 PSI (NIS315G3), check bits 01. The two-bit sum mod 4 is 1. More ref samples that pass: `098e08eb88` (flags 0, raw 92), `099b56e028` (ID 0x4CDAB7, raw 1).

#### 5.17 `tpms_schrader_mrxbc5a4`: Schrader MRXBC5A4 / MRXBMW433TX1 (BMW)

- OOK, T ≈ 123 µs, **ZB**. A frame ends at a gap longer than about 800 µs.
- Exactly 61 decoded bits, counting the implicit leading 0. Bits 0–15 must be `0111 1111 1111 1111` (0x7FFF): wake bit, 13 sync bits, start bit. This fixed prefix is the main defence against noise.

| Decoded bits | Field |
|---|---|
| 16–18 | flags, 3 bits (2 = sleep acknowledge) |
| 19–42 | ID, 24 bits (reject 0 and 0xFFFFFF) |
| 43–51 | pressure, 9 bits, 1 kPa per step |
| 52–53 | check C1 C2 |
| 54–60 | temperature, 7 bits, − 50 °C (the reference's notes say 8 bits, but its decode uses 7) |

Check, as the reference does it: take the 35 bits 19–53 (ID, pressure and the check bits themselves). Let n = number of 1s among them, and e = number of 1s at even positions (0, 2, 4, … counted from bit 19). Then (e + 2n − 1) mod 4 must equal the 2-bit value C1C2. This rejects only 3 noise frames in 4, so also require pressure ≤ 450 kPa and temperature in −40…85 °C, as the reference does.

**Worked example (synthetic):** 61 bits `7f ff 03 45 67 8e 62 30` (last byte holds 5 bits): flags 0, ID 0x1A2B3C, pressure 230 kPa, C1C2 = 00, temperature 70 − 50 = 20 °C.

#### 5.18 `tpms_jansite_solar`: Jansite Solar (aftermarket)

- FSK, T ≈ 51 µs, **MC-A**. Three copies of the frame come close together.
- There is no separate sync in line bits. The decoded data starts with the sync word 0xDD33, whose MC-A line bits begin `1010 0110 1010 0110 0101 1010` (0xA6A65A). Search for that and decode from its first line bit.
- 88 decoded bits (11 bytes):

| Byte | Field |
|---|---|
| b0–b1 | 0xDD 0x33 (must match) |
| b2–b4 | ID, 24 bits |
| b5 | unknown ("flags"; battery bits not identified) |
| b6 | temperature − 55 °C |
| b7 | pressure × 1.6 kPa |
| b8 | unknown |
| b9–b10 | CRC-16(0x8005, 0x0000) ("BUYPASS") over b2…b8, high byte first |

**Worked example (synthetic):** `dd 33 1a 2b 3c 00 4b 90 00 bc bd`: ID 0x1A2B3C, 75 − 55 = 20 °C, 144 × 1.6 = 230.4 kPa, CRC 0xBCBD.

#### 5.19 `tpms_truck`: unbranded truck SolarTPMS (set of 6, with wheel position)

- FSK, T = 52 µs, MC-A. The preamble is 232 line bits of 0x55…56; data starts after the final `0110`.
- 76 decoded bits: a 4-bit state nibble (unknown, maybe sync; not in the check), then 9 bytes b0…b8, then sometimes a 4-bit tail.

| Byte | Field |
|---|---|
| b0–b3 | ID, 32 bits (reject an all-zero ID) |
| b4 | wheel position |
| b5 high nibble | flags: 0x8 unknown, 0x4 pressure alert, bits 1–0 battery (11 OK, 00 low) |
| b5 low nibble, b6 | pressure, 12 bits, kPa |
| b7 | temperature, °C (signed per the vendor range −127…127; the reference prints it unsigned) |
| b8 | check: XOR of b0…b8 = 0 |

**Worked example (ref sample, `tpms_truck.c`):** a 401-line-bit row (the hex in that file's comment). Decoded: state 0xA, then `05 81 b2 81 02 30 00 1e 9b`: ID 0x0581B281, wheel 2, battery OK, no alert, 0 kPa, 30 °C, XOR 0. Second sample: ID 0xC594AE14, wheel 5, 28 °C.

#### 5.20 `tpms_airpuxem`: Airpuxem TYH11_EU6_ZQ (likely a white-label Jansite; SENASIC SNP739D)

- FSK, T = 52 µs, MC-A after a preamble of 0x55…556 (the reference matches 24 bits). At least 84 decoded bits.
- Bits 0–3: 0x5 (must match). Then 10 bytes b0…b9:

| Byte | Field |
|---|---|
| b0–b3 | ID, 32 bits |
| b4 | bit 7 = pressure bit 8; bits 6–4 flags; bit 3 = pressure bit 9; bits 2–0 wheel position |
| b5 | pressure bits 7–0. Pressure kPa = 10-bit value − 100 |
| b6 | temperature, **signed** 8-bit, °C |
| b7 | battery × 0.02 V (a guess) |
| b8 | CRC-8(0x2F, 0xAA) over b0…b7 |
| b9 | copy of b8 (not checked by the reference) |

**Worked example (synthetic):** decoded nibbles `5 1a2b3c4d 81 4a 14 96 4b 4b`: ID 0x1A2B3C4D, position 1, pressure (256 + 74) − 100 = 230 kPa, 20 °C, 3.0 V, CRC 0x4B.

#### 5.21 `tpms_pmv107j`: Pacific PMV-107J (Toyota, **315 MHz**)

FSK, T = 100 µs, **DMC**, 5 kbit/s. Preamble line bits `1111110`. The reference matches `111110`; DMC starts right after it. 66 data bits are used (a 67th cell follows).

Bits: 0–27 ID (28 bits); 28 battery low; 29–30 repeat counter (1, 2, 3); 31 unknown (must be 0 for the car to accept it); 32 rapid pressure change; 33 self-test failed; 34–41 pressure P: kPa = (P − 40) × 2.48; 42–49 NOT P (must match); 50–57 temperature − 40 °C; 58–65 CRC-8(0x13, 0x00), computed over six 0 bits followed by data bits 0–57 (8 bytes).

**Synthetic:** 66 bits `a1 b2 c3 d2 21 1e cf 23 c0` (last byte holds 2 bits): ID 0xA1B2C3D, counter 1, P = 132 → 228.2 kPa, 20 °C, CRC 0x8F.

#### 5.22 `tpms_trw`: TRW GQ4-70T (Chrysler 2014–2022, US)

Two variants of the same frame, OOK and FSK, both **ZB**, T = 52 µs, at most 98 decoded bits. Decoded preamble 0x7FFF (FSK) or 0x0001 (OOK), then 11 bytes: b0 mode/model (0x5C, 0x5D, 0x5E; always 0x5C on clone sensors); b1–b4 ID; b5 high nibble flags (0x6 pressure drop, 0x9 pressure rise (OEM) or drop (clone), 0xB/0xC alternate while moving), low nibble sequence number; b6 pressure × 0.4 PSI; b7 temperature − 50 °C; b8 motion (0x0E parked); b9 CRC-8(0x07, 0x00) over b0…b8; b10 high nibble 4 = OEM, 0 = clone.
**Ref sample (`tpms_trw.c`):** FSK `5c 3e 52 85 2e 62 53 4b 0e 68 4`: flags 6, sequence 2, 33.2 PSI, 25 °C, parked. OOK `5c 3e 52 85 2e 61 53 4b 0e 52 4`.

#### 5.23 `tpms_honda`: Honda TRW PPA-GF33 (FCC GQ4-36T, US)

FSK, T ≈ 50 µs, **MC-B**. A fixed 23-line-bit marker `1101 1010 1110 0011 0101 010` (it ends on an invalid pair on purpose), then 128 line bits = 8 bytes: b0 pressure × 0.2 PSI; b1 temperature − 50 °C; b2–b5 ID; b6 flags (0xE1 parked); b7 CRC-8(0x07, 0x00) over b0…b6. The reference rejects 0 < b0 < 50 so that it does not overlap with Elantra2012 frames.
**Synthetic:** `a5 46 1a 2b 3c 4d e1 aa` (33.0 PSI, 20 °C).

#### 5.24 `tpms_gm`: GM aftermarket (US, 315 MHz)

OOK, **ZB**, T ≈ 120 µs, exactly 130 decoded bits. b0–b5 (48 bits) all zero; b6–b7 flags (battery low = flags bit 5; learn mode when flags bits 8, 1 and 0 are all 0); b8–b12 ID (40 bits); b13 pressure × 2.75 kPa; b14 temperature − 60 °C; b15 = sum of b6…b14 mod 256; 2 trailing bits. Reject all-zero.
**Ref sample (`tpms_gm.c`):** `0000000000004c90007849176600536d0` → flags 0x4C90, 0 kPa, 23 °C, sum 0x6D.

#### 5.25 `tpms_mercedes`: Mercedes-Benz Sprinter (2025, US market; band not stated)

FSK, **ZB**, T = 25 µs. Decoded preamble 12 bits 0x002 (another polarity was reported as 0xFF2), then 10 bytes: b0 state (0x83 stationary, 0xA3 moving; reject other values); b1–b4 ID; b5 pressure: PSI = raw / 2.75; b6 temperature − 51 °C; b7 bits 4–0 counter, bits 7–5 flags; b8 status (seen 0x6B, 0xE9, 0xEA); b9 CRC-8(0x2F, 0xAA) over b0…b8.
**Synthetic:** `83 1a 2b 3c 4d a5 47 05 6b 37` (60.0 PSI = 413.7 kPa, 20 °C, counter 5).

#### 5.26 Aftermarket kits (433.92 MHz unless noted), brief

- **`tpms_ave`** (AVE): FSK, T = 100 µs, line sync 0xCCCCCCCD (32), then **DMC**, 8 bytes. b0–b3 ID; b4 pressure raw; b5 temperature − 50 °C; b6 bits 7–6 mode, bits 5–3 battery (7 low, 6 not full, anything else full), bits 2–0 flags; b7 = CRC-8(0x31, 0xFF) over b0…b6. Pressure kPa = (raw − offset) × ratio, where mode 0: ratio 2.352, offset 47; mode 1: 2.352, 0; mode 2: 5.491, 18.2; mode 3: 5.491, 0. *Synthetic:* `1a 2b 3c 4d 62 46 40 ee` (mode 1, 230.5 kPa, 20 °C).
- **`tpms_steelmate`** (Steelmate TP-S15, R-Lake): FSK, **ZB**, T = 50 µs. The row is 72, 73, 208 or 209 decoded bits. Find decoded 0x00007F, then invert every bit and **reverse the bit order within each byte**, giving b0…b8. b2 = 0x01; b3–b4 ID (16 bits); b5 pressure × 3.125 kPa; b6 temperature − 50 °C; b7 battery: mV = 3900 − 10 × value (0xFF = fast-leak alarm, 0xFE = slow leak); b8 = sum of b2…b7 mod 256. *Ref sample:* before translation `00 00 7f 3c f0 d7 ad 8e fa` → `.. .. 01 c3 f0 14 4a 8e a0`: ID 0xC3F0, 62.5 kPa, 24 °C, 2480 mV.
- **`tpms_eezrv`** (EezTire E618, Carchet, TST-507): OOK, line-coded at T = 50 µs, **MC-B** over the whole row. It must decode to exactly 80 bits: 0x0000, check byte C, then b0…b6. b0–b2 ID, 24-bit little-endian; b3 pressure low 8 bits (bit 8 = b6 bit 0), × 2.5 kPa; b4 temperature − 50 °C; b5 flags (0x80 battery low, 0x20 inflating, 0x10 fast leak; low nibble must be 0); b6 must have (b6 & 0xDE) = 0. Check: s = sum of b0…b6. If s > 255, set bit 7 of s. Then the low 8 bits of s must equal C. Reject frames that look like iMars (§6). *Ref sample:* `0000 8b 0d 17 7e 8f 4a 10 00` → ID 0x7E170D, 357.5 kPa, 24 °C, fast leak.
- **`tpms_tyreguard400`** (Davies Craig TyreGuard 400, 434.1 MHz): OOK, **ZB**, T = 100 µs. 88 decoded bits starting **at** the 28-bit sync 0xFD5FD5F: b0…b10. ID = bits 28–55; b7 pressure low 8 bits, with b9 bits 6–4 as bits 10–8 (value in kPa as the reference prints it, though its notes say PSI); b8 temperature − 40 °C; b9 bit 3 leak acknowledge, bits 1–0 leak / pairing request (11 = pairing); b10 = CRC-8(0x31, 0xDD), residual 0 over b0…b10.
- **`tpms_smartire`** (SmarTire Vantage, Aston Martin DB9, 2005–2011; band not stated): OOK, line-coded at T = 167 µs, line sync 0x32B4, then **DMC** 6 bytes (the last bit is often missing). b0 value − 40; b1 bits 7–6 message type (0 = pressure: value × 2.5 kPa; 1 = temperature: value °C); b1 bits 5–0, b2, b3 ID (22 bits); b4 bit 7 quick inflate, other bits unknown; CRC-7(0x45, 0x6F), residual 0 over the 6 bytes. A pressure frame and a temperature frame alternate, 5 times each. *Ref sample:* `28 3f ff ff 00 fa` (pressure 0 kPa).
- **`tpms_gear_hive`** (Gear Hive / unbranded, CMT2220LY receiver): OOK, **ZB**, T = 120 µs. Decoded sync 0x2594, then 9 raw bytes r0…r8, de-whitened as p0 = r0 XOR 0x94 and pi = ri XOR r(i−1). Counter = (p1 high nibble, p0) 12 bits; class = p1 low nibble; ID = p2…p4; pressure kPa = ((p5 − ((80 + class × 64) mod 256)) mod 256) × 6.25; temperature °C = 21 + 4 × (p6 & 3) + (p7 >> 6); require (p6 & 0x3C) = 0x20 and (p7 & 0x3F) = 0x35; p8 unknown. There is no CRC.
- **`tpms_sefis_m3`** (Sefis M3, Careud, Sykik SRTP300; Infineon SP400): FSK, T = 52 µs. Line sync 0x669996A6 (32), then **MC-A**, 9 bytes. In MC-A terms the sync decodes to 0x5A9D. b7–b8 = CRC-16(0x1021, 0x0000) over b0…b6, high byte first. Pressure page = 0, 1, 2, 3 for b4 >> 5 = 7, 4, 5, 2 (other values: no pressure); code = page·8192 + (b4 & 0x1F)·256 + b5; kPa = (code − 3584) / 102.4, floored at 0. Temperature = 14 + ((b2 + b5) mod 256 & 0x0F) °C. **No ID field** has been identified: report no `id`.
- **`tpms_jansite_ty588`** (Jansite TY588-EU2): FSK, T = 51 µs. Line preamble 44 bits 0x99AA5A6A9AA, then **MC-B**, 8 bytes. Require b7 = b0, (b3 + b4) mod 256 = 0x30, and b0 low nibble = b1 low nibble. Temperature = (b2 + b5) mod 256 − 139 °C; pressure = ((b5 + b6) mod 256 − 90) × 2.5 kPa (reject below 0, or temperature outside −40…120). **No stable ID** is known (b0/b5 look like a rolling value): report no `id`.
- **Identify only** (no usable check or no field decode; list them in `identify`, do not decode): **Jansite TY02S** (`tpms_jansite`; VDO-family framing, 7 bytes: ID 28 bits, status 4, pressure (× 1.7 kPa as the reference prints it), temperature − 50, then a check of unknown algorithm; the reference keeps it off by default). **iMars T240** and **Jansite TY-468-eu2 / KKMOON** (SP372 chip; OOK, line-coded at T = 50 µs, line preamble 0xAAAAAAAA, then 8 bytes MC-A with b7 = b0, matching low nibbles in b0/b1, and a per-unit constant (b3 + b4) mod 256 plus per-unit offsets for pressure and temperature).

### 6. Overlaps and decode order

- **Citroën vs Jeep:** identical frames; see §5.2.
- **Citroën vs Hyundai VDO:** same preamble and 10-byte length. Try Hyundai first (its CRC covers b0), then Citroën (XOR, b0 not covered). A frame that passes the Hyundai CRC is Hyundai.
- **Renault 0435R vs TG1C (Abarth):** same preamble, 9 bytes, same XOR check. The 0435R needs b3 ∈ {0xC0, 0xD0} and the tick rule. TG1C needs its temperature range. If both pass, report 0435R when b3 is 0xC0/0xD0, else TG1C.
- **Renault (CRC) vs the two above:** try the CRC first.
- **SMD3MA4 / NIS315G3 / Nissan:** one frame, three scales (§5.16). Emit a single decode.
- **Honda vs Elantra2012:** different syncs. The Honda pressure rule (§5.23) is a second guard.
- **EezTire vs iMars/TY468:** same modulation and 80 bits. Reject EezTire when the inverted check and data bytes have b7 = b0 and matching low nibbles in b0/b1.
- Order: CRC-checked entries first, then XOR/sum ones, then 2-bit-check ones (SMD3MA4, MRXBC5A4) with their extra plausibility rules.

### 7. Output

`Decoded { protocol: <name from §4/§5>, id: <keyed hash, §1>, channel: None, cmd: None, values }` with `pressure_kpa` (or the per-scale keys of §5.16), `temperature_c` (left out when the frame has none or marks it invalid), `battery_low` when the frame has such a bit, and the per-sensor flags named above. Leave out `pressure_kpa` for SmarTire temperature frames, and `temperature_c` for pressure frames.

## Test vectors

All are in the sections above; collected here so tests can be written from this list. "ref" = payload from the rtl_433 file comment named; "syn" = synthetic. Test the decoders at the pulse level: build line bits from the payload by the coding rules in §2, then turn the line bits into mark/gap run lengths at the nominal T, ending with a 7000 µs closing gap. `fsk.rs`'s test helper `pulses` shows the pattern.

| Protocol | Kind | Decoded payload (hex) | Expect |
|---|---|---|---|
| tpms_citroen | syn | 20 1a 2b 3c 4d 01 a9 46 5c f2 (line bits in §5.2) | 230.5 kPa, 20 °C |
| tpms_hyundai_vdo | syn | 20 1a 2b 3c 4d 01 a7 46 5c 2f | 229.6 kPa, 20 °C |
| tpms_renault | syn | d1 33 32 3c 2b 1a ff ff 21 | 230.25 kPa, 20 °C, ID 0x1A2B3C |
| tpms_renault_0435r | syn | 3c 2b 1a c0 ac 46 0c ae 85 | 229.3 kPa, 20 °C, 60 m/s², tick 5 |
| tpms_ford | syn | 1a 2b 3c 4d 86 4c 46 e6 | 33.5 PSI, 20 °C, moving |
| tpms_abarth124 TG1C | syn | 1a 2b 3c 4d 20 a7 46 01 80 | 230.5 kPa, 20 °C |
| tpms_abarth124 Q85 | syn | 1a 2b 3c 4d 20 4d 4b 01 67 40 74 ba | 231 kPa, 20 °C |
| tpms_toyota | syn | 1a 2b 3c 4d d0 1e 00 5f b0 (line bits in §5.8) | 33.0 PSI, 20 °C |
| tpms_kia | syn | {69} fa 54 61 a2 b3 c4 d0 07 f0 | 33.0 PSI, 20 °C |
| tpms_elantra2012 | syn | aa 46 1a 2b 3c 4d c0 b4 | 230 kPa, 20 °C |
| tpms_bmw | ref | line {207} 555554b2…2ad334 → 03 23 e1 36 a1 4a 3e 01 6b 68 6b | 181.3 kPa, 10 °C |
| tpms_bmw (Audi) | ref | 00 20 c0 74 57 36 4c 23 | 132.3 kPa, 24 °C |
| tpms_bmw_g3 | ref | 1c 50 f1 75 85 45 f8 02 03 73 42 | 225 kPa, 29 °C |
| tpms_bmw_g3 Gen2 | ref | 78 34 a9 7e 90 3c 80 51 6a 6e | 252.5 kPa, 20 °C |
| tpms_porsche | ref | line {193} 333333354ab3…2ccd8 → 23 d7 ad 23 62 3b bb 02 f0 5f | 145 kPa, 19 °C |
| tpms_schrader | ref | {68} 7 f6 70 3a 38 b2 00 49 49 | 0 kPa, 23 °C |
| tpms_schrader_eg53ma4 | syn | (40 lead-in bits) 00 00 00 00 1a 2b 3c 5c 44 21 | 230 kPa, 68 °F |
| tpms_schrader_smd3ma4 | ref | 1 + {37} 698e08eb48 | raw 90, flags 3 |
| tpms_schrader_mrxbc5a4 | syn | {61} 7f ff 03 45 67 8e 62 30 | 230 kPa, 20 °C |
| tpms_jansite_solar | syn | dd 33 1a 2b 3c 00 4b 90 00 bc bd | 230.4 kPa, 20 °C |
| tpms_truck | ref | a + 05 81 b2 81 02 30 00 1e 9b | 0 kPa, 30 °C, wheel 2 |
| tpms_airpuxem | syn | 5 1a2b3c4d 81 4a 14 96 4b 4b | 230 kPa, 20 °C |
| tpms_pmv107j | syn | {66} a1 b2 c3 d2 21 1e cf 23 c0 | 228.2 kPa, 20 °C |
| tpms_trw | ref | 5c 3e 52 85 2e 62 53 4b 0e 68 4 | 33.2 PSI, 25 °C |
| tpms_honda | syn | a5 46 1a 2b 3c 4d e1 aa | 33.0 PSI, 20 °C |
| tpms_gm | ref | {130} 0000000000004c90007849176600536d0 | 0 kPa, 23 °C |
| tpms_mercedes | syn | 83 1a 2b 3c 4d a5 47 05 6b 37 | 60.0 PSI, 20 °C |
| tpms_ave | syn | 1a 2b 3c 4d 62 46 40 ee | 230.5 kPa, 20 °C |
| tpms_steelmate | ref | 00 00 7f 3c f0 d7 ad 8e fa (before translation) | 62.5 kPa, 24 °C |
| tpms_eezrv | ref | 0000 8b 0d177e 8f 4a 10 00 | 357.5 kPa, 24 °C |
| tpms_smartire | ref | 28 3f ff ff 00 fa | 0 kPa |

Negative tests for each decoder: flip one data bit (the check must fail), break one Manchester cell (decode must stop), and feed noise (`fsk.rs`'s `noise_is_not_a_frame` generator) → `None`. Privacy test: `Decoded.id` for the same raw ID is equal within one receiver instance, differs between two instances, and contains no substring of the raw ID's hex.

## Open questions

1. **FSK polarity.** Do our front end and the reference really agree that the higher tone is the mark on every supported radio (RTL-SDR, HackRF, MSi2500, with and without spectral inversion)? Check with one real capture per family. Until then, use the both-polarity search of §3.4.
   Still open: the both-polarity search is implemented and tested (`inverted_fsk_polarity_decodes`); no real capture yet.
2. **Kia check.** The reference requires the low 3 bits of the computed CRC-8 to be zero, which would reject 7 out of 8 honest frames unless the check is really something else (for example a 5-bit CRC). Compare only the 5 sent bits, or follow the reference? A real capture decides this. The synthetic vector satisfies both.
   Still open: `tpms.rs` `kia` uses the stricter rule (5 sent bits followed by `000`). A real capture still decides.
3. **MRXBC5A4 check.** The reference's notes and its sample table disagree with its own decode about which 35 bits the check covers (the table changes the first 3 bits, which look like flags, and the check changes with them; the code leaves the flags out). §5.17 follows the code. Check against a capture.
   Still open: `tpms.rs` `schrader_mrxbc5a4` follows §5.17 (bits 19–53) with the pressure and temperature limits.
4. **SMD3MA4 / NIS315G3 / Nissan scale.** It cannot be told from the air. Should the user choose a sensor type per session (and then RustSDR shows one `pressure_kpa`), or keep showing both values?
   Still open: the decoder shows both values (`pressure_psi_smd3ma4`, `pressure_psi_nis315g3`) and no `pressure_kpa`; there is no per-session choice.
5. **Bands.** The reference rarely says which band a decoder applies to. The bands in §4 come from the vehicle and market notes (FCC IDs mean US 315 MHz parts, but EU versions of the same sensor usually use 433.92). Mercedes Sprinter, SmarTire and the Schrader motorcycle RDC3 (left out here: OOK, ZB, T = 122 µs, decoded preamble `0111111111111`, 56 bits: 6 ones, ID 24, pressure 10 bits × 0.5 kPa, temperature − 50 °C, CRC-8(0x07, 0xE0) residual 0; ref samples `fd420b3ddc5352`, `fd420b3dd95313`) are unknown. Should the ISM plugin also tune 315 MHz for these?
6. **Unknown fields** that might hold battery or alarm bits: Citroën b8 and flags, Hyundai b0/b8, Renault b6–b7, BMW F1–F3, Porsche status, Jansite Solar b5/b8. Field meanings are best guesses in the reference too.
7. **Truck temperature sign** (§5.19): signed or unsigned?
   Still open: the decoder reads it as signed (a `shortcut:` in `tpms.rs`); a capture should confirm.
8. **Undecoded bursts.** `ism_raw` events (with `fsk::analyse`'s hex) can carry the frames of TPMS sensors that have no decoder, IDs included. Should bursts that match a TPMS sync (§4) but fail the check be dropped instead of reported raw?
   Still open: such bursts are not dropped. `ism_raw` events are sent only when the channel's `raw_events` setting is on.
9. **Hash width.** 24 bits as for DECT; a busy car park will have hundreds of sensors, so collisions are rare but possible. Is 24 bits enough?
   Still open: the implementation uses 24 bits (`hide_id`, checked by `id_hash_is_per_receiver`).
10. No black-box captures exist yet. The rtl_433_tests repository (https://github.com/merbanan/rtl_433_tests) holds IQ captures with expected JSON output for most of these sensors. Running them through the reference and our decoder would be black-box observation, allowed by the provenance rules. Not done for this spec.
