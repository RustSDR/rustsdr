# Spec: GSM downlink (receive-only, broadcast only) + GSMTAP/pcap export

- **Spec author:** a spec author (read the references below). **Must not implement this spec.**
- **Scope:** demodulate a GSM **downlink** BCCH carrier, decode **System Information** (network identity only), and export decoded frames to a Wireshark-readable `.pcap` / live GSMTAP loopback. This is the **same boundary RustSDR's `cellscan` already respects** (network-level cell identity, nothing subscriber-specific).
- **Sources:** see §12. No GPL source code was copied or paraphrased line-by-line; Osmocom code was read for facts only (header layout, constants).

## Implementation status
- **Implemented in:** `plugins/channels/gsm` (`lib.rs` channel and `gsm`/`gsm_block` events, `si.rs` SI3/SI2 fields, `export.rs` GSMTAP and pcap, `privacy.rs`); the physical layer, SCH and CS-1 decoding and the MCC/MNC/LAC/CI parse are reused from `plugins/channels/cellscan/src/gsm.rs`. Export UI and live loopback: `crates/sdr-app/src/ui/gsm.rs`; `rustsdr calibrate --gsmtap` in `crates/sdr-server/src/calibrate.rs` also sends BCCH blocks as GSMTAP.
- **Done:** §0 privacy rules (no TCH path, PCH never exportable, salted hash helper); §1 FCCH, SCH (BSIC, FN) and the C0 TS0 BCCH block (§2.2, §2.3); §3 SI3 (CI, LAI, CCCH config, BS-AG-BLKS-RES, BS-PA-MFRMS, T3212, MS-TXPWR-MAX-CCH, RXLEV-ACCESS-MIN), SI4 (LAI) and SI2 neighbours; §4 GSMTAP v2 header; §5 classic pcap in mode A and B, µs or ns; §6.1 live GSMTAP to 127.0.0.1:4729.
- **Partial:** SI2 neighbours only in the bitmap-0 format. GSMTAP `signal_dbm` and `snr_db` are written as 0 by the app.
- **Not implemented:** SI1, SI2bis/2ter/2quater, SI13, cell options, RACH control, GPRS indicator, CCCH/PCH statistics, measured RX level per neighbour, operator names; no other decoder feeds the mode B sink yet (§6.2), and the UI has no decoder checklist (§7).
- **Viterbi:** the K = 5 rate-1/2 decoder for SCH and BCCH is `cellscan`'s own; the K = 7 decoder in `crates/sdr-dsp/src/viterbi.rs` does not apply.
- **Tests:** `gsm/src/lib.rs`: `decodes_broadcast_cell_and_exports_pcap`, `conformance`; `si.rs`: `si3_params_round_trip`, `si2_neighbour_bitmap_round_trip`; `export.rs`: `gsmtap_header_bytes_match_spec`, `pcap_global_header_bytes`, `pcap_record_header_bytes`, `eth_ip_udp_lengths_and_checksum`, `mode_a_record_is_bare_gsmtap_mode_b_is_wrapped`, `paging_is_never_exported`, `mode_a_drops_non_gsm_mode_b_keeps_it`; `privacy.rs`: `salt_is_random_per_run_and_deterministic_within_a_run`, `leaks_identity_catches_forbidden_fields`; `cellscan/src/gsm.rs`: `sch_round_trip`, `block_round_trip_and_si`, `viterbi_corrects_errors`, `training_sequences_are_cyclic`. All on synthetic signals.
- **Deviations from this spec:** none known beyond the partial items above.
- **`shortcut:` limits in the code:**
  - `gsm/src/si.rs`: SI2 neighbour list in bitmap-0 format only; range and variable-bitmap formats not decoded.
  - `gsm/src/export.rs`: mode B ports for ADS-B/AIS/POCSAG show as raw UDP in stock Wireshark.
  - `cellscan/src/gsm.rs`: Fire code detects errors only, no correction.
  - `cellscan/src/gsm.rs`: no MLSE equaliser; one complex gain from the training sequence per burst.
  - `cellscan/src/lte.rs` (LTE side of `cellscan`, not this spec): below about 10 dB SNR a block can pick the wrong 200 Hz multiple.

---

## 0. Privacy rules — READ FIRST, these are hard constraints

These override any feature request. If a rule here conflicts with something else in this spec, this section wins.

1. **Broadcast / signalling only.** Decode only the unencrypted downlink control channels: FCCH, SCH, BCCH, and (for cell statistics only) CCCH. Nothing else.
2. **Never decode voice or user data.** TCH (traffic channels), SMS, and all dedicated-channel content are A5-ciphered and out of scope. The decoder must not contain a TCH/speech path. Do not implement A5 decryption.
3. **No subscriber identities in the clear.** IMSI and TMSI appear only on the paging channel (PCH) and on dedicated channels. The broadcast path (FCCH/SCH/BCCH/SI) contains **no** subscriber identity, so the primary decoder never sees one. If the CCCH/PCH is parsed at all (only to count paging load, never required), any Mobile Identity IE (IMSI/TMSI, TS 24.008 §10.5.1.4) **must be salted-hashed or dropped at the point of parse**, before it reaches any buffer, log, UI, or export. Cleartext IMSI/TMSI is never stored, shown, logged, or written to pcap.
4. **No paging-target tracking.** Do not correlate a hashed identity across time, cells, or captures. Do not count or alert on a specific identity. The hash exists only to deduplicate within a single short statistics window and must use a per-run random salt that is discarded at exit.
5. **Export obeys the same boundary.** The GSMTAP/pcap export carries only SI/BCCH L3 messages (and the other RustSDR decoders' own frames). It must not be used to dump PCH paging payloads.

A reviewer should be able to grep the implementation and find **no** code path that emits a cleartext TMSI/IMSI and **no** TCH audio path.

---

## 1. Physical layer

### 1.1 Carrier and modulation (TS 45.004, TS 45.005)

| Parameter | Value |
|---|---|
| Channel spacing | 200 kHz |
| Modulation | GMSK, BT = 0.3 |
| Modulation (symbol) rate | 1625/6 kbit/s = **270.833 kbit/s** (1 bit/symbol) |
| Bit period | 48/13 µs ≈ 3.692 µs |
| Downlink bands (primary) | GSM900 935–960 MHz, E-GSM 925–960 MHz, DCS1800 1805–1880 MHz, PCS1900 1930–1990 MHz, GSM850 869–894 MHz |

GMSK here can be received as MSK-approximate: after down-conversion and filtering, differential/Viterbi demodulation recovers the bit stream. For FCCH detection a plain FM/phase discriminator is enough (see §1.4). The downlink is **continuous** on the BCCH carrier (power is constant — dummy bursts fill idle slots), which is what makes it findable.

### 1.2 TDMA frame / timeslot / burst hierarchy (TS 45.002)

- **Timeslot (burst period):** 156.25 bit periods ≈ 576.9 µs.
- **TDMA frame:** 8 timeslots (TN 0..7), 60/13 ms ≈ 4.615 ms.
- **51-multiframe (control):** 51 TDMA frames ≈ 235.4 ms — used on the BCCH/CCCH carrier (C0, TS0).
- **26-multiframe (traffic):** 26 TDMA frames — TCH; out of scope.
- **Superframe:** 1326 TDMA frames (6.12 s) = 51×26 = 26×51.
- **Hyperframe:** 2048 superframes = 2 715 648 TDMA frames ≈ 3 h 28 m 53.76 s. The frame number (FN) counts 0 … 2 715 647 within the hyperframe; it is the input to ciphering (not used here) and to the burst→logical-channel mapping.

### 1.3 Burst types (TS 45.002 §5.2), 156.25 bits each

| Burst | Layout (bits) |
|---|---|
| **Normal (NB)** | 3 tail · 57 data · 1 stealing · 26 training · 1 stealing · 57 data · 3 tail · 8.25 guard |
| **FCCH** | 3 tail · 142 fixed (all 0) · 3 tail · 8.25 guard |
| **SCH** | 3 tail · 39 data · 64 extended training · 39 data · 3 tail · 8.25 guard |
| **Dummy** | 3 tail · 58 fixed bits · 26 training (TSC 0) · 58 fixed bits · 3 tail · 8.25 guard — fills idle TS0 so C0 power stays constant |
| **Access (RACH)** | uplink only — out of scope |

The all-zero FCCH payload, passed through GMSK, radiates a **pure tone at +1625/24 kHz ≈ +67.708 kHz** above the carrier centre (continuous positive phase rotation). This is the anchor for frequency/timing lock.

### 1.4 Finding and locking a BCCH carrier

1. **Power scan.** Step across the band in 200 kHz steps; measure power per ARFCN. Candidate C0 carriers show steady (non-bursty) power because of dummy-burst filling.
2. **FCCH detect.** On a candidate, look on TS0 for the +67.708 kHz tone (narrowband energy / constant phase-slope over ≥142 bits). FCCH occurs in frames **0, 10, 20, 30, 40** of the 51-multiframe. Detecting it yields the **carrier frequency error** (tone offset vs. the ideal 67.708 kHz → ppm/LO correction) and the **burst/frame timing** (tone start → TS0 start).
3. **SCH decode.** The SCH burst is in the frame **immediately after** each FCCH (frames 1, 11, 21, 31, 41). Its 64-bit extended training sequence gives fine symbol timing; its 25 content bits (after decode, §1.5) give the **reduced TDMA frame number** (T1/T2/T3′) → full FN, and the **BSIC**. BSIC = NCC (3 bits, PLMN colour) + BCC (3 bits, base-station colour). The **BCC selects which of the 8 training sequences (TSC 0..7)** the cell uses on its normal bursts — needed to equalise BCCH bursts.
4. **Locked.** With FN and TSC known, the 51-multiframe TS0 map (§2.2) tells which bursts carry BCCH vs CCCH; demodulate those normal bursts.

### 1.5 Training sequences & SCH coding

- 8 normal-burst training sequences, 26 bits each (TS 45.002 Table 5.2.3). The cell advertises its index via BSIC/BCC.
- **SCH channel coding (TS 45.003 §4.7):** 25 info bits → +10 parity (CRC, polynomial per TS 45.003) → +4 tail → 39 bits → rate-1/2 convolutional (K=5, G0 = 1+D³+D⁴, G1 = 1+D+D³+D⁴) → 78 coded bits → placed as the two 39-bit halves of the SCH burst. Decode = Viterbi + CRC check.

---

## 2. Logical channels — the broadcast path (TS 45.002, TS 44.018)

### 2.1 Channels in scope

| Channel | Direction | Role | In scope? |
|---|---|---|---|
| FCCH | DL | Frequency correction tone | yes (lock) |
| SCH | DL | FN + BSIC synchronisation | yes (lock) |
| BCCH | DL | Broadcast control — **System Information** | **yes (primary)** |
| CCCH/PCH | DL | Paging | statistics only; identities hashed/dropped (§0) |
| CCCH/AGCH | DL | Access grants | not decoded |
| RACH | UL | Random access | out of scope (uplink) |
| SACCH/SDCCH/TCH/FACCH | — | dedicated / ciphered | **out of scope** |

### 2.2 TS0 51-multiframe downlink map (non-combined BCCH, TS 45.002 §7 Table 3)

Frame-in-multiframe (0..50): `F S B B B B C C C C F S C C C C C C C C F S C C C C C C C C F S C C C C C C C C F S C C C C C C C C idle`
where `F`=FCCH, `S`=SCH, `B`=BCCH, `C`=CCCH (PCH/AGCH). The 4 `B` frames (2,3,4,5) carry one SI message block (one L2/L3 frame interleaved over the 4 bursts). In the **combined** configuration (BCCH+CCCH+SDCCH/4) some `C` slots are replaced by SDCCH/SACCH — those are dedicated and out of scope; the `B` (BCCH) block is still read the same way.

### 2.3 BCCH/CCCH channel coding (CS-1, TS 45.003 §4.1)

One L3 message = **23 octets = 184 bits** (a full BCCH L2 frame). Coding chain:
184 info bits → + 40 parity (Fire code, g(D) = (D²³+1)(D¹⁷+D³+1)) → + 4 tail → 228 bits → rate-1/2 convolutional (same K=5 polynomials as SCH) → **456 coded bits** → **diagonal interleaving over 4 consecutive normal bursts** (each burst carries 2×57 data bits; a block spans 4 bursts). Decode = de-interleave 4 bursts → Viterbi → Fire-code parity check → 23-octet L3 message.

---

## 3. Decodable content — System Information (BROADCAST ONLY)

SI messages are RR messages (TS 44.018 §9.1.3x) broadcast on BCCH. The following are downlink broadcast and in scope. Fields listed are the network-identity data the cell-info panel shows and the pcap carries.

| Message | Key decodable fields |
|---|---|
| **SI 1** | Cell Channel Description (ARFCNs used in the cell), RACH Control Parameters |
| **SI 2** | BCCH Allocation (BA) — neighbour-cell BCCH ARFCN list; NCC permitted; RACH Control |
| **SI 2bis / 2ter / 2quater** | Extended / UTRAN / E-UTRAN neighbour ARFCN lists, measurement params |
| **SI 3** | **Cell Identity (CI)**; **LAI = MCC + MNC + LAC**; Control Channel Description (BS-AG-BLKS-RES, BS-PA-MFRMS, CCCH config, **T3212** periodic-update timer); Cell Options; Cell Selection Params (RXLEV-ACCESS-MIN, MS-TXPWR-MAX-CCH); RACH Control; SI3 rest octets (GPRS indicator, etc.) |
| **SI 4** | LAI; Cell Selection Params; RACH Control; optional CBCH description |
| **SI 13** | GPRS cell options / routing (when GPRS present) |

> SI 5/5bis/5ter/6 are sent on **SACCH of a dedicated channel**, not on BCCH — out of scope (would require a dedicated, possibly ciphered, connection).

**Derived cell record (what the app keeps):** ARFCN (C0), BSIC (NCC/BCC), MCC, MNC, LAC, Cell ID, RXLEV-ACCESS-MIN, MS-TXPWR-MAX-CCH, T3212, CCCH config (combined?), GPRS supported?, neighbour ARFCN list (with measured RX level per ARFCN when available). All of this is network infrastructure data, never subscriber data.

---

## 4. GSMTAP export (framing)

GSMTAP is Osmocom's UDP-payload wrapper for tapped radio frames; Wireshark dissects it natively. RustSDR emits every exportable decoded frame as a GSMTAP packet (where a GSMTAP type fits) or as a plain UDP payload (other decoders, §6.3), then either sends it as a UDP datagram to a live listener (§6.2) or writes it into a pcap record (§5).

### 4.1 GSMTAP v2 header — 16 bytes, network byte order (big-endian)

`GSMTAP_VERSION = 0x02`, `hdr_len = 4` (counts 32-bit words → 16 bytes). Fields in order:

| Off | Size | Field | Meaning / value for GSM SI |
|---|---|---|---|
| 0 | u8 | `version` | 0x02 |
| 1 | u8 | `hdr_len` | 0x04 (4 × 32-bit words = 16 bytes) |
| 2 | u8 | `type` | `GSMTAP_TYPE_UM` = 0x01 |
| 3 | u8 | `timeslot` | TN (0 for BCCH on C0) |
| 4 | u16 | `arfcn` | ARFCN; **bit 15 = PCS flag, bit 14 = uplink flag** (0 for downlink), bits 13..0 = ARFCN |
| 6 | i8 | `signal_dbm` | received level, dBm |
| 7 | i8 | `snr_db` | SNR, dB |
| 8 | u32 | `frame_number` | GSM FN of the block |
| 12 | u8 | `sub_type` | logical channel, see §4.2 |
| 13 | u8 | `antenna_nr` | 0 |
| 14 | u8 | `sub_slot` | 0 for BCCH |
| 15 | u8 | `res` | 0 (RFU) |

Payload after the header = the decoded **23-octet L3 SI message** (for `GSMTAP_TYPE_UM`). The destination UDP port for GSMTAP is **4729** (`GSMTAP_UDP_PORT`); Wireshark auto-dissects UDP/4729 as gsmtap.

### 4.2 `sub_type` (channel) values used (GSMTAP_CHANNEL_*)

| Channel | Value |
|---|---|
| UNKNOWN | 0x00 |
| **BCCH** | 0x01 |
| **CCCH** | 0x02 |
| AGCH | 0x04 |
| PCH | 0x05 |
| (SACCH flag, ORed) | 0x80 |

Only BCCH (0x01) and CCCH (0x02) are produced by the in-scope path. (Full GSMTAP type/channel enums recorded in §12 source notes; we emit only these.)

---

## 5. pcap file format (what gets written to disk)

Classic libpcap (`.pcap`). A file = one 24-byte global header, then N records (16-byte record header + bytes).

### 5.1 Global header (24 bytes)

| Off | Size | Field | Value |
|---|---|---|---|
| 0 | u32 | magic | `0xa1b2c3d4` (µs timestamps) — endianness of the whole file is inferred from this magic by the reader |
| 4 | u16 | version_major | 2 |
| 6 | u16 | version_minor | 4 |
| 8 | i32 | thiszone | 0 (UTC) |
| 12 | u32 | sigfigs | 0 |
| 16 | u32 | snaplen | e.g. 262144 |
| 20 | u32 | network | **link-type**, see §5.3 |

(Use magic `0xa1b23c4d` instead if nanosecond timestamps are chosen; then the `ts` fractional field is nanoseconds.)

### 5.2 Record (packet) header (16 bytes), before each packet

| Off | Size | Field |
|---|---|---|
| 0 | u32 | ts_sec |
| 4 | u32 | ts_usec (or ts_nsec if nanosecond magic) |
| 8 | u32 | incl_len (bytes captured in file) |
| 12 | u32 | orig_len (original length) |

### 5.3 Link types and the two export modes

A classic `.pcap` has **one** link-type for the whole file. RustSDR offers two modes:

- **Mode A — GSM-only, native.** `network = LINKTYPE_GSMTAP_UM = 217`. Each record body is the **bare GSMTAP packet** (16-byte GSMTAP header + L3 payload, no Ethernet/IP/UDP). Wireshark dissects it directly as gsmtap. Simplest; use when the pcap holds only GSM frames.
- **Mode B — mixed decoders.** `network = LINKTYPE_ETHERNET = 1`. Each record body is a **synthetic Ethernet(14) + IPv4(20) + UDP(8) + payload** frame, with the UDP destination port selecting the dissector:
  - GSM SI → UDP/4729, payload = GSMTAP packet → Wireshark dissects gsmtap.
  - Other RustSDR decoders → their own ports (§6.3).

  The synthetic Eth/IP/UDP headers use fixed local MACs (e.g. `02:00:00:00:00:00`), `127.0.0.1`→`127.0.0.1`, correct lengths and IPv4 header checksum; UDP checksum may be 0 (allowed for IPv4). This is the only way one classic-pcap file can carry GSM plus ADS-B/AIS/POCSAG together and still open in stock Wireshark.

> Link-type numbers are from the IANA/tcpdump registry: `LINKTYPE_GSMTAP_UM`=217, `LINKTYPE_ETHERNET`=1, `LINKTYPE_LINUX_SLL`=113, `LINKTYPE_RAW`=101, `LINKTYPE_IPV4`=228.

---

## 6. Live loopback and multi-decoder feed

### 6.1 Live GSMTAP

Instead of (or alongside) writing a file, send each GSMTAP packet as a UDP datagram to **127.0.0.1:4729**. Run Wireshark on the loopback interface with filter `gsmtap` to watch SI arrive in real time — the standard Osmocom workflow. No pcap framing needed; the OS loopback supplies the IP/UDP headers.

### 6.2 Which decoders feed the export

The export is a sink shared by RustSDR decoders. GSM SI is one producer. ADS-B, AIS, and POCSAG decoders (already in RustSDR) can also push their decoded frames into the same `.pcap` / loopback.

Only GSM SI feeds the sink today. `export.rs` has `Frame::Other { port, bytes }` for other decoders in mode B (tested by `mode_a_drops_non_gsm_mode_b_keeps_it`), but no decoder produces one yet.

### 6.3 Non-GSM payloads

GSMTAP has no native type for ADS-B/AIS/POCSAG, so in **Mode B** each is framed as UDP to its own localhost port and dissected in Wireshark via *Decode As* or a small Lua dissector:

| Decoder | Suggested UDP port | Payload |
|---|---|---|
| ADS-B (Mode S) | 30003-area or a chosen RustSDR port | raw Mode-S frame bytes (7 or 14 bytes) |
| AIS | chosen RustSDR port | NMEA `!AIVDM` sentence or raw AIS payload |
| POCSAG | chosen RustSDR port | decoded message bytes + metadata |

> Honest limit — `shortcut: stock Wireshark dissects GSM (4729) natively but shows ADS-B/AIS/POCSAG as raw UDP data; a bundled Lua dissector or Decode-As mapping is needed for pretty-printing those. Upgrade when users ask for native dissection.` These ports are a RustSDR convention, not a standard.

---

## 7. Views the app shows

Per project convention (tabs, not pop-ups; waterfall strip; Decode catalogue):

- **Cell-info panel** (main-area tab): current locked cell — ARFCN (C0) + band, BSIC (NCC/BCC), MCC/MNC (+ optional operator name from a download-only registry, never bundled), LAC, Cell ID, RXLEV-ACCESS-MIN, MS-TXPWR-MAX-CCH, T3212, CCCH config (combined/non-combined), GPRS supported, and a **neighbour list** (ARFCN + measured RX level). No identity fields, no "encryption cracked" affordance. A scan sub-view lists candidate C0 carriers across the band with power and lock state.
- **pcap export control** (in the same tab / Decode page): start/stop recording, file path, **mode toggle (A: GSMTAP-UM / B: Ethernet-mixed)**, **live-loopback toggle** (stream to 127.0.0.1:4729), timestamp precision (µs/ns), and a checklist of which decoders feed the sink. A one-line status shows packets written and current link-type.

---

## 8. Test vectors

Capture into `testdata/` (black-box, no GPL code):
- A short IQ recording of one BCCH carrier (public/known test cell or a recorded capture) → expected: locked ARFCN, BSIC, and decoded SI3 fields (MCC/MNC/LAC/CI).
- A golden `.pcap` produced by the exporter in Mode A and Mode B from the same SI block → verify byte-exact GSMTAP header (version 0x02, hdr_len 0x04, type 0x01, sub_type 0x01) and that Wireshark/`tshark -V` dissects it as gsmtap → GSM A-I/F RR System Information Type 3 with the expected cell identity.
- A self-check asserting: the SI parser, given a 23-octet SI3, never emits any field tagged as a Mobile Identity; and the pcap writer rejects any input frame whose channel is PCH/paging.

The self-check exists: `leaks_identity_catches_forbidden_fields` (plus a `debug_assert` on every `gsm` event) and `paging_is_never_exported`. The header bytes are checked by `gsmtap_header_bytes_match_spec` and the pcap tests in `export.rs`. Still missing: an off-air IQ recording and a `tshark -V` check of a golden file.

## 9. Open questions

1. GMSK equaliser depth: is simple differential demod + per-burst channel estimate from TSC enough for weak BCCH, or is a full MLSE Viterbi equaliser needed? (affects sensitivity, not the SI format.)
   Still open: the code uses the simple path (one complex gain per burst from the training sequence, `find_burst` in `cellscan/src/gsm.rs`, with a `shortcut:` note). It works on synthetic signals; no off-air test yet.
2. Mode-B port assignments for ADS-B/AIS/POCSAG — pick fixed numbers and ship a matching Lua dissector, or leave to user *Decode As*?
   **Resolved:** fixed ports in `export.rs` (ADS-B 30003, AIS 20400, POCSAG 20401, other 20499); no Lua dissector, users use *Decode As*.
3. pcapng (per-record link-type) would let one file mix native gsmtap and other link-types without the Ethernet wrapper — worth it, or keep classic pcap simplicity?
   **Resolved:** classic pcap kept, with the two link-type modes and a µs/ns choice (`write_pcap` in `export.rs`; tests `pcap_global_header_bytes`, `mode_a_record_is_bare_gsmtap_mode_b_is_wrapped`).

---

## 12. Sources read (all public; facts only)

- **3GPP TS 45.002** (GSM 05.02) — multiplexing and multiple access: burst types, multiframe/superframe/hyperframe, TS0 51-multiframe map, training sequences.
- **3GPP TS 45.004** (GSM 05.04) — GMSK modulation, BT=0.3, 270.833 kbit/s.
- **3GPP TS 45.003** (GSM 05.03) — channel coding: SCH and BCCH/CCCH (CS-1) Fire code + rate-1/2 convolutional + interleaving.
- **3GPP TS 45.005 / 45.010** — radio transmission/reception and synchronisation (FCCH tone, SCH timing).
- **3GPP TS 44.018** (GSM 04.08 RR) — System Information message formats (SI 1/2/2bis/2ter/2quater/3/4/13), rest octets, BSIC/LAI/CI fields.
- **3GPP TS 24.008** — Mobile Identity IE layout (referenced only to define what must be hashed/dropped; not decoded on the broadcast path).
- **GSMTAP header + constants** — Osmocom libosmocore `include/osmocom/core/gsmtap.h` (struct `gsmtap_hdr`, `GSMTAP_VERSION`=0x02, `GSMTAP_UDP_PORT`=4729, `GSMTAP_TYPE_*`, `GSMTAP_CHANNEL_*`). Read for the byte layout and constant values only; written here in our own words. No code copied.
- **gr-gsm / Osmocom receiver** — read only to confirm the BCCH→SI decode pipeline order (FCCH lock → SCH → BCCH CS-1 → L3). No source copied or paraphrased line-by-line.
- **pcap file format** — tcpdump.org / Wireshark wiki "libpcap file format" (global + record header layout, magic numbers).
- **Link-type registry** — tcpdump.org/linktypes.html: `LINKTYPE_GSMTAP_UM`=217, `LINKTYPE_ETHERNET`=1, etc.
