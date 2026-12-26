# Spec: radiosondes other than the Vaisala RS41 (Graw DFM, Meteomodem M10/M20, Vaisala RS92, InterMet iMet-4/iMet-54)

- **Spec author:** a spec author (clean room). **Must not implement this spec.** The implementer reads only this
  file, `plugins/channels/sonde/src/lib.rs` (our own RS41 decoder) and `docs/decoders/sonde.md`.
- **Sources** (rows in `KNOWLEDGE.md` § Provenance, "Radiosondes other than RS41"):
  - zilog80's `RS` decoders, https://github.com/rs1729/RS @ a696210 (GPL-3.0), read for **facts only**:
    `demod/mod/dfm09mod.c`, `m10mod.c`, `m10m20mod.c`, `mXXmod.c` (skimmed), `rs92mod.c`, `imet54mod.c`,
    `bch_ecc_mod.c` (Reed-Solomon parameters only), `imet/imet4iq.c`; field notes `dfm/README.md`, `dfm/dfm06.txt`,
    `m10/README.md`, `rs92/rs92.txt`, `rs92/README.md`, `imet/imet54.txt`, `imet/imet1ab.txt`.
  - InterMet "Appendix A – Binary Radiosonde Packet Definition" (`imet/imet1rs-binary.pdf` in the same repo; an
    InterMet document, not GPL code): iMet packet layouts.
  - radiosonde_auto_rx `auto_rx/autorx/sonde_specific.py` (GPL-3.0), facts only: the iMet ID rule and the DFM
    subtype table.
  - Worked examples were built by the spec author with a scratch script written from this spec (not committed).
    They are self-consistent, **not** checked against the reference programs or an off-air capture.

Nothing below is copied from those programs. Byte offsets are hex, counted from the first byte of the frame as
defined for each type. "BE" = big-endian, "LE" = little-endian, "i16" = signed 16-bit two's complement, "u24" =
unsigned 24-bit, "f32" = IEEE-754 single.

## Implementation status
- **Implemented in:** `plugins/channels/sonde/src/` (`dfm.rs`, `m10.rs` for M10 and M20, `rs92.rs`, `imet4.rs`,
  `imet54.rs`; shared front end, slicer, plausibility check and the RS41 in `lib.rs`; the track check in
  `track.rs`; RS92 position in `gps.rs`).
  Meisei, SRS-C50, MRZ and Horus are in the same folder but not in this spec. The LMS6, CF-06, MTS01 and
  WxR-301D (`lms6.rs`, `cf06.rs`, `mts01.rs`, `wxr.rs`) are ported from xng (MIT, see `THIRD_PARTY.md`); §9-§12
  sum them up; GTH3, PS-B3 and RD41 (`gth3.rs`, `psb3.rs`, `rd41.rs`, from ra-firmware) are in §13-§15. CRC-16 (poly 0x1021) is the
  shared `sdr_dsp::crc::crc16` (`crates/sdr-dsp/src/crc.rs`), used for the RS41, RS92 (init 0xFFFF) and iMet-4
  (init 0x1D0F).
- **Done:** §0.1 `model` field (RS41 included) and the plausibility drop; §1 DFM frame, Hamming, DAT/CONF, serial,
  model hint; §2-§3 M10 (0x9F/0x8F and Gtop 0xAF) and M20 with the 16-bit checksum; §4 RS92 serial and frame
  number from the CRC-checked config block; §5 iMet-4 packets, CRC, derived ID, PTU; §6 iMet-54 with its
  humidity correction; `docs/decoders/sonde.md` and the channel name (§8).
- **PTU and battery** (§1.6 / §2.4 / §3.2): ported from rs1729/RS (GPL-3.0, listed in `THIRD_PARTY.md`), not
  taken from this spec: DFM temperature, battery and the serial channel rule; M10 temperature, humidity and
  battery; M20 temperature, humidity, pressure (where fitted) and battery.
- **RS92 position** (Open question 4): `gps.rs` solves the raw pseudoranges with a SEM almanac or RINEX broadcast
  ephemerides the user downloads.
- **Not implemented:** §4 RS92 PTU; §4.4 RS92 Reed-Solomon (the shared
  `sdr_dsp::rs` uses the same field and roots, and the RS41 uses it, but the RS92 does not); §8 ageing of
  per-sonde state after ~60 s.
- **Tests:** `dfm.rs`: `worked_example_frame`, `worked_example_event`, `hamming_corrects_one_drops_two`,
  `counter_jump_drops_the_second`, `temperature_battery_and_serial_channel`; `m10.rs`: `checksum_check_values`,
  `m10_worked_example`, `m20_worked_example`, `m10_ptu`, `m20_ptu`, `gtop_layout`; `rs92.rs`: `worked_example`,
  `sync_chips_match_the_spec`, `real_frame_position`, `almanac_and_ephemeris_settings`; `imet4.rs`: `crc_check_value`,
  `worked_example`, `id_rule`; `imet54.rs`: `interleave_vector`, `worked_example`; each type also has
  `decodes_off_air_through_the_plugin` (synthetic FM IQ through the plugin); `lib.rs`: `implausible_fix_dropped`.
- **Deviations from this spec:** M10 and M20 share one slicer at 9608 chips/s instead of 9616 and 9600.
- **`shortcut:` limits in the code:** `dfm.rs`: altitude is reported as sent (ellipsoid in mode 2, MSL in modes
  3/4). `imet4.rs`: 0.000 MHz goes into the ID hash when
  the app gives no tuned frequency; altitude reported as sent.

## 0. Scope, priority, what to build

Priority for Europe (most heard first): **DFM-09/DFM-17 (Germany, Czechia, Netherlands, …) > M10 / M20 (France,
Belgium, Italy, Spain, …) > iMet-4 (some military and research launches) > RS92 (now rare) > iMet-54 (rare in
Europe)**. DFM-06 is old but uses the same frames as the DFM-09.

All types share the RS41 front end in `lib.rs`: tune (NCO), decimate, channel low-pass, FM discriminator, DC block,
then a symbol slicer. Only the symbol rate, channel bandwidth and line coding differ:

| Type | On air | Symbol (chip) rate | Data rate | Channel low-pass (one-sided) | Frame | Frames |
|---|---|---|---|---|---|---|
| DFM-06/09/17 | 2-FSK, Manchester | 2500 /s | 1250 bit/s | ~6 kHz (dev. ≈ ±3 kHz) | 280 bits | back-to-back, ~4.5/s |
| M10 | 2-FSK (GFSK), biphase-mark | ~9616 /s | ~4808 bit/s | ~12 kHz (dev. ≈ ±5.8 kHz) | 101 bytes (+aux) | 1/s |
| M20 | as M10 | 9600 /s | 4800 bit/s | ~12 kHz | 70 bytes | 1/s |
| RS92-SGP | GFSK, Manchester, async 8N1 | 4800 /s | 2400 bit/s | ~4 kHz (dev. ≈ ±2.4 kHz) | 240 bytes | 1/s |
| iMet-4 / iMet-1-RS | FM carrier with Bell 202 AFSK audio | 1200 baud audio | 1200 bit/s, async 8N1 | ~10 kHz | packets | 1 set/s |
| iMet-54 | GFSK, async 8N1 | 4800 /s | 4800 bit/s | ~4 kHz | 108 data bytes | 1/s |

Polarity: an SDR's FM discriminator may deliver either sign. Every sync search below must accept the pattern **and
its complement**; on a complement match, invert all following chips/bits of that frame (the RS41 decoder already
does this).

Practical approach: run one slicer per type in parallel on the shared discriminator output (they are cheap), or
pick by a sync hit. M10/M20 need ≥ 5 samples per chip, so the internal rate should be ≥ ~48 kS/s (96 kS/s is
comfortable); use the wider channel filter for M10/M20/iMet-4, the narrow one otherwise. How to share the front end
is the implementer's choice.

### 0.1 Event shape

Emit the same `sonde` event as the RS41 (`Telemetry` in `lib.rs`), with **one new field**:

| Field | Meaning for the new types |
|---|---|
| `model` (new, string) | `"RS41"` (set it in the existing decoder too), `"DFM-06"`, `"DFM-09"`, `"DFM-17"`, `"DFM"` (unknown subtype), `"PS-15"`, `"M10"`, `"M20"`, `"RS92"`, `"iMet-4"`, `"iMet-54"` |
| `serial` | The serial as printed on the sonde (rules per type). Key balloons by (`model`, `serial`): bare DFM serials are plain numbers and could clash with other types. |
| `frame` | Per type, see each section (always increases by about 1 per second). |
| `lat`, `lon` | Degrees, WGS84. |
| `alt_m` | Metres. The reference differs per type (ellipsoid or mean sea level); see each section and Open question 6. |
| `speed_ms`, `climb_ms` | Horizontal ground speed and vertical rate (up positive), m/s. `None` if the type sends no velocity. |
| `sats`, `battery_v`, `temperature_c`, `humidity_pct`, `pressure_hpa` | When sent and simple (see each section), else `None`. |

**Minimal decoder** (what every type must output, PTU or not): `model`, `serial`, `frame`, `lat`, `lon`, `alt_m`,
and `speed_ms`/`climb_ms` where the type sends velocity. Exception: the RS92, which sends no position (§4).

Only emit an event when the frame (or the DFM second, §1.7) passed its integrity check (CRC, checksum, or the
Hamming rule for types without one) **and** the serial is known (as the RS41 does). Drop fixes that fail plausibility:
|lat| ≤ 90, |lon| ≤ 180, −500 m < alt < 60 000 m, speed < 300 m/s, |climb| < 200 m/s, and lat = lon = 0 means no fix.

Track check (every type, the RS41 included; `track.rs`): a fix must lie within speed × 2 × dt + 500 m horizontally
and ascent × 2 × dt + 150 m vertically of the same sonde's last accepted fix, the speeds taken from that accepted
fix with floors of 10 and 8 m/s (100 and 60 m/s when it had no velocity); otherwise the fix is dropped and the rest
of the frame kept. A rejected fix never becomes the reference, three rejects that agree with each other do, and a
sonde silent for 6 h is forgotten. A new M10/M20 serial must read `YMM-P-SNNNN` with a month of 01–12 and be heard
twice within 60 s before it is reported.

Frame time: `extra.time_utc` HH:MM:SS, plus `extra.date_utc` YYYY-MM-DD where the sonde sends a date or GPS
week. GPS-time types (RS41 block 0x7C, M20, RS92, LMS6) subtract 18 leap seconds; the M10 Trimble subtracts the leap
seconds it sends at 0x1F; the DFM, M10 Gtop, iMet, MRZ-H1, SRS-C50, Meisei, Horus, CF-06, MTS01, WxR-301D and PS-B3 are
taken as UTC. The RS92's
week comes from the receiver's clock, so it is only stamped once a fix is solved. Meisei (frame kind = high byte of
value 7, 0x30 the GPS frame): the iMS-100's GPS frame has milliseconds into the minute (value 10, big-endian),
hour and minute bytes (11) and the date as decimal DD·1000 + MM·10 + the year's last digit (12), the decade from
the receiver's clock; the RS-11G's time is in its 0x31 frame (milliseconds little-endian, then hour and minute) and
its date in the next GPS frame (year byte + 0x700 at value 22's low byte, month and day in 23), stamped only when
that frame directly follows, with the half second between them added.

Every frame also carries `freq_mhz`, the `freq_hz` setting to the kHz (the app sends its dial at start and on
every retune), and `snr_db`: the wide (±12 kHz) channel's SNR from the envelope's second and fourth moments
(M2M4, as FSK keeps the envelope constant) in 50 ms blocks, the best of the last second's 20.

A frame without its own time takes the sonde's last timed frame plus the frame difference times the period
learned from its timed frames (at least 10 frames apart, 0.2–2.5 s a frame, gaps up to 60 frames), marked
`extra.time_estimated`.

Every 5 s the receiver sends a `sonde_status` event: `syncs` (sync words caught, by every type using the shared
sync search: RS41, RS92, DFM, M10/M20, iMet-54, Meisei, MRZ, GTH3, PS-B3, RD41), `frames` (decoded), `snr_db` (the best) and `secs`.
The app steps the gain down 6 dB when 15 s of them show SNR ≥ 25 dB, 5 or more syncs and no frame (a close sonde
overloads the tuner while the converter still reads about −30 dBFS, so clip detection misses it), at most 20 dB
below where it was, then 3 dB back up per 15 s once nothing reaches 25 dB; only with the gain set by hand, and
the gain goes back when the decoder stops.

Every sonde at once (setting `all`, the channel at the radio's centre; the plugin takes the capture up to
2.6 MS/s, its `max_sample_rate`, and in the one-sonde mode decimates to about 96 kS/s itself): once a second a
Hann-windowed spectrum of about 500 Hz bins, the strongest FFT per bin, has the centre ±2 kHz filled with its
median, is smoothed over 5 kHz, and every run at least 10 dB above the median within 40 % of the rate of the
centre is a carrier at its power-weighted centre. A carrier within 10 kHz of an open channel is that channel;
otherwise it gets a one-sonde receiver mixed to it (at most 8). A channel closes after 120 s without a frame; a
carrier that never gave one waits 1 minute before it is tried again, doubling each time up to 30, and forgets
the wait once it decodes. Frames carry their channel's `freq_mhz`; the 5 s `sonde_status` lists the channels
(`offset_hz`, `freq_mhz`, `frames`) instead of the sync counts.

Sonde scan (the app, on top of `all`): segments centred on 400.75, 402.25, 403.75 and 405.25 MHz, each visit
tuned 20 kHz above or below its centre in turn (so the centre spike moves). A segment holds for 12 s plus 36 s ×
its share of the busiest segment's learned weight: each sonde first heard in a run adds 1 to its 10 kHz channel,
the weights fading with a 14-day half-life (kept in the settings). The scan holds its segment while a sonde heard
in the last minute within 1 MHz of the centre is below 3000 m, falling and within 30 km of the station's
position (none without a position).

RS41 calibration table (816 bytes, 51 fragments of 16): besides the temperature coefficients, `extra` gets
`subtype` (ASCII at 0x218, 10 bytes), `mainboard` (0x222, 10), `firmware` (u32 LE at 0x015 = 10000·major +
100·minor + patch, shown "2.02.15"), `burst_kill` (byte 0x02B ≠ 0), `kill_countdown_s` (u16 LE at 0x320,
0xFFFF = not running), `sonde_freq_mhz` (u16 LE at 0x002: 400 + n/6400 MHz), `mainboard_serial` (0x22C, 9),
`pressure_serial` (0x243, 8; all zeros = none) and `launch_alt_m` (i16 LE at 0x322), each once the fragments it
spans are in. Bytes 0–1 are a CRC-16 (0x1021, init 0xFFFF, LE) over 2..0x320: once fragments 0–49 are in it must
match, or the table starts over. Fragment 50 changes in flight and is replaced on every reception.

Burst (the app): a balloon's profile whose highest point is at least 500 m above both its first and its latest
point; the highest point is the burst (once per balloon), shown as a notice, a row and a map marker.

RS41 humidity and pressure (`rs41ptu.rs`, ported from xng): measurement triples at 0x00 (air temperature), 0x09
(humidity), 0x12 (the humidity element's temperature), 0x1B (pressure), and the pressure module's temperature (i16,
centi-°C) at 0x26. Table offsets: reference resistors 0x03D, reference capacitors 0x045, humidity normalisation
0x075, the 7 × 6 humidity matrix 0x07D, the element thermistor's quadratic 0x125 and scale plus correction 0x131,
the SGP pressure matrix 0x25E (18 f32), the pressure-correction vector 0x2A6 and matrix 0x2BA. Pressure is read
only when the subtype ends in P; humidity is corrected with that pressure, else the ICAO standard atmosphere at the
GPS height, else 30 hPa, and then moved from the element's temperature to the air's with the Hyland–Wexler
saturation pressure. Before the calibration is in, the RS41 reports no temperature, humidity or pressure.

RS41 XDATA (block 0x7E, `xdata.rs`, ported from xng): instruments on the sonde's serial port. Data byte 0 is
skipped; the rest is ASCII up to a NUL: instrument type (2 hex digits), chain position (2), then the instrument's
fields. Each packet goes into `extra.xdata` as `"NAME#chain: fields"` (unknown types as `0xNN`). OIF411 (0x05),
16 hex digits: pump temperature (4, sign bit 0x8000, 0.01 °C), cell current (5, 10 nA), battery (2, 0.1 V), pump
current (3, mA), external voltage (2, 0.1 V); with a 17th character `I` it is an ID packet instead (serial 8 ASCII,
diagnostics 4 hex, software version 4 hex in hundredths). ECC (0x01), 6 hex bytes: cell current u16 BE nA, pump
temperature i16 BE 0.01 °C, pump current mA, battery 0.1 V. CFH (0x08): four raw hex fields (6, 6, 4, 4), scaling
not public. Ozone partial pressure P = 4.307e-3 · I(µA) · T_pump(K) · 28.5 s (the usual flow time per 100 ml, no
background-current correction) mPa → `ozone_mpa`; mixing ratio P · 10⁴ / p(hPa) → `ozone_ppbv`, with the sonde's
pressure or the standard atmosphere at its height.

## 1. Graw DFM-06, DFM-09, DFM-17 (and PS-15)

### 1.1 Physical layer
- 2-FSK at **2500 chips/s, Manchester** coded, so **1250 bit/s**. One bit = two chips; a bit is 1 when the chip
  pair is (low, high) and 0 when (high, low), with "high" meaning the polarity that makes the sync word below match
  directly. DFM-06 is usually received with the opposite polarity to the DFM-09; the complement search handles both.
- Hard decision: bit = sign(second chip − first chip). Integrating both chips (second minus first) is better than
  using one.
- Frames follow each other **without gaps**; each starts with the sync word.

### 1.2 Frame (280 bits)
| Bits | Length | Content |
|---|---|---|
| 0–15 | 16 | Sync word `0100 0101 1100 1111` = 0x45CF. As chips (1 → `01`, 0 → `10`): `10011010100110010101101001010101`. |
| 16–71 | 56 | CONF block: 7 Hamming codewords, interleaved (§1.3) → 7 nibbles |
| 72–175 | 104 | DAT1 block: 13 codewords, interleaved → 13 nibbles |
| 176–279 | 104 | DAT2 block: 13 codewords, interleaved → 13 nibbles |

Bits within the frame are numbered in time order. Once one sync is found, keep the bit clock and read frames
back-to-back (the next sync must be at +280 bits; re-search if it is not).

### 1.3 Interleaving and Hamming code
- **Interleave:** a block of L codewords (L = 7 or 13) is sent as an 8 × L matrix read out column by column: on-air
  bit number `k = L·j + i` (k counted from the block start) is **bit j of codeword i** (i = 0…L−1, j = 0…7). So the
  air carries bit 0 of every codeword, then bit 1 of every codeword, and so on.
- **Codeword** (8 bits c0…c7, extended Hamming [8,4], minimum distance 4, systematic): c0…c3 are the data nibble,
  most significant bit first (c0 = MSB). Parity: c4 = c1⊕c2⊕c3, c5 = c0⊕c2⊕c3, c6 = c0⊕c1⊕c3, c7 = c0⊕c1⊕c2.
  Written as a byte with c0 as its MSB, the 16 valid codewords are:

  | Nibble | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | A | B | C | D | E | F |
  |---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
  | Codeword | 00 | 1E | 2D | 33 | 4B | 55 | 66 | 78 | 87 | 99 | AA | B4 | CC | D2 | E1 | FF |

- **Decode:** a received codeword at Hamming distance 0 from a valid one is good; at distance 1 it is corrected to
  that codeword (unique); at distance ≥ 2 it is uncorrectable. (Optional: with soft chips, pick among the codewords at
  distance 2 the one that best correlates with the soft values.) A block with any uncorrectable codeword is dropped.
  Count corrected codewords: more than 4 in one DAT block (or more than 2 in CONF) should also drop it.
- The decoded nibbles of a block form a big-endian bit string: nibble 0 holds bits 0–3 (bit 0 = its MSB), and so on.
- There is **no CRC** on the DFM. Hamming, the sync spacing, the packet ID cycle and plausibility are the checks.

### 1.4 DAT packets (DAT1 and DAT2, 13 nibbles = 52 bits each)
Bits 0–47 are data, **bits 48–51 (nibble 12) the packet ID 0–8**; ID 0xF = empty packet. The IDs cycle 0, 1, …, 8, 0,
… across consecutive frames (two per frame), one full cycle about every second. Packet 0 bits 16–23 give the
**position mode**; bits 24–31 the **frame counter** (8-bit, counts seconds, wraps at 256) in every mode.

All values big-endian, read from the packet's bit string. Signed = two's complement.

**Mode 2** (packet 0, bits 16–23 = 2; also use this layout if the mode byte is not 2, 3 or 4; DFM-06/older DFM-09):

| ID | Bits | Field | Scale |
|---|---|---|---|
| 0 | 16–23 / 24–31 | mode / frame counter | — |
| 1 | 0–31 | bitmap of GPS PRNs used (bit n set ⇒ a PRN in use; count of set bits = sats in solution) | — |
| 1 | 32–47 | UTC seconds within the minute, u16 | ms (0…59 999) |
| 2 | 0–31 / 32–47 | latitude i32 / horizontal speed u16 | 1e-7 ° / 0.01 m/s |
| 3 | 0–31 / 32–47 | longitude i32 / direction u16 (0–36 000) | 1e-7 ° / 0.01 ° |
| 4 | 0–31 / 32–47 | altitude i32 (above the WGS84 ellipsoid) / vertical speed i16 | 0.01 m / 0.01 m/s |
| 5 | 0–15 | MSL altitude minus ellipsoid altitude (= −geoid height), i16 | 0.01 m |
| 6, 7 | | satellite data, ignore | |
| 8 | see below | date and time | |

**Modes 3 and 4** (newer DFM-09 and DFM-17; altitude is **above mean sea level**):

| ID | Bits | Field | Scale |
|---|---|---|---|
| 0 | 0–15 / 16–23 / 24–31 / 32–47 | UTC ms within the minute u16 / mode / frame counter / horizontal speed i16 | ms / — / — / 0.01 m/s |
| 1 | 0–31 / 32–47 | latitude i32 / direction u16 | 1e-7 ° / 0.01 ° |
| 2 | 0–31 / 32–47 | longitude i32 / vertical speed i16 | 1e-7 ° / 0.01 m/s |
| 3 | 0–31 | altitude i32 | 0.01 m |
| 4–7 | | mode 3: a second position (ignore); mode 4: auxiliary data (ignore) | |
| 8 | see below | date and time | |

**Packet 8** (all modes): bits 0–11 year, 12–15 month, 16–20 day, 21–25 hour, 26–31 minute (all UTC), bits 32–39 number
of satellites. Seconds come from packet 1 (mode 2) or packet 0 (modes 3/4). The DFM sends UTC directly.

### 1.5 CONF packets (7 nibbles) and the serial number
Nibble 0 is the **channel** n (0–F); nibbles 1–6 are a 24-bit value. The channels cycle over the seconds (e.g. 0,1,2,
0,1,3, 0,1,4, …), so collecting all of them takes some seconds.
- **DFM-09 / DFM-17 / PS-15 serial:** carried by the highest-numbered channel in the cycle (n ≥ 6, typically A, B,
  C or D for the DFM-09/17, 7 or 8 for the PS-15). Its nibble 1 is 0xC (DFM-09/17) or 0x0 (PS-15). Nibbles 2–5 are 16
  bits of the serial and **nibble 6 says which half: 0 = high 16 bits, 1 = low 16 bits** (any other value: not a
  serial packet). Serial = high·65536 + low, printed in **decimal**. Accept it after the same value is assembled
  twice in a row; if a different one appears, reset everything for that sonde.
- **DFM-06 serial:** the cycle contains an "empty" channel 5 packet `5A00000` or `5B00000` (nibble 1 = A or B,
  nibbles 2–6 zero). Then channel 6 carries the serial as **six BCD digits** in nibbles 1–6, e.g. `6324695` →
  serial `324695`. Accept after seeing the same value twice.
- **Model** (Graw says decoders should not rely on this; treat it as a hint): the serial channel number n gives
  6 → DFM-06, 7/8 → PS-15 (or DFM-06 with a pressure sensor), A → DFM-09, B → DFM-17, C → DFM-09P or DFM-17,
  D → DFM-17. When unsure, report `"DFM"`.
- **Battery** (DFM-09/17 only, optional): channel 5 (channel 7 on sondes whose serial channel is C or D with a
  pressure sensor; skip it there if unsure), nibbles 2–5 as u16 ⇒ millivolts.

### 1.6 PTU (optional, approximate)
Channels 0–4 are measurements coded as "float24": nibble 1 = exponent e, nibbles 2–6 = 20-bit mantissa m; value
= m / 2^e (DFM-06: the last nibble is always 0, which does not change the ratios below). With f0 = channel 0, f3 =
channel 3 (series resistor), f4 = channel 4 (reference resistor Rf = 220 kΩ on DFM-06/09, 332 kΩ on DFM-17):
thermistor R = Rf · (f0 − f3) / f4 (ohms), then T (kelvin) = 1 / (a + b·ln R + c·ln²R + d·ln³R) with a =
1.09698417e-3, b = 2.39564629e-4, c = 2.48821437e-6, d = 5.84354921e-8 (a fit to the EPCOS B57540G0502 thermistor
table; good to about a degree). Sondes with a pressure sensor use channels 1, 5, 6 instead of 0, 3, 4 — that
detection is heuristic, so a first implementation may leave `temperature_c` as `None` on DFM. **Humidity and pressure:
leave `None`** (the conversions are not documented).

### 1.7 When to emit, and `frame`
Collect packets per second; emit when **packet 8** arrives and packets 0–4 (mode 2: 0–4; modes 3/4: 0–3) of the same
cycle decoded cleanly. `frame` = seconds since 1980-01-06 00:00 UTC computed from packet 8 + the seconds field (no
leap seconds), so it increases by 1 per second. Sanity check: the 8-bit counter from packet 0 should differ from
that value mod 256 by a constant; if the difference jumps, drop the second. `speed_ms` = horizontal speed, `climb_ms`
= vertical speed, `sats` from packet 8.

### 1.8 Worked example (DFM-09, mode 2)
Values: serial 621347 = 0x00097B23; position 55.6761° N, 12.5683° E, 12 345.67 m, 12.34 m/s towards 270.00°, climbing
5.12 m/s; 2026-12-15 11:30:42 UTC; 9 satellites; frame counter 0x2A.

One whole frame, as bits after Manchester decoding (normal polarity), packed MSB-first, 35 bytes:
```
45 CF C4 82 00 2C 48 20 02 17 20 E3 2F 86 B8 4F E5 FA 8D 5D 96 AB 19 53 E5 18 AA EC D6 86 06 C8 4E 60 EB
```
It decodes to CONF = `AC00090` (channel A, high half 0x0009), DAT1 = `212F7FA804D22` (packet 2: lat 0x212F7FA8 =
556 761 000 → 55.6761°, speed 0x04D2 = 12.34 m/s), DAT2 = `077DC53869783` (packet 3: lon 0x077DC538 = 125 683 000 →
12.5683°, direction 0x6978 = 270.00°). The CONF block on air (bits 16–71) is
`11000100100000100000000000101100010010000010000000000010`.

The other packets of that second, as decoded nibbles: packet 0 `0000022A00000` (mode 2, counter 0x2A); packet 1
`00000000A4101` (42 000 ms → 42.000 s); packet 4 `0012D68702004` (alt 1 234 567 → 12 345.67 m, climb 0x0200 → 5.12
m/s); packet 8 `7EAC7ADE09008` (2026-12-15 11:30, 9 sats). The low serial half arrives later as CONF `AC97B231`;
with both halves the serial is 0x00097B23 = **621347**, model DFM-09. Emitted event: `model "DFM-09", serial
"621347", lat 55.6761, lon 12.5683, alt_m 12345.67, speed_ms 12.34, climb_ms 5.12, sats 9, frame 1481369442`.

Hamming test: flip any one bit of any codeword above → same output; flip two bits in one codeword → that block is
dropped.

## 2. Meteomodem M10

### 2.1 Physical layer and line coding
- 2-FSK at **~9616 chips/s** (the reference uses 9614–9616; the newest M10 variant uses 9600, Open question 2),
  **biphase-mark** coded: each bit is two chips; there is always a level change between bits; **a bit is 1 when its
  two chips differ and 0 when they are equal**. This is independent of polarity, but the sync search still needs both
  polarities.
- Bytes are sent **MSB first**.

### 2.2 Sync and frame
- **Sync**: the 32 chips `11001100110011001010011001001100` (or the complement). The frame's first chip follows
  directly. (These 32 chips are 16 bits of zeros and a marker; the marker contains a deliberate coding violation, so do
  not decode them as data.)
- **Length**: byte 0 = L; the frame is **L + 1 bytes**. Standard M10 L = 0x64 (101 bytes); L = 0x76 when 18 bytes of
  auxiliary data are appended. Read 101 bytes, then more if L says so (cap at 0x76 + 1).
- **Byte 1 = frame type**: 0x9F = M10 with Trimble GPS (layout below); 0xAF = M10 with a Gtop GPS (§2.5); 0x8F = older
  M2K2 (treat as 0x9F); 0x49 = a satellite signal-level frame sent every ~10 s (ignore). Byte 2 = 0x20 when the GPS
  has data (0x23 before the first fix).

### 2.3 Checksum (all M10 and M20 frames)
A 16-bit checksum over bytes 0 … L−2 (all bytes before the last two), stored **big-endian in bytes L−1 and L**.
State S = 16 bits, start 0. For each byte b in order:
1. b′ = b rotated right by one bit (bit 0 moves to bit 7); then b″ = b′ XOR (b′ shifted right by 2).
2. Let lo = the low byte of S and hi = the high byte. t = (lo AND 0x3F), with bit 6 set to (S bit 0 ⊕ S bit 2 ⊕ S bit 4)
   and bit 7 set to (S bit 1 ⊕ S bit 3 ⊕ S bit 5).
3. u = bits 7…14 of S (that is, (S shifted right by 7) AND 0xFF); u′ = u XOR (u shifted right by 2).
4. New S: high byte = old lo, low byte = b″ ⊕ t ⊕ u′.

Check values: one byte 0x00 → 0x0000; bytes 01 02 03 04 05 06 07 08 09 → 0xC454.

### 2.4 Fields (type 0x9F; GPS fields big-endian)
| Offset | Size | Field | Scale / notes |
|---|---|---|---|
| 00 | 1 | L | 0x64 |
| 01 | 1 | type | 0x9F |
| 02 | 1 | 0x20 = GPS data present | |
| 04 / 06 / 08 | 2 each | velocity east / north / up, i16 BE | 0.005 m/s |
| 0A | 4 | GPS time of week, u32 BE | ms |
| 0E | 4 | latitude, i32 BE | degrees = value × 360 / 2³² |
| 12 | 4 | longitude, i32 BE | same |
| 16 | 4 | altitude above the WGS84 ellipsoid, i32 BE | mm |
| 1E | 1 | satellites used | |
| 1F | 1 | GPS − UTC, seconds (18 since 2017) | |
| 20 | 2 | GPS week, u16 BE | add 1024 if < 1304 (old receivers) |
| 45 | 2 | battery ADC, u16 **LE** (optional) | V = value × 2.5 / 1023 × 2.709 |
| 5D | 5 | serial bytes s0…s4 | see below |
| 62 | 1 | frame counter (8-bit) | |
| 63 | 2 | checksum (BE), §2.3 | |

- **Serial**: with s0…s4 = bytes 5D…61 and w = s3 + 256·s4: `X DD - Y - Z NNNN` written without spaces, where X =
  (s2 >> 4) as one hex digit, DD = (s2 AND 0x0F) as two decimal digits, Y = (s0 AND 0x0F) as one hex digit, Z = (w >>
  13) AND 7 as one decimal digit, NNNN = (w AND 0x1FFF) as four decimal digits (zero padded). Example s0 = 0x02, s2 =
  0x93, s3 = 0xF2, s4 = 0x27 → `903-2-12034`.
- **Time**: GPS seconds = week·604 800 + TOW/1000; UTC = that minus byte 1F. `frame` = GPS seconds (integer).
- `speed_ms` = √(E² + N²), `climb_ms` = U.
- **Temperature (optional)**: range index r = byte 3E (0, 1 or 2; other values: no temperature); ADC = (byte 40 · 256 +
  byte 3F) − 0xA000; x = (4095 − ADC) / ADC; with series resistor Rs = {12.1 kΩ, 36.5 kΩ, 475 kΩ}[r] and parallel
  resistor Rp = {∞, 330 kΩ, 2000 kΩ}[r]: R = Rs / (x − Rs/Rp); T (K) = 1 / (a + b·ln R + c·ln²R + d·ln³R) with a =
  1.07303516e-3, b = 2.41296733e-4, c = 2.26744154e-6, d = 6.52855181e-8 (fit to the Shibaura PB5-41E thermistor
  table). Valid only between −120 and +60 °C. **Humidity: leave `None`** (needs an empirical correction).

### 2.5 M10 with Gtop GPS (type 0xAF)
Same framing, checksum and serial (bytes 5D–61). GPS fields: latitude i32 BE at 04 and longitude i32 BE at 08 (1e-6 °),
altitude **signed** 24-bit BE at 0C (0.01 m), velocity east / north / up i16 BE at 0F / 11 / 13 (0.01 m/s), UTC time
u24 BE at 15 as the decimal number HHMMSS, date u24 BE at 18 as the decimal number DDMMYY (year 2000 + YY). `frame` =
seconds since 1980-01-06 from that date and time. No satellite count.

### 2.6 Worked example (M10, type 0x9F)
Values: 55.676100° N, 12.568300° E, 1234.567 m, velocity E +3.21, N −7.65, U +5.12 m/s, GPS week 2449, TOW
214 260 000 ms (2026-12-15 11:30:42 UTC + 18 s), 9 sats, serial 903-2-12034, counter 0x2A. Unlisted bytes are zero.
```
0000: 64 9F 20 00 02 82 FA 06 04 00 0C C5 59 20 27 97
0010: 86 52 08 EF FD 3C 00 12 D6 87 00 00 00 00 09 12
0020: 09 91 00 00 00 00 00 00 00 00 00 00 00 00 00 00
0030–004F: all 00
0050: 00 00 00 00 00 00 00 00 00 00 00 00 00 02 00 93
0060: F2 27 2A E2 B9
```
Checksum over bytes 00–62 = **0xE2B9**. Decodes to lat 0x27978652 → 55.676100°, lon 0x08EFFD3C → 12.568300°, alt
1 234 567 mm → 1234.567 m, speed √(3.21² + 7.65²) = 8.296 m/s, climb 5.12 m/s, sats 9, `frame` 1481369460 (2449 ·
604 800 + 214 260), UTC 2026-12-15 11:30:42, serial `903-2-12034`. Changing any byte must make the checksum fail.

## 3. Meteomodem M20

### 3.1 Physical layer, sync, framing, checksum
Exactly as M10 (§2.1–2.3) but **9600 chips/s**; same 32-chip sync. Byte 0 = L = **0x45** (70-byte frame; 0x43 seen on
early sondes); byte 1 = type **0x20**. Frame checksum over bytes 00 … L−2, stored BE in L−1, L (so 44–45 for L = 0x45).

### 3.2 Fields (GPS fields big-endian, sensor ADCs little-endian)
| Offset | Size | Field | Scale / notes |
|---|---|---|---|
| 02 | 2 | humidity ADC, LE | (not used) |
| 04 | 2 | temperature ADC, LE | see PTU |
| 08 | 3 | altitude above the WGS84 ellipsoid, u24 BE | 0.01 m |
| 0B / 0D | 2 each | velocity east / north, i16 BE | 0.01 m/s |
| 0F | 3 | GPS time of week, u24 BE | **seconds** |
| 12 | 3 | serial, u24 **LE** | see below |
| 15 | 1 | frame counter (8-bit) | |
| 16 | 2 | block check, BE (only when byte 43 < 7; see below) | |
| 18 | 2 | velocity up, i16 BE | 0.01 m/s |
| 1A | 2 | GPS week, u16 BE | |
| 1C | 4 | latitude, i32 BE | 1e-6 ° |
| 20 | 4 | longitude, i32 BE | 1e-6 ° |
| 24 | 2 | pressure, see below | |
| 26 | 1 | battery (optional) | V = value × 3.3 / 255 |
| 43 | 1 | firmware version | |
| 44 | 2 | frame checksum, BE | |

- **Serial** from n = u24 LE at 12: ym = n AND 0x7F; year digit y = ym / 12 (integer), month m = (ym mod 12) + 1;
  serial = `y` `mm` `-` ((n >> 7) AND 7) + 1 `-` ((n >> 23) AND 1) followed by ((n >> 10) AND 0x1FFF) as four zero-padded
  decimal digits. Example n = 0x8564D4 → `701-2-10345`. n = 0 means "no serial yet": do not emit.
- **Block check** (firmware < 7 only; optional extra check): the M10 checksum (§2.3) run over the byte 0x16 followed by
  bytes 02…15, compared with bytes 16–17 (BE). From firmware 7 on, byte 16 is part of the pressure value instead.
- **Time**: GPS seconds = week·604 800 + TOW; UTC = GPS − 18 s (the M20 does not send the leap-second count; use 18).
  `frame` = GPS seconds.
- **Pressure** (only sondes with the sensor; optional): v = (byte 25 · 65 536) + (byte 24 · 256) + (byte 16 if
  firmware ≥ 7 else 0); hPa = v / 4096; v = 0 ⇒ no sensor; hPa > 2560 ⇒ invalid.
- **Temperature** (optional): ADC = byte 05 · 256 + byte 04; range r = 2 and ADC −= 8192 if ADC > 8191, else r = 1 and
  ADC −= 4096 if ADC > 4095, else r = 0; then the M10 formula (§2.4) with the same resistor table and coefficients.
  **Humidity: leave `None`.**

### 3.3 Worked example (M20, firmware 6)
Values: alt 1234.56 m, velocity E +3.21, N −7.65, U +5.12 m/s, week 2449, TOW 214 260 s, serial n = 0x8564D4, counter
0x2A, lat 55.676100, lon 12.568300.
```
0000: 45 20 00 00 00 00 00 00 01 E2 40 01 41 FD 03 03
0010: 44 F4 D4 64 85 2A 74 2C 02 00 09 91 03 51 8C C4
0020: 00 BF C6 EC 00 00 00 00 00 00 00 00 00 00 00 00
0030: 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
0040: 00 00 00 06 E2 8F
```
Block check (0x16, then bytes 02–15) = **0x742C**; frame checksum over 00–43 = **0xE28F**. Decodes to serial
`701-2-10345`, alt 1234.56 m, lat 55.676100°, lon 12.568300°, speed 8.296 m/s, climb 5.12 m/s, `frame` 1481369460,
pressure none (v = 0).

## 4. Vaisala RS92 (RS92-SGP; RS92-NGP on 1680 MHz is out of scope)

### 4.1 Physical layer and framing
- GFSK, **4800 chips/s, Manchester** (bit 0 → chips `10`, bit 1 → chips `01`), so 2400 bit/s.
- Bytes are sent **async 8N1**: start bit 0, 8 data bits **LSB first**, stop bit 1 (10 bits per byte).
- **240-byte frame, once a second.** Bytes 00–05 are the header `2A 2A 2A 2A 2A 10` (a run of 0x2A is the preamble).
  Search for the chips of `2A 2A 10` (start, data and stop bits, each Manchester coded): one 0x2A is the 20 chips
  `10100110011001101001`, 0x10 is `10101010100110101001`. The frame starts at the first header byte; 0x10 is byte 05.
- **No whitening** (unlike the RS41).

### 4.2 Blocks
Each block is: 2-byte header (ID, length in 16-bit words), the data, then **CRC-16/CCITT-FALSE** (poly 0x1021, init
0xFFFF, not reflected, no final XOR — the same function as the RS41 `crc16`) over **the data only**, stored **LE (low
byte first)** right after the data.

| Header bytes | Block | Header at | Data | CRC at |
|---|---|---|---|---|
| 65 10 | configuration / status | 06 | 08–27 (32 bytes) | 28–29 |
| 69 0C | PTU measurements | 2A | 2C–43 (24 bytes) | 44–45 |
| 67 3D | GPS raw data | 46 | 48–C1 (122 bytes) | C2–C3 |
| 68 05 | auxiliary (e.g. ozone) | C4 | C6–CF (10 bytes) | D0–D1 |

Bytes D8–EF (24 bytes) are Reed-Solomon parity (optional, see §4.4).

### 4.3 Fields
| Offset | Size | Field |
|---|---|---|
| 08 | 2 | frame number, u16 LE → `frame` |
| 0C | 8 | serial, ASCII, printable (0x20–0x7E), e.g. `M3524981` → `serial` |
| 17 | 1 | calibration fragment index (0x00–0x1F) |
| 18 | 16 | calibration fragment (32 × 16 = 512 bytes in total) |
| 1A | 2 | only when the index is 0: transmit frequency, u16 LE: kHz = 400 000 + 10 × value |
| 1C | 2 | only when the index is 0: burst-kill timer, u16 LE seconds (0xFFFF = off) |
| 48 | 4 | GPS time of week, u32 LE, ms |

**Position: not sent.** The RS92 sends raw GPS pseudoranges (bytes 4E–C1: PRN list, status, 12 × 8-byte measurements);
the receiver must solve the position itself with GPS orbit data (almanac or broadcast ephemeris). That is out of scope:
a minimal RS92 decoder emits `model "RS92"`, `serial`, `frame` and leaves `lat`/`lon`/`alt_m`/speed `None` (Open question
4). PTU (implemented, from xng): once all 32 fragments are in, the 512-byte table holds from 0x40 66 five-byte
records (coefficient index, f32 LE). The PTU block (2C–43, its own CRC) has eight 24-bit LE channels: temperature 0,
humidity 1 and 2, reference 3, pressure 5, references 6 and 7. A channel is `x = 1 / (c[k+7] − (ref3 − ch) /
(ref3 − ref))`, then `c[k] + c[k+1]·x + … + c[k+5]·x⁵`: temperature k = 30 against channel 7, humidity k = 40 and 50
against channel 6 (the higher of the two, clamped to 0–100 %), pressure k = 10 against channel 7.

Emit when the configuration block CRC is good (serial and frame number come from it).

### 4.4 Reed-Solomon (optional)
RS(255, 231) over GF(2⁸) with field polynomial x⁸ + x⁴ + x³ + x² + 1 (0x11D), generator roots α⁰ … α²³ (first root
α⁰, α = 2), 24 parity symbols, corrects up to 12 byte errors. Codeword: parity = frame bytes D8–EF (24), message = bytes
06–D7 (210), padded with 21 zero bytes to 255. Parity occupies the lowest-degree positions (coefficient index 0–23),
the message indices 24–233 in frame order (frame byte 06 at index 24), the padding indices 234–254. Not needed for a
first version: the block CRCs gate the data (as in our RS41 decoder). The index order is **unverified** (Open question 5).

### 4.5 Worked example
Header, CFG block with frame number 1234, serial `M3524981`, calibration index 0 with frequency value 530 (→ 405.300
MHz) and kill timer off, empty PTU block, GPS TOW 214 260 000 ms, empty aux block:
```
0000: 2A 2A 2A 2A 2A 10 65 10 D2 04 20 20 4D 33 35 32
0010: 34 39 38 31 00 00 00 00 00 00 12 02 FF FF 00 00
0020: 00 00 00 00 00 00 00 00 7D 06 69 0C 00 00 00 00
0030–003F: all 00
0040: 00 00 00 00 8A EF 67 3D 20 59 C5 0C 00 00 00 00
0050–00BF: all 00
00C0: 00 00 47 E6 68 05 00 … 00 (C6–CF) 39 E1
```
CRCs: CFG (08–27) = 0x067D (stored `7D 06`), PTU (2C–43, all zero) = 0xEF8A, GPS (48–C1) = 0xE647, AUX (C6–CF, all zero)
= 0xE139. Decodes to `serial "M3524981"`, `frame 1234`, frequency 405.300 MHz, GPS time of week 214 260.000 s.

## 5. InterMet iMet-4 (and iMet-1-RS)

### 5.1 Physical layer
- An FM carrier (400–406 MHz, 100 kHz steps) modulated by **Bell 202 AFSK audio**: **1200 Hz = mark = 1, 2200 Hz =
  space = 0, 1200 baud**. Demodulate FM first (the discriminator output is audio), then detect the tones (e.g. two
  Goertzel/matched filters over one bit, or a mixer + low-pass), then slice at 1200 baud.
- Bytes are **async 8N1, LSB first**; between packets the line idles at mark (1). Resynchronise on each start bit
  (idle 1 → 0 edge).

### 5.2 Packets (all multi-byte fields LE except the CRC)
Every packet starts with **SOH = 0x01**, then a packet ID, then data, then a **CRC-16 stored BE (high byte first)**
over all packet bytes before it (from SOH on). CRC: poly 0x1021, **init 0x1D0F**, not reflected, no final XOR
(CRC-16/AUG-CCITT; check value of ASCII "123456789" = 0xE5CC). Packets sit back to back; after a packet, the next byte
is either SOH or idle. Each second the sonde sends one GPS packet and one PTU packet (plus optional extra packets).

| ID | Packet | Size | Layout (offset: field) |
|---|---|---|---|
| 01 | PTU | 14 | 02: packet number u16 → `frame`; 04: pressure u24, 0.01 hPa; 07: temperature i16, 0.01 °C; 09: humidity u16, 0.01 %; 0B: battery u8, 0.1 V; 0C: CRC |
| 04 | PTU enhanced | 20 | as 01, plus 0C: internal temperature i16; 0E: pressure-sensor temperature i16; 10: humidity-sensor temperature i16 (all 0.01 °C); 12: CRC |
| 02 | GPS | 18 | 02: latitude f32 (°); 06: longitude f32 (°); 0A: altitude u16, metres = value − 5000; 0C: satellites u8; 0D: hour, minute, second (3 × u8); 10: CRC |
| 05 | GPS enhanced | 30 | as 02 up to 0C; 0D: velocity east f32; 11: north f32; 15: up f32 (m/s); 19: hour, minute, second; 1C: CRC |
| 03 | extra data | N + 5 | 02: N (≤ 50); 03…: N data bytes (e.g. ozone); 3+N: CRC. Skip it. |

PTU on the iMet is **already in engineering units** (no calibration): fill `temperature_c`, `humidity_pct`,
`pressure_hpa`, `battery_v` directly. Velocity only from packet 05; with packet 02, `speed_ms`/`climb_ms` are `None`
(or derive climb from consecutive altitudes; optional).

### 5.3 Serial (the iMet sends none)
Use the rule SondeHub/auto_rx use, so IDs match theirs: power-on time = (UTC date and time of this GPS packet) − (packet
number seconds) — the date comes from the receiver's clock; the iMet-1-RS counts packets twice per second, so use
packet number / 2 for it. Frequency = the tuned frequency rounded to the nearest 100 kHz, formatted as `%.3f MHz`
(e.g. `403.000 MHz`). String = power-on time as `YYYY-MM-DDTHH:MM:SSZ` + the frequency string + `SONDE`. Serial =
`IMET-` + the **last 8 hex digits, upper case, of the SHA-256** of that ASCII string. Recompute only when the sonde
appears (the packet number goes backwards, or no packet for 60 s of GPS time); keep it for the flight. The type is
decided at the first PTU packet whose GPS time is later than the sonde's first: a packet number climbing at 1.5 per
second or more is an iMet-1-RS (model `"iMet-1-RS"`, packet number / 2), otherwise model `"iMet-4"`; packets before
that are not reported.

### 5.4 Worked example
GPS packet (lat 55.6761, lon 12.5683 as f32, 1235 m, 9 sats, 11:30:42):
```
01 02 54 B4 5E 42 C2 17 49 41 5B 18 09 0B 1E 2A 56 BC
```
CRC over the first 16 bytes = 0x56BC. Decodes to lat 55.676102 (f32), lon 12.568300, alt 0x185B − 5000 = 1235 m, 9 sats,
11:30:42.

PTU enhanced packet (packet number 1234, 856.12 hPa, −12.34 °C, 73.45 %, 5.8 V, internal 21.50 °C, pressure-sensor −5.12
°C, humidity-sensor −13.00 °C):
```
01 04 D2 04 6C 4E 01 2E FB B1 1C 3A 66 08 00 FE EC FA 68 CC
```
CRC = 0x68CC. Serial on 2026-12-15 at 403.0 MHz: power-on 11:30:42 − 1234 s = 11:10:08; string
`2026-12-15T11:10:08Z403.000 MHzSONDE` → serial **`IMET-BAF239C0`**. Event: `model "iMet-4", serial "IMET-BAF239C0",
frame 1234, lat 55.6761, lon 12.5683, alt_m 1235, sats 9, temperature_c −12.34, humidity_pct 73.45, pressure_hpa 856.12,
battery_v 5.8`.

## 6. InterMet iMet-54 (lower priority; reverse-engineered, less certain)

### 6.1 Physical layer and framing
- GFSK, **4800 bit/s** (reference uses 4798), no Manchester. Bits are **async 8N1** (10 bits per byte: start 0, 8 data
  bits, stop 1). Remove the start/stop bits and keep the 8 data bits **in on-air order** as a plain bit stream (do not
  re-pack into bytes).
- Preamble 10 × (`00 AA`), then sync `24 24 24 24 42` (as 8N1 bytes, LSB first). Search for the 8N1 bit pattern of
  `00 AA 24 24` and start the data after the following `24 24 42`.
- Data: **27 blocks of 64 bits** (after removing start/stop bits).

### 6.2 Interleaving and Hamming
- In each 64-bit block, on-air bit `8·i + j` is **bit i of codeword j** (i, j = 0…7): an 8 × 8 transpose.
- Codeword j (bits c0…c7, c0 first) as a byte with **c0 as the least significant bit** is one of these 16 values; its
  index is the nibble:

  | Nibble | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | A | B | C | D | E | F |
  |---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
  | Codeword | 00 | 87 | 99 | 1E | AA | 2D | 33 | B4 | 4B | CC | D2 | 55 | E1 | 66 | 78 | FF |

  Distance-1 words are corrected to the unique nearest codeword; distance ≥ 2 is uncorrectable.
- Frame byte k = (nibble 2k) · 16 + nibble 2k+1: 8 nibbles per block → 4 bytes, 27 blocks → **108 bytes**.

### 6.3 Fields (big-endian)
| Offset | Size | Field |
|---|---|---|
| 00 | 4 | serial, u32, printed in decimal |
| 04 | 4 | UTC time, i32 decimal HHMMSSmmm (e.g. 113518000 = 11:35:18.000) |
| 08 | 4 | latitude, i32: value / 1e6 = DD.MMmmmm (degrees, then minutes / 100): degrees = integer part, + (fraction × 100) / 60; keep the sign |
| 0C | 4 | longitude, same coding |
| 10 | 4 | altitude above mean sea level, i32, 0.1 m |
| 1C | 4 | air temperature, f32 BE, °C |
| 20 | 4 | raw humidity, f32 BE, % |
| 24 | 4 | humidity-sensor temperature, f32 BE, °C |
| 2A | 2 | status, u16 |

The f32 value with bits 0x4E6E6B28 (= 1e9) means "no sensor".

- **Integrity**: no documented CRC is reliable for us (Open question 7). Accept a frame only if **every codeword of bytes
  00–33 (104 codewords) was exact (distance 0)**, status AND 0x30 = 0x30, and the plausibility rules pass.
- **Humidity** (simple): RH = raw × e_s(T_rh) / e_s(T), clamped to 0–100, where e_s is the Hyland–Wexler (1983)
  saturation vapour pressure over water: ln e_s = −5800.2206/T + 1.3914993 + 6.5459673·ln T − 4.8640239e-2·T +
  4.1764768e-5·T² − 1.4452093e-8·T³, T in kelvin. Without a valid T_rh, leave `None`.
- `frame` = seconds since UTC midnight (HH·3600 + MM·60 + SS). No velocity (`None`, or derive). Model `"iMet-54"`.

### 6.4 Worked example (real frame from the iMet-54 field notes)
First 0x2C decoded bytes:
```
03 48 37 BA 06 C4 25 B0 FE 7A 2B F6 01 AD 29 71 00 00 66 A1 00 00 00 00 00 00 00 00
41 6E 81 4E 42 8B 74 18 41 78 83 80 62 10 00 3E
```
→ serial **55064506**; time 0x06C425B0 = 113 518 000 → 11:35:18.000; lat 0xFE7A2BF6 = −25 547 786 → −25° − 54.7786′ =
−25.91298°; lon 0x01AD2971 = 28 125 553 → 28.20926°; alt 0x66A1 = 26 273 → 2627.3 m; T = 14.907 °C; raw RH 69.73 %;
T_rh 15.532 °C → RH 72.6 %; status 0x003E. (The notes show `55064506 11:35:18 −25.91298 28.20926 2627.3 T=14.9C RH=73%`.)

Interleave test: the first 4 bytes `03 48 37 BA` as nibbles 0,3,4,8,3,7,B,A → codewords 00 1E AA 4B 1E B4 55 D2 → the
first 64-bit block on air (8N1 bits removed), packed MSB-first: `12 79 4E 78 4F 24 13 25`.

## 7. PTU summary
| Type | Temperature | Humidity | Pressure | Battery |
|---|---|---|---|---|
| DFM | optional, thermistor fit (§1.6) | `None` | `None` | optional (§1.5) |
| M10 | optional (§2.4) | `None` | — | optional |
| M20 | optional (§3.2) | `None` | optional (§3.2) | optional |
| RS92 | `None` (needs 512-byte calibration) | `None` | `None` | — |
| iMet-4 | direct | direct | direct | direct |
| iMet-54 | direct | simple correction (§6.3) | — | — |

## 8. Notes for the implementer
- Add the new `model` field to `Telemetry`, set it to `"RS41"` in the existing decoder, and update
  `docs/decoders/sonde.md` and the channel name ("Radiosondes (weather balloons)") when the types land.
  Done.
- Each type gets a `synth` encoder in tests, as the RS41 has, built from this spec; the worked examples above are the
  fixed vectors.
- Keep per-sonde state (DFM serial halves and packet cycle, iMet ID) keyed by (`model`, `serial`) or, before the serial
  is known, by type; drop stale state after ~60 s without frames.

## 9. Lockheed Martin LMS6-403 (`lms6.rs`)
2-FSK at 4800 symbols/s, one continuous stream under the rate 1/2, K = 7 convolutional code (generators 171 and
133 octal, the second output inverted); decoded bytes LSB first. 260-byte blocks: `00`, sync `58 F3 3F B8`, an
RS(255,223) codeword (field 0x187, roots (α^11)^112..143, the CCSDS code in the conventional basis). The blocks'
223 message bytes are one byte stream carrying a 223-byte frame a second: `24 54 00 00` (`00 05`: LMS6-403-2),
CRC-16 0x1021 init 0 over 221 bytes, big-endian. Fields BE: serial (low 24 bits at 0x04), counter u16 0x08, GPS
time of week ms u32 0x0A, lat/lon i32 0x12/0x16 (2^31 = 180°), height above the ellipsoid mm i32 0x1A, velocity
east/north/up i24 mm/s 0x1E/0x21/0x24. No GPS week: time of day only. `model` "LMS6", serial decimal.

## 10. Changfeng CF-06, 600 bit/s (`cf06.rs`)
2-FSK at 599 bit/s, tones about ±3.65 kHz, NRZ, MSB first, idling on the low tone. Preamble `AA AA AA AA`, sync
`2D D4 2E`, 44-byte payload, CRC-16/XMODEM BE. Payload LE: hour (byte 0, 5 bits), minute (byte 1, 6 bits; its top
2 bits are bits 8-9 of the tenths), tenths of a second (byte 2), lon/lat f32 radians at 4/8, height above sea level
dm u32 at 12, velocity north/east/up i16 cm/s at 16/18/20, counter u16 at 38, serial u24 BE at 41. No PTU. Sliced
at the midpoint of the tones' peak envelopes (a DC block would follow the idle tone).

## 11. Meteosis MTS01 (`mts01.rs`)
2-FSK at 1200 bit/s, tones about ±550 Hz, NRZ, MSB first; a frame every 2 s: `AA AA B4 2B`, `80`, 128 bytes of
comma-separated ASCII padded with NULs, CRC-16 (0x8005, init 0xFFFF, MSB first, result bit-reversed) LE. Fields: id,
?, counter, `YYMMDDhhmmss` UTC, battery mV, lat, lon, height above sea level, heading, speed, satellites, two
thermistor readings in kΩ (temperature by 1/T = 1/T0 + ln(R/R0)/B, R0 = 15 kΩ at 0 °C, B = 3000 K, an estimate),
raw humidity (`extra.raw_humidity`). Each frame is sliced again from its raw samples (the NUL padding slips a
tracking clock): tone midpoint from the levels, symbol period and phase fitted to its transitions.

## 12. Weathex WxR-301D (`wxr.rs`)
Wide 2-FSK (about 64 kHz), NRZ, MSB first; its own discriminator over the whole decimated band. Plain: 4800 bit/s,
`AA AA AA 2D D4`, data at 6; PN9: 5000 bit/s, `AA AA AA C1 94`, data at 8, bytes from 6 on XORed with the CC1101
PN9 sequence. 69 bytes from the preamble; data LE: serial u32, counter u16 at 4, id at 6; id 2: hhmmss UTC (low 18
bits of 24 at 7), height above sea level dm (bits 4-23 of 24 at 13), lat and lon ×1e5 (bits 7-31 of 32 at 15, low 26
bits of 32 at 19); XOR and sum of the 53 data bytes. A GPS frame is reported only after its id 1 frame (same serial
and counter) checked, or once its serial was confirmed so.

## 13. Changfeng GTH3 (`gth3.rs`)
Ported from ra-firmware `src/china1/gth3*` (BSD-3-Clause, see `THIRD_PARTY.md`); not checked on a recording.
2-FSK 2400 bit/s, 2.4 kHz deviation, NRZ, bytes MSB first; preamble of `01` bytes, sync `B4 2B` (the receiver
matches `01 01 B4 2B`, up to 1 bit wrong, either polarity), then 102 bytes, LE: header `63 7F FF FF EE`, BCD
serial at 05–08 (8 digits), f32 longitude and latitude in radians at 0E and 12, u32 altitude ×0.1 m at 16, i16
north, east, up velocity ×0.01 m/s at 1A, 1C, 1E. CRC-16 (poly 0x1021, init 0, reflected) of bytes 01–61 at 62;
the same CRC of bytes 00–63 is then always 0xEB87, sent at 64, and that is the check. Bytes 0A–0C are probably
the time and no frame counter is known, so `frame` is 0. No PTU. The slicing level is the midpoint of the
discriminator's peak envelopes, held while a packet is read.

## 14. PS-B3 (`psb3.rs`)
Ported from ra-firmware `src/vikram/psb3*` (BSD-3-Clause); not checked on a recording. 2-FSK 768 chips/s
Manchester (a 1 is `01`; the other polarity is the complement sync), 384 bit/s, 5 kHz deviation, continuous:
sync `F9 A4 2B B1`, 44 bytes MSB first, one frame a second. BE u16 frame number at 00, temperature ADC at 04,
CRC at 06, humidity ADC at 08; BCD speed (knots, 3 digits . 3 digits) at 0A, course at 0D (high nibble: month),
day 10, PDOP 11, year 12, hour, minute, second 13–15, latitude DD MM.MMMM at 16, longitude DDD MM.MMMM at 1A (the
last nibble flags: 8 south, 4 west), satellites 1F, altitude (MSL, 5 digits . 1) at 20; 23–2B parity of an
unknown code (not checked). CRC-16 poly 0x8005, init 0, over 00–22 with 06–07 zeroed, sent BE: ra-firmware's
comment says LSB first but its code runs the CRC unit MSB first, which is followed here. Temperature: NTC, R =
raw / (65536 − raw) × 56.2 kΩ, 1/T = 1/298.15 + ln(R / 1 kΩ) / 2800; humidity: HIH-4021, V = raw / 65536 ×
1.25 × 62.5 / 15, RH = (V / 5 − 0.16) / 0.0062 / (1.0546 − 0.00216 T). Both coefficient sets are ra-firmware's
guesses from flights. No serial is known: `serial` is "unknown". The date bytes are not decoded.

## 15. NCAR RD41 dropsonde (`rd41.rs`)
Ported from ra-firmware `src/ncar/*` (BSD-3-Clause); not checked on a recording. 2-FSK 4800 chips/s Manchester
(a 1 is `01`), 1200 bit/s in 8N1 characters (LSB first), 2.4 kHz deviation, continuous: sync `1A CF FC 1D`
(matched as the last 64 of its 80 chips), then 116 characters, two frames a second. Blocks of 5, 18, 19, 14, 15,
29, 16 bytes, each ending in a BE CRC-16 (poly 0x1021, init 0) of the rest, so the CRC over a whole good block is
zero. Block 1: type (3 = RD41) and BE u16 frame number; the frame counts only when this block holds. Block 2: LE
f32 pressure (hPa) and temperature (°C), two more floats unknown. Block 3: speed, direction, climb, altitude and
the GPS time (hour & 0x1F, minute, second, hundredths at 09–0C), not used. Block 4: BE i32 latitude and longitude
×1e-7°. Block 5: BE u16 speed ×0.01 m/s, BE i16 climb ×0.01 m/s at 04, BE 24-bit altitude (MSL) ×0.01 m at 06;
taken with block 4 when both hold. Block 6: 2 Hz wind, not used. Block 7: BE u16 battery in mV at 06; the serial
is in this block somewhere, not decoded: `serial` is "unknown". RD94 frames (5-byte first block with a Fletcher
sum, type 1) are not decoded.

## 16. SondeHub upload (app side, `crates/sdr-app/src/ui/sondehub.rs`)
From the sondehub-infra wiki pages "SondeHub Telemetry Format" and "API (Beta)" (facts only).

- **Telemetry:** `PUT https://api.v2.sondehub.org/sondes/telemetry`, body a JSON array of telemetry objects, gzip'd
  (`Content-Encoding: gzip`, `Content-Type: application/json`), with a `Date` header (RFC 7231, UTC; the server uses
  it to correct the receiver's clock) and `User-Agent: RustSDR-<version>`. One PUT every 2 s with the frames since.
- **Required fields:** `software_name` ("RustSDR"), `software_version`, `uploader_callsign`, `time_received` (this
  computer's UTC, `YYYY-MM-DDTHH:MM:SS.ffffffZ`), `manufacturer`, `type`, `serial`, `frame`, `datetime` (the sonde's
  own time in the same format: our `extra.date_utc` + `extra.time_utc`; never the computer's clock), `lat`, `lon`,
  `alt` (m). A frame without a date and time of its own, or with `extra.time_estimated`, or without a position, is not
  sent.
- **Optional fields sent when known:** `subtype`, `temp` (°C), `humidity` (%), `pressure` (hPa), `vel_v`, `vel_h`
  (m/s), `sats`, `batt` (V), `frequency` (MHz, where the receiver was tuned), `snr` (dB), `uploader_antenna`,
  `uploader_position` (`[lat, lon, alt]`, only when the user shares the position; alt 0), and `dev` (a string; any
  value tells SondeHub not to store the frame). `heading`, `rssi`, `burst_timer`, `xdata`, `tx_frequency`,
  `ref_position` and `ref_datetime` are not sent.
- **Types:** RS41 → Vaisala / RS41 / RS41-SG, -SGP or -SGM when the sonde sent it; DFM-06, -09, -17 → Graw / DFM /
  DFM06, DFM09, DFM17; PS-15 → Graw / DFM / PS-15; DFM → Graw / DFM; M10, M20 → Meteomodem / M10, M20; iMet-4,
  iMet-54 → Intermet Systems / iMet-4, iMet-54 (the iMet-4 serial without our "IMET-" prefix); MRZ-H1 → Meteo-Radiy /
  MRZ / MRZ-H1; iMS-100, RS-11G → Meisei. Not sent: RS92 (its position here can be km off), iMet-1-RS and SRS-C50 (no
  SondeHub type), Horus payloads (not radiosondes).
- **Frame:** the sonde's frame counter, except DFM, M10 and M20, whose `frame` is `datetime` as Unix seconds.
- **Answers:** 2xx done; 429 or 5xx retried, after the Retry-After seconds when given, else 4 s doubling up to 5 min,
  and a batch is dropped after 5 failures in a row (the API asks for at most 5 tries); any other status is shown to
  the user with the server's text and the batch dropped. At most 1000 frames wait; the oldest go first.
- **Listener:** `PUT https://api.v2.sondehub.org/listeners`, plain JSON, every 15 minutes while the decoder runs on
  the user's own radio and Testing is off: `software_name`, `software_version`, `uploader_callsign`,
  `uploader_position` (`[lat, lon, 0]`, or null, which hides the station from the map), `uploader_radio`,
  `uploader_antenna`, `mobile: false`.

## Open questions
1. **No off-air check yet.** Every worked example was built from this spec; none was compared with a real capture or with
   the reference programs' output (only the iMet-54 bytes are real, and their decoded values match the field notes).
   Record IQ from each type and add it to `testdata/`.
   Still open: every worked example is now a unit test, and each type decodes synthetic IQ through the
   plugin; still no off-air capture.
2. **M10 symbol rate**: the reference notes a 2025 M10 variant at 9600 chips/s with L = 0x66 (byte 0 = 0x66). Its extra
   bytes are undocumented; the checksum rule (§2.3) should still hold. Try 9616 and 9600 (the slicer's clock loop
   probably absorbs the 0.2 % difference).
   Still open: one slicer at 9608 chips/s serves both (`m10.rs` `CHIP_RATE`); not tried on air.
3. **DFM model naming** from the serial channel number is a guess (Graw advise against relying on it); the DFM-17 vs
   DFM-09 split for channel A and C is heuristic. The DFM-17 also sends modes 3/4 — confirm which mode each model uses.
4. **RS92 position** needs a GPS pseudorange solver plus downloaded orbit data (fits the "download on request" rule, but
   is a project in itself). The RS92 is rarely flown now; decide whether it is worth it.
   Still open: the RS92 decoder emits serial and frame number only.
5. **RS92 Reed-Solomon index order** (§4.4) is inferred from how the reference fills its codeword; verify with a capture
   before relying on it. Not needed while the CRCs gate the blocks.
   Still open: RS is not used; the CRCs gate the blocks.
6. **Altitude reference** differs: ellipsoid for RS41, M10, M20, DFM mode 2; mean sea level for DFM modes 3/4 and
   iMet-54; unknown for iMet-4 (probably MSL). Decide whether the event should say which (e.g. an `alt_ref` field) or
   whether to convert with a geoid model. Difference ≈ 40–50 m in Denmark.
   Still open: altitude is reported as sent, with no `alt_ref` field and no conversion.
7. **iMet-54 checksum**: the reference has two CRC-32 attempts it is itself unsure of (one is a standard CRC-32,
   poly 0x04C11DB7, init 0, final XOR 0x63D60875, over bytes 00–33 with each 4-byte group reversed, compared with the u32
   BE at 34). Not used here; verify against captures before adding.
   Still open: not used; `imet54.rs` accepts a frame only if every codeword of bytes 00-33 is exact
   and the status bits agree.
8. **iMet-4 enhanced GPS packet (05)**: the reference's handling of its CRC position looks untested; this spec follows
   the InterMet document (CRC at 1C). iMet-4 time is assumed UTC.
   Still open: `imet4.rs` follows the InterMet layout (packet 05 is 30 bytes, CRC at 1C) and treats
   the time as UTC on the receiver's date; not checked on air.
9. **M20 humidity** has a published-by-hobbyists empirical formula (DF9DQ firmware) that uses a calibration word at
   2F–30; not included. M10 humidity likewise.
