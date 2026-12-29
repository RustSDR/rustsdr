# Spec: TETRA (TMO) receive-only decoder

- **Spec author:** a spec author, from the public ETSI TETRA standards. **Must not implement this spec.** TETRA V+D (EN 300 392-2) and the TETRA speech codec (EN 300 395-2/-3) are open ETSI deliverables, free from etsi.org. The clean-room rule this spec was written under has since been lifted: the burst layouts, training sequences, coding tables and MAC layouts are now ported from osmo-tetra (AGPL-3.0-or-later) and the CMCE, SDS-TL and LIP layouts from dsd-neo (GPL-3.0-or-later); both are listed in `THIRD_PARTY.md`.
- **Sources:** (rows in `KNOWLEDGE.md` § Provenance)
  - ETSI EN 300 392-2 (TETRA V+D Air Interface): §5 (modulation, RRC filtering, π/4-DQPSK mapping), §8 (channel coding: CRC, RCPC mother code and puncturing, interleaving, scrambling), §9 (bursts, timeslots, frame/multiframe/hyperframe), §18 (MLE), §14 (CMCE: call control and SDS), §16 (MM), §21 (MAC PDUs, AACH access assignment), §22 (LLC).
  - ETSI EN 300 392-7 (Security): air interface encryption classes, TEA1–TEA4 identification, SCK/CCK/DCK key types, encryption-mode signalling. Read **only** to know what to detect and flag.
  - ETSI TS 100 392-18-1 (SDS-TL and LIP Location Information Protocol): SDS transport layer header, text messaging, long/short location report format.
  - ETSI EN 300 395-2 (TETRA speech codec, transmission and reception): ACELP frame, 137-bit/30 ms structure, bit classes, speech channel coding. EN 300 395-3: bit-exact fixed-point reference (public C) usable as the reference algorithm.
  - Black-box: two real-air control-channel captures of one cell (MCC 250, MNC 13, colour code 44) published Apache-2.0 by GopherTrunk (50 kHz and 144 kHz CS16), and a 72 kHz CU8 fixture of a second cell (MCC 228, MNC 8889) from dsd-neo's test data. None is stored in the repo; `real_tetra_recording` reads one on request.

## Implementation status
- **Implemented in:** `plugins/channels/tetra/src/` (`burst.rs` modem and burst sync, `coding.rs` type-1 to type-5 chain, `pdu.rs` MAC/CMCE/SDS/LIP, `acelp.rs` speech, `lib.rs` receiver and events, `synth.rs` encoders); demo scene in `plugins/devices/demo/src/scenes.rs`; UI tab in `crates/sdr-app/src/ui/tetra.rs`. CRC-16 comes from `sdr_dsp::crc::crc16_bits` (commit 0233ebb), the RRC pulse from `sdr_dsp::rrc_taps`.
- **Done:** RRC matched filter, differential detection with per-slot carrier-offset removal, either spectrum orientation; SB/NDB slot sync on the real training sequences and 510-bit burst maps, with phase-adjustment bits on transmit (§1); CRC-16, the K=5 mother code with rate 2/3 puncturing, soft-decision Viterbi, block interleaving, extended-colour-code scrambling, AACH RM(30,14) with nearest-codeword decoding (§2); SYNC, SYSINFO (main carrier, LA, AIE flag), ACCESS-ASSIGN traffic usage markers, MAC-RESOURCE with address, usage marker, encryption mode and channel allocation, several MAC PDUs per block, LLC basic link, MLE routing (§3); D-SETUP, D-TX GRANTED, D-RELEASE, D-SDS-DATA text (PIDs 2, 9, 130, 137) and LIP short reports (PID 10), D-STATUS (§4.2-4.3); D-NWRK-BROADCAST neighbour cells (MLE discriminator, table 18.2 / 18.47: each neighbour's cell id, main carrier number, sync flag, and MCC/MNC/LA when present); encryption detected, flagged and kept silent (§6). Checked on three real recordings: before this, the decoder found nothing in any of them; now it reads the cell identity from every one (80 SYNC and 105 SYSINFO in 1.5 s of the clean capture, 36 SYNC in 2 s of the marginal one, 231 SYNC and real D-SETUP / D-TX GRANTED PDUs in 6.5 s of the third).
- **Partial:** speech. Real TCH/S speech coding (class-based 8/12 and 8/18 rates, matrix interleaving) and real ACELP are not done, so a real cell's traffic stays silent. The demo cell sends its own 137-bit frames on the SCH/F coding in slots its AACH marks as traffic, and `acelp.rs` (self-made tables, see §4.5) synthesises them.
- **Not implemented:** MAC-FRAG/MAC-END reassembly and MAC-D-BLCK; LLC advanced link; SDS-TL store-and-forward addressing, reports and acks; GSM 7-bit and non-Latin-1 8-bit text codings; D-CONNECT, D-ALERT, D-CALL PROCEEDING, D-TX CEASED; D-NWRK-BROADCAST-EXTENSION (channel classes / sectored channel detail); STCH handling inside traffic slots; uplink.
- **Tests:** `plugins/channels/tetra/src/tests.rs` (`scene_decodes_end_to_end`, `encryption_mode_flagged_never_parsed`, `conformance`, and `real_tetra_recording`, ignored, reading `RUSTSDR_TETRA_IQ`, `RUSTSDR_TETRA_RATE`, `RUSTSDR_TETRA_FORMAT`); `coding.rs` (`crc_detects_single_flip`, `blocks_round_trip_and_correct_errors`, `scrambling_seed_layout`, `interleaver_is_a_permutation`, `aach_corrects_three_errors`); `pdu.rs` (`sync_sysinfo_round_trip`, `access_assign_marks_traffic`, `cmce_round_trips`, `encryption_mode_blocks_payload`); `burst.rs` (`phase_adjustment_closes_the_range`, `slots_round_trip_off_air`); `acelp.rs` (`frame_makes_240_samples`, `bad_frame_is_muted`); the demo test `tetra_cell_sds_and_encrypted`.
- **Deviations from this spec:** SSIs are shown as per-session labels ("SSI #N"), not raw numbers, and LIP positions are rounded to 0.01 degree (about 1 km, `accuracy_m` 1000) (commit 8ee7c46; see §4.4, §5, §8). An encrypted MAC-RESOURCE is reported as an encrypted call only when it assigns a traffic usage marker, so an AIE cell does not flood the list.
- **`shortcut:` limits in the code:**
  - `lib.rs`: group SSIs are labelled too; MAC fragments are skipped.
  - `pdu.rs`: store-and-forward SDS-TL not read; 8-bit codings other than Latin-1 shown as Latin-1, GSM 7-bit not decoded.
  - `acelp.rs`: simplified quantiser tables, no post-filter; assumed bit allocation.

## Scope

Receive-only, **downlink only**, **unencrypted only**. Decode the continuous downlink of a TETRA base station (MS→BS uplink bursts are not needed for any content here and are out of scope). Recover:

- Cell / network information: MCC, MNC, colour code, Location Area, carrier/band, neighbour cells, advertised services, and whether air-interface encryption is on.
- Call control (CMCE): call setup, transmit grants, releases, and the talking-party identities (SSI/GSSI).
- SDS: status messages, text SDS (with and without SDS-TL), and LIP position reports (latitude/longitude).
- Unencrypted ACELP voice, synthesised to 8 kHz PCM.

**Never decoded, on purpose:** anything carried under air-interface encryption (AIE: TEA1–TEA4) or end-to-end encryption; SNDCP packet-data payloads; authentication material; uplink traffic. The project's mobile-network rule applies — system/broadcast information and the signalling needed to follow a call, nothing more. Encryption is **detected and flagged, never decrypted or bypassed** (see §6, a hard rule).

TETRA carries professional/dispatch group identities (SSI/GSSI) in clear in the signalling; ~~these are shown in the call and SDS lists as decodable content, the same way the trunking decoder shows radio/talkgroup IDs~~. The implementation shows them as per-session labels ("SSI #N"), not raw numbers, as a privacy choice (commit 8ee7c46). No key is ever derived, guessed or applied.

---

## 1. Physical layer (EN 300 392-2 §5, §9)

| Item | Value |
|---|---|
| Modulation | π/4-DQPSK (differential), Gray-mapped dibits |
| Symbol rate | 18 000 symbols/s → 36 kbit/s gross (2 bits/symbol) |
| Pulse shaping | root-raised-cosine, roll-off α = 0.35, on both TX and RX (matched filter) |
| Channel spacing | 25 kHz (TETRA 1) |
| Phase changes | each dibit advances the carrier phase by one of {+π/4, +3π/4, −3π/4, −π/4}; the absolute constellation alternates between two QPSK sets offset by π/4 (hence "π/4") |

Dibit→phase-change mapping is a fixed Gray table (dibit `00,01,11,10` ↔ one of the four increments). The assignment (b1 b2 → phase change) is 00 → +π/4, 01 → +3π/4, 10 → −π/4, 11 → −3π/4; a receiver that gets the spectrum mirrored sees every change negated, so the decoder tries both orientations on the synchronisation training sequence.

### Timing hierarchy (§9.3)

| Unit | Size | Duration |
|---|---|---|
| Timeslot (TN) | 255 symbols = 510 modulation bits | 85/6 ms ≈ 14.167 ms |
| TDMA frame | 4 timeslots (TN 1–4) | ≈ 56.67 ms |
| Multiframe | 18 TDMA frames (FN 1–18) | ≈ 1.02 s |
| Hyperframe | 60 multiframes (MN 1–60) | ≈ 61.2 s |

- **Frame 18** of every multiframe is the control frame: it carries common control / synchronisation, not circuit-mode traffic. A call's traffic in a given slot pauses in frame 18.
- The BS transmits **continuously** on the downlink (even when idle it sends fill/signalling), so there is no per-burst ramp to detect; sync is by correlation against training sequences, not by energy edges.

### Burst types (§9.4)

The downlink is a stream of 510-bit timeslots. Two downlink burst types matter:

**Normal continuous downlink burst (NDB)** — carries two independent half-slot payloads around a training sequence:

| Field | Approx length (bits) | Carries |
|---|---|---|
| Phase adjustment | 2 | — |
| Scrambled block 1 (BKN1) | 216 | first half of SCH/F, or a full SCH/HD / STCH / TCH block |
| Broadcast block (AACH) | 30 | access-assignment (slot usage), as two 15-bit halves flanking the training sequence |
| Normal training sequence (NTS) | 22 | burst sync + channel estimation; NTS1 = no stealing, NTS2 = block 2 stolen for signalling (STCH) |
| Scrambled block 2 (BKN2) | 216 | second half of SCH/F, or a second SCH/HD / TCH block |

**Synchronisation continuous downlink burst (SB)** — sent at least once per multiframe; lets a cold receiver find frequency, bit timing and frame alignment:

| Field | Approx length (bits) | Carries |
|---|---|---|
| Phase adjustment | 2 | — |
| Frequency correction field | 80 | a fixed tone-like pattern: coarse frequency-offset and burst detection |
| Scrambled block 1 (SB block) | 120 | **BSCH** (the SYNC PDU) — scrambled with the *default* sequence (see §4) so it is decodable before the colour code is known |
| Synchronisation training sequence (STS) | 38 | burst sync |
| Broadcast block (AACH) | 30 | access-assignment |
| Scrambled block 2 (BKN2) | 216 | **BNCH** (SYSINFO) or other SCH/HD, scrambled with the cell colour code |

Bit positions in the 510-bit slot: SB — BSCH at 94 (120 bits), sync training sequence y at 214 (38), AACH at 252 (30), block 2 at 282 (216); NDB — block 1 at 14 (216), AACH at 230 (14) and 266 (16) around the training sequence at 244 (22 bits: n for one full-slot block, p for two half-slot blocks), block 2 at 282 (216). The patterns are in `burst.rs`.

### Burst synchronisation (receiver)

1. Resample to 8 samples a symbol; matched RRC filter; one-symbol differential products.
2. Correlate them against the sync training sequence y (its magnitude, so the carrier offset does not matter) to find an SB and the slot boundary.
3. Then read slot by slot: each slot is re-timed (± 3 samples) on whichever of y, n or p matches best, which also tells SB, full-slot NDB and half-slot NDB apart; the carrier offset is measured per slot with the 4th power of the phase changes. Four slots in a row without a training sequence send the receiver back to step 2. The colour code from the first decoded SYNC fixes the scrambling for all other blocks on the cell.

---

## 2. Channel coding (EN 300 392-2 §8)

Each logical-channel block runs the same pipeline. ETSI bit-stage names:

```
type-1  (logical-channel payload, from the MAC)
  → + block code (CRC or Reed-Muller)         → type-2
  → RCPC convolutional encode (mother 1/4, punctured)  → type-3
  → interleave                                 → type-4
  → scramble (⊕ colour-code sequence)          → type-5  (to the modulator)
```

**Block code (type-1 → type-2).** Signalling blocks append a **16-bit CRC** (CRC-CCITT, generator x¹⁶+x¹²+x⁵+1) plus 4 tail bits (to flush the convolutional encoder). The AACH broadcast block instead uses a **(30,14) Reed-Muller** code (14 info bits → 30 bits), no separate CRC. The CRC runs MSB first from 0xFFFF and is sent inverted; over a block and its CRC the register ends at 0x1D0F.

**RCPC convolutional code (type-2 → type-3).** One mother code for all channels: **16-state, constraint length K=5 (4 memory), mother rate 1/4**, four generator polynomials. Per-channel puncturing turns it into rate 2/3 (most signalling) or the 8/12 and 8/18 rates used by speech. Generators: G1 = 1+D+D⁴, G2 = 1+D²+D³+D⁴, G3 = 1+D+D²+D⁴, G4 = 1+D+D³+D⁴. Rate 2/3 keeps the 1st, 2nd and 5th of every 8 mother bits. A soft-decision Viterbi decoder is the receiver.

**Interleaving (type-3 → type-4).** Block interleaving over a single block for signalling: a fixed permutation i = f(k) over the block length (e.g. 120, 216, 432). Traffic uses interleaving spread over N blocks (N = 4 or 8) — a matrix interleaver giving time diversity across timeslots. The signalling permutation sends type-3 bit i (1-based) to 1 + (a·i mod K): a = 11 for K = 120, 101 for 216, 103 for 432.

**Scrambling (type-4 → type-5).** Bit-wise XOR with a pseudo-random sequence generated from the cell's **extended colour code** (derived from MCC, MNC and the 6-bit colour code) clocked through an LFSR. **BSCH uses colour code = 0** (the default seed), which is why the SYNC PDU is readable before the cell identity is known; every other block uses the cell's real colour code taken from that SYNC. The seed is (MCC·2²⁰ + MNC·2⁶ + colour code)·4 + 3 (3 alone for the BSCH); the LFSR is 32 stages with taps 32 26 23 22 16 12 11 10 8 7 5 4 2 1.

### Per-channel parameters (structure; confirm widths/indices in §8)

| Logical channel | type-1 bits | block code | conv rate | type-5 bits | scrambling |
|---|---|---|---|---|---|
| BSCH (SYNC) | 60 | 16-bit CRC + 4 tail | 2/3 | 120 | default (CC=0) |
| AACH | 14 | RM(30,14) | — | 30 | colour code |
| BNCH / SCH/HD | 124 | 16-bit CRC + 4 tail | 2/3 | 216 | colour code |
| STCH | 124 | 16-bit CRC + 4 tail | 2/3 | 216 | colour code |
| SCH/F | 268 | 16-bit CRC + 4 tail | 2/3 | 432 (BKN1+BKN2) | colour code |
| TCH/7.2 (data) | 432 | none | none (uncoded) | 432 | colour code |
| TCH/S (speech) | 137/frame | class-based CRC | 8/12 + 8/18 | 432/slot | colour code |

(the signalling rows are implemented and confirmed on real recordings; the TCH rows are not implemented.)

---

## 3. Logical channels, MAC, LLC, MLE (§21, §22, §18)

### From bursts to blocks
- The **AACH** in every downlink burst (§21.4.7, ACCESS-ASSIGN) tells the receiver what each downlink slot carries and the uplink grant for that slot: a header plus two usage fields. The *downlink usage marker* ties a traffic slot to a particular call, and the uplink field marks a slot as granted/common/reserved. This is how the decoder knows which slots in the frame are a call's traffic and which are signalling — **follow a call by tracking its usage marker through AACH.**
- NTS1 vs NTS2 in an NDB tells whether BKN2 is still traffic (TCH) or was *stolen* for signalling (STCH).

### MAC PDUs (§21.4)
The type-1 payload of SCH blocks is a MAC PDU. The ones we read:
- **SYNC** (on BSCH): colour code, timeslot/frame/multiframe number, sharing mode, reserved-frame info, plus an appended **D-MLE-SYNC** (MCC, MNC, neighbour-cell and cell-service flags).
- **SYSINFO** (on BNCH): main carrier number, frequency band, offset, duplex spacing, access parameters, plus appended **D-MLE-SYSINFO** (Location Area, subscriber class, service-details flags including the **air-interface-encryption flag**).
- **MAC-RESOURCE**: the normal downlink signalling PDU — address type + addressed **SSI**, length indicator, an **encryption-mode field**, and the TM-SDU (the LLC PDU). `MAC-FRAG`/`MAC-END` carry fragmented TM-SDUs across slots.
The field layouts are in `pdu.rs`.

### LLC (§22) and MLE (§18)
- **LLC** basic-link PDUs (BL-ADATA / BL-DATA / BL-UDATA, with N(R)/N(S) sequence numbers) wrap the layer-3 PDU; for decode we mainly strip the LLC header and hand the TL-SDU up.
- **MLE** carries a protocol discriminator that routes the SDU to **MM**, **CMCE** or **SNDCP** (and MLE's own D-MLE-* sync/sysinfo/announce). SNDCP is not decoded.

---

## 4. Decodable content (unencrypted only)

### 4.1 Cell / network info
From SYNC + SYSINFO (via D-MLE-SYNC / D-MLE-SYSINFO):
- **MCC** (10 bits), **MNC** (14 bits), **colour code** (6 bits), **Location Area** (14 bits).
- Main carrier number + frequency band + offset + duplex spacing → the cell's RF channel and the matching uplink.
- **Neighbour cells** (D-MLE broadcast / D-NWRK-BROADCAST): neighbour carrier numbers, LA and cell-reselection parameters.
- Service-detail flags: registration/deregistration required, priority cell, migration, voice/circuit-data/SNDCP support, and **air-interface encryption on/off**.

### 4.2 Call control (CMCE, §14)
CMCE PDUs on SCH carry call setup and grants. Key downlink PDUs:
| PDU | Content shown |
|---|---|
| D-SETUP | call identifier, basic service (speech/data, simplex/duplex, encryption flag), **calling-party SSI**, optional called-party address |
| D-CONNECT / D-CONNECT ACK | call identifier, transmission grant |
| D-TX GRANTED / D-TX CEASED | **currently-transmitting-party SSI** + usage marker (→ which traffic slot) |
| D-ALERT, D-CALL PROCEEDING | call progress |
| D-RELEASE | call cleared (disconnect cause) |

The usage marker in a grant is the link to the traffic slots followed via AACH (§3).

### 4.3 SDS and SDS-TL (CMCE D-SDS-DATA; TS 100 392-18-1)
`D-SDS-DATA` carries: calling-party SSI, called-party SSI/GSSI, and user data prefixed by a **protocol identifier (PID)**:
- PID **0x02** simple text messaging (no transport layer); **0x82** text with **SDS-TL** header.
- PID **0x0A** location (LIP).
- Status messages arrive as `D-STATUS` with a pre-coded 16-bit status value (e.g. emergency), shown by value.

**SDS-TL** (TS 100 392-18-1): message-type (4 bits), delivery-report-request flag, **message reference**, optional forward address/validity, then the user payload. For text, the payload begins with a **text-coding scheme** octet (7-bit GSM alphabet, 8-bit ISO-8859-x, or 16-bit UCS-2) followed by the characters.

**LIP position report** (TS 100 392-18-1): PDU type (short/long location report), then **longitude** and **latitude** as two's-complement fractions of ±180°/±90° (short report: PDU type 2, time elapsed 2, longitude 25, latitude 24 bits), plus position error, horizontal velocity and direction-of-travel. Decoder outputs decimal degrees + accuracy; these go on the map.

### 4.4 Identities (SSI)
- **SSI**: 24-bit Short Subscriber Identity (individual = ISSI, group = GSSI). Full identity **ITSI = MCC + MNC + SSI**.
- ~~Shown in the call and SDS lists as the from/to parties (decodable content).~~ The implementation shows each SSI as a per-session label "SSI #N" (numbered in order of first sight, `Receiver::ssi` in `lib.rs`), never the raw number, as a privacy choice (commit 8ee7c46). No identity is ever used to derive keys.

### 4.5 ACELP voice (EN 300 395-2 / -3)
TETRA speech is ACELP (algebraic CELP):
| Item | Value |
|---|---|
| Sampling | 8 kHz, narrowband |
| Frame | 30 ms = 240 samples, split into 4 subframes of 7.5 ms (60 samples) |
| Net rate | 137 bits/frame ≈ 4.567 kbit/s (carried as TCH/S 7.2 kbit/s after channel coding) |

Per-frame bit allocation (shape; exact field widths in EN 300 395-2 §5 Tables — **[verify]**):
- **LPC**: 10th-order short-term predictor sent as line-spectral pairs, split vector-quantised, one set per 30 ms frame (~26 bits), interpolated across subframes.
- **Per subframe (×4)**: adaptive-codebook (pitch) lag (absolute in subframes 1 & 3, delta in 2 & 4) + adaptive gain; algebraic fixed-codebook pulse positions and signs + fixed-codebook gain.

**Synthesis (decoder):** build excitation = adaptive-codebook (pitch) vector + algebraic-codebook vector, each scaled by its gain; filter through the interpolated 1/A(z) LP synthesis filter; apply the standard adaptive post-filter; output 8 kHz PCM. Channel coding maps the 137 bits into class-0 (unprotected), class-1 (CRC-protected + convolutional) and class-2 (convolutional) groups punctured to 8/12 and 8/18 (EN 300 395-2 §6). A stolen half-slot (STCH, NTS2) or a failed CRC marks a bad speech frame → apply the codec's frame-substitution/muting (EN 300 395-2 §... — **[verify]**). EN 300 395-3 is the bit-exact fixed-point C reference and may be used directly as the reference algorithm (it is a public ETSI deliverable, not GPL app code).

---

## 5. Views the app will show

- **Call / SDS message list** (main-area tab): time, cell (MCC/MNC/LA), event (call setup / tx grant / release / SDS text / status / LIP), **from SSI**, **to SSI/GSSI**, content (text, status value, or "encrypted" marker), signal level.
- **Cell-info panel**: carrier + frequency, MCC, MNC, colour code, Location Area, advertised services, **AIE on/off**, and a neighbour-cell table (carrier, LA, reselection params).
- **Map**: SDS/LIP positions as points labelled with SSI and time.

In the implementation the `from_ssi`/`to_ssi` fields carry the per-session label ("SSI #N"), not the number, and `tetra_lip` positions are rounded to 0.01 degree with `accuracy_m` 1000 (commit 8ee7c46). The receiver works at 8 samples per symbol (144 kS/s).

Receiver plugin (match the DECT/trunking plugin shape): one 25 kHz downlink carrier, input ≥ ~50 kS/s after channelisation (work rate a small integer multiple of 18 ksym/s). Emits JSON events — `tetra_cell {carrier, freq_hz, mcc, mnc, colour_code, la, aie, services, neighbours[], rssi_db}`, `tetra_call {time, cell, event, from_ssi, to_ssi, usage_marker, service, encrypted, rssi_db}`, `tetra_sds {time, from_ssi, to_ssi, pid, coding, text, encrypted}`, `tetra_lip {time, from_ssi, lat, lon, accuracy_m}`, and a PCM audio stream for an unencrypted call being followed.

---

## 6. Encryption — HARD RULE (EN 300 392-7)

**TEA1, TEA2, TEA3 and TEA4 are ETSI-restricted, export-controlled algorithms. This decoder MUST NOT implement, embed, reconstruct, approximate, or bypass any of them, and MUST NOT derive, guess, brute-force, load or apply any TETRA key (SCK, CCK, DCK, GCK, or end-to-end keys). No TEA/key routine exists anywhere in this codebase, and none may be added.**

Air-interface encryption (AIE) and end-to-end encryption (E2EE) are **detected and flagged, and such traffic is left silent and undecoded**:

- **Detection.** AIE state is read from clear signalling: the D-MLE-SYSINFO air-interface-encryption flag and security class (SYSINFO/SYNC), and the per-PDU **encryption-mode field** in MAC-RESOURCE/MAC headers. A nonzero encryption-mode means the TM-SDU is ciphertext. E2EE SDS/voice payloads can be opaque even when AIE is off.
- **Action.** When a block/PDU is enciphered: do **not** attempt to descramble-into-plaintext, do **not** run the Viterbi output through any cipher, do **not** play or transcribe it. Mark the item `encrypted: true` in the call/SDS list, keep the audio **silent**, and continue only with the clear broadcast/signalling that remains readable (cell info, the fact that a call exists, the parties where sent in clear).
- **Authentication** (MM exchanges) is detected and flagged, never processed.

A build that attempted decryption or key recovery would be out of scope and must be rejected in review.

---

## 7. Test vectors

Still TODO as stored vectors (recordings are read on request, never committed):
- CRC-16-CCITT over a known type-1 block → expected 16-bit remainder; one flipped bit must fail.
- RCPC encode of a short known type-2 vector at rate 2/3, then Viterbi decode of the clean (and 1-error) type-3 vector → original bits.
- A captured SB burst → decoded SYNC fields (colour code, TN/FN/MN, MCC, MNC).
- A captured D-SDS-DATA text and a LIP report → expected text / lat-lon.
- One unencrypted TCH/S speech slot → PCM reference from EN 300 395-3.
Done: the synthetic transmitter (`synth.rs`) builds real 510-bit slots with the real coding, and the unit tests run them through the receiver (see Implementation status). `real_tetra_recording` decodes a capture: the GopherTrunk 50 kHz capture gives MCC 250, MNC 13, colour code 44, LA 1052, main carrier 2716, 80 SYNC and 105 SYSINFO in 1.5 s. Still TODO: an EN 300 395-3 PCM reference.

## 8. Open questions / to confirm against the clauses

The following are given above as structure and standard values but their **exact tables/indices must be taken from the cited ETSI clause by the implementer** (not from any GPL project): π/4-DQPSK dibit→phase mapping (§5.5.2); the 510-bit field maps and the NTS/STS/frequency-correction bit patterns (§9.4.4); CRC feed order, RCPC generator polynomials and per-rate puncturing index lists (§8.2.1/§8.2.3); interleaver permutations (§8.2.4); scrambling LFSR taps and extended-colour-code derivation (§8.2.5); MAC/CMCE/MM/SDS-TL/LIP field widths (§21, §14, §16, TS 100 392-18-1); ACELP per-frame bit allocation and bad-frame handling (EN 300 395-2 §5/§6).
Resolved for everything but speech: the tables are ported (see the header) and confirmed by decoding real cells. Still open: ACELP bit allocation and the TCH/S speech coding. Bad-frame handling is settled in code as muting to 240 zero samples (`acelp::Acelp::mute`, test `bad_frame_is_muted`).

Other:
- ~~Not yet validated against a real cell.~~ **Resolved:** three real recordings decode; one of them arrives with a mirrored spectrum, which the receiver detects on the sync training sequence.
- ~~SSI display vs. hashing: shown in clear here (decodable content, consistent with the trunking decoder). Revisit if the project tightens its identity rule; the keyed-hash approach used for DECT RFPI is the fallback.~~ **Resolved:** SSIs are shown as per-session labels ("SSI #N" from `sdr_plugin_api::Labels`, `Receiver::ssi` in `lib.rs`), not in clear, and LIP positions are rounded to about 1 km. This is a privacy choice (commit 8ee7c46); test `scene_decodes_end_to_end` checks the labels.
- Uplink bursts (NUB/CB) are out of scope; if ever added for completeness they carry no content beyond what the downlink already shows.
