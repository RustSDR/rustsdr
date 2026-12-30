# Spec: JS8 (JS8Call over-the-air protocol)

- **Spec author:** a spec author (read the GPL reference sources listed below). **Must not implement this spec.**
- **Implementer:** the implementer. Implement from this document and `js8-tables.md` only; never open the reference sources.
- **Sources:** (all rows also in `KNOWLEDGE.md` § Provenance)
  - JS8Call, official repository https://github.com/js8call/js8call, commit `a7ff1be0b389`, GPL-3.0. Files read: `JS8.cpp`, `JS8.hpp` (modulation, LDPC, CRC, decoder), `JS8Submode.cpp/.hpp`, `commons.h` (submode constants), `Modulator.cpp` (transmit waveform and timing), `Detector.cpp` (receive buffer and timing), `varicode.cpp/.h` (message layer), `jsc.cpp/.h`, `jsc_map.cpp`, `jsc_list.cpp` (text compression dictionary), `decodedtext.cpp/.h` (frame interpretation), `mainwindow.cpp` (decode scheduling, reassembly, automatic replies, heartbeats, relay), `TransmitTextEdit.cpp` (allowed characters), `lib/js8/genjs8.f90`, `lib/js8/js8_params.f90`, `lib/crc12.cpp` (older Fortran encoder, cross-check only).
  - Test vectors were produced by **running the reference code** (the reference encoder and the reference frame builder compiled in a scratch harness outside the repo) and **independently recomputed** by the spec author's own script written from this spec. Both agree bit for bit (section 7).
  - Ultra / JS8 60 pass (section 1.2.1): JS8Call-improved, https://github.com/JS8Call-improved/JS8Call-improved, commit `537e40595b96`, GPL-3.0. Files read for facts only: `JS8_Include/commons.h`, `JS8_Mode/JS8Submode.cpp`, `JS8_Mode/JS8.cpp` (mode constant structs and decode order), `JS8_Main/Varicode.cpp/.h` (submode numbers, which frames carry DATA). Nothing copied.
  - Composer, call activity, meter and QSY facts (section 6.1): the same JS8Call-improved commit, `JS8_UI/Configuration.cpp` (marker defaults), `JS8_UI/mainwindow.cpp` (missing-frame rule, heard graph, QSY, reply button, out attenuation), `JS8_UI/mainwindow.ui` (attenuation range), `JS8_UI/WideGraph.cpp` (centre offset), `JS8_Mainwindow/displayCallActivity.cpp` (icons), `JS8_Mainwindow/processCommandActivity.cpp` (when the icons and the heard graph change), `JS8_Mainwindow/dataSink.cpp` (meter value), `JS8_Main/SignalMeter.cpp`, `JS8_Main/AttenuationSlider.cpp`, and the user guide. Facts only.
  - FT8 background (section 2.6) is general knowledge of the published FT8 protocol (Franke, Somerville, Taylor, "The FT4 and FT8 Communication Protocols", QEX July/August 2020). It was not re-read for this spec; nothing in JS8 depends on it.
- **Companion file:** `docs/specs/js8-tables.md` holds the large data tables (T1 to T9). Section numbers like "T3" refer to it.

## Implementation status

- **Implemented in:** `crates/js8/src/modem.rs` (sections 1, 2), `ldpc.rs` (2.4), `message.rs` (3.1–3.9), `jsc.rs` (3.6.3), `decode.rs` (5), `directed.rs` (section 4 as a receive-side reply preview, see `js8-messaging.md`); receiver channel `plugins/channels/js8/src/lib.rs`; transmit path `adapters/rig/src/transmit.rs`.
- **Done:** sections 1.1–1.4, 1.6 (60 s ring buffer), 2, 3 (all frame types, frame builder, checksum, reassembly), 5.1–5.5. Normal, Fast, Turbo, Slow and Ultra (JS8 60, 1.2.1). 5.5: the channel decodes its `submode`, or with `multi` all five at once, each on its own period grid with its own reassembler, from one 60 s ring buffer. A period is decoded early once at least 79·NSPS − 1.5 s of it was really received, again every 1.5 s, and finally when it ends (only if at least 79·NSPS samples were really received); a frame already reported for that period is dropped. Early decodes read the soft-combining memory but do not change it.
- **Partial:** 1.5: a transmission waits for the next UTC slot; there is no late start. Transmitting builds each frame just before its slot from the text not yet sent (`js8::message::Typeahead`), so text added to the end of the box joins the message until its last frame; a directed command with a checksum is built whole and locks the box, as in JS8Call. 3.7 step 5 (forced identification) is always on, with no setting to turn it off. 5.5: in the browser, early decodes run in the radio worker; a page opened with `?noworker` decodes on its own thread and has only the final decode. Decoding pauses while the app says the rig is keyed and for 2 s after (Slow: 4 s); the "at least 1 s between decode starts" rule is not applied (early decodes are 1.5 s apart anyway). Section 4: nothing is answered automatically. `directed.rs` only previews the reply, and the user sends it by clicking Send (`js8-messaging.md` 7.2).
- **Done (5.6):** the channel keeps the mean DT of the last 60 decodes as the clock error (`js8_clock` event), takes a manual clock offset (`clock_offset_s`) and with `auto_clock` moves its clock by the mean. Otherwise it counts samples and re-anchors to the system clock when they differ by more than 2 s.
- **Not implemented:** automatic heartbeats and the random free offset of 4.2. The black-box test against real JS8Call.
- **Tests:** `decode::tests::weak_signals_near_the_threshold`; `sdr-ch-js8` `decodes_early_before_the_period_ends_and_reports_once`; `message::tests::pills_mark_the_addressee_and_command`; `jsc::tests::dictionary_words_and_completions`; `ldpc::tests::osd_finds_the_codeword_belief_propagation_misses`; `decode::tests::follows_a_drifting_signal`, `soft_combining_decodes_a_repeat_neither_copy_decodes_alone`; `sdr-ch-js8` `multi_decodes_two_speeds_at_once`, `a_clock_that_is_off_is_measured_and_corrected`, `saves_periods_as_wav`; `modem::tests::spec_vectors_crc_parity_tones` (CRC, parity and tones of all TV1–TV8 frames), `waveform_matches_tv1_start`; `message::tests::spec_frames_build_and_unpack` (TV frames and the "More frame-builder outputs" table), `checksum_matches_spec`, `callsign_and_grid_fields_round_trip`, `huffman_and_long_text_round_trip`, `reassembles_directed_messages`; `jsc::tests::round_trips_and_counts_characters`, `quirk_entries_still_decode`; `ldpc::tests::corrects_errors`; `decode::tests::decodes_every_submode_with_time_and_frequency_offsets`, `decodes_several_signals_and_finds_one_under_another_by_subtraction`, `subtraction_removes_a_decoded_signal`, `noise_alone_decodes_nothing`, `sensitivity` (ignored, manual); `sdr-ch-js8` `decodes_a_two_frame_message_from_iq`; `adapters/rig` `js8_dry_run_decodes` (our transmit audio through our decoder); `sdr-ch-js8` `pauses_while_transmitting_and_two_seconds_after`.
- **Deviations from this spec:**
  - 1.4: `modem::synthesize` makes float audio at amplitude 1 and any sample rate. It has 5 ms raised-cosine edges at both ends (the note in 1.4 allows this).
  - 1.6: the ring buffer is indexed by a running write position, not by the second of the UTC minute; each period remembers where it starts in it. A clock correction then moves only the UTC labels, as before.
  - 5.2: the spectrogram window is one symbol long and rectangular (the matched filter of a tone), centred in the 2-symbol frame, instead of the 2-symbol Nuttall window. A Costas block counts only when all 7 of its symbols lie inside the spectrogram: with Fast's and Turbo's long lag ranges a ratio over the last symbol or two of a block at the window edge is mostly noise and outscored real signals (Turbo found 1 of 10 test signals at −16 dB that the per-candidate decoder could decode; now 7).
  - 5.3: three more LLR sets are tried before versions A and B. First a whole-frame coherent one: one carrier phasor turning by a fixed angle per symbol, fitted to all 79 symbols with each tone weighted by its likelihood, first the Rician (phase-blind) one, over ±0.5 rad per symbol, then the coherent one, three times (expectation-maximisation). Then a coherent one (JS8 is phase-continuous with tone spacing = baud, so each symbol starts at the same carrier phase; the timing error and residual frequency are found on the Costas symbols, and the carrier is half the neighbours' strongest tones, half all Costas symbols) and a Rician tone-in-noise one. When BP fails, ordered-statistics decoding (order 1, plus pairs among the 16 least reliable basis bits) runs on signals with at least 8 of 21 Costas symbols right, accepted with at most 36 hard errors and a good CRC. A signal that does not decode keeps its LLRs for up to 8 periods (at most 60 signals): a later signal within ±rxThreshold Hz is tried with both LLR sets added (soft combining). A frequency tracker compares the offsets of the first and last Costas blocks and, when they differ by more than baud/5, takes the drift out as a linear chirp and tries again. Subtraction of decoded signals (5.5) is the successive interference cancellation. Fine frequency searches ±max(baud/4, 2.5) Hz in 11 steps, then refines the time once more. The "`sync < 2.0` and `nh > 35`" reject rule is not applied.
  - 5.4: SNR does not use the noise baseline (5.2 step 4) or BASESUB. It compares the power of the decoded tones with the mean of the other 7 bins over all 79 symbols, scales that from one baud to 2500 Hz, and floors the result at −60 dB. Tests hold it within ±3 dB of the synthetic SNR.
  - 5.2: the default search range is 100–4910 Hz. The channel searches 100 Hz to (3200 Hz − signal bandwidth), its USB passband.
  - 3.9 step 8: a buffer that is quiet for 60 s is closed and removed at once. There is no separate 90 s stage.
  - Synthetic decode threshold (`sensitivity` test, 20 signals per 1 dB step, 50 % of decodes): about −21.6 dB (Normal), −19.4 (Fast), −16.2 (Turbo), −24.3 (Slow), −14.6 (Ultra). Before the search and coherent changes above: −21.0, −18.6, −14.7, −24.2. The figures in 5.4 (−24, −22, −20, −28, Ultra −18) are the reference's `rxSNRThreshold` constants, not measured thresholds, and lie beyond what this code can do: with ideal coherent detection of the 8 tones (known carrier, AWGN, 100 random codewords) belief propagation decodes 50 % at about Es/N0 = 4 dB per symbol and with OSD about 3.7 dB, which is −22.3 dB (Normal), −20.3 (Fast), −17.3 (Turbo), −25.3 (Slow) and −15.3 (Ultra) on this SNR scale. The decoder is now within about 1 dB of that. All gains are on steady synthetic signals; the coherent set helps less on real HF paths, where the phase wanders.
- **`shortcut:` limits in the code:** `plugins/channels/js8/src/lib.rs`: in the browser (wasm) a period is decoded inline, not on a thread. `adapters/rig/src/transmit.rs`: a transmission never starts late inside the current slot. The `directed.rs` shortcuts are listed in `js8-messaging.md`.

Conventions:

- Bit strings are written most significant bit (MSB) first and sent in that order. "Bit 0" of a frame is its first bit.
- `x / y` on integers is truncating division; `x % y` is the non-negative remainder (all operands here are non-negative unless stated).
- "Offset" or "audio frequency" is the audio frequency of **tone 0** (the lowest tone) of a JS8 signal, in Hz. That is the number JS8Call shows as the signal's frequency.
- Sample rates: receive/decoder processing at **12 000 Hz**; the reference transmitter makes audio at **48 000 Hz**.
- Callsigns, commands and text are upper case on air (the reference upper-cases everything the user types).

---

## Behaviour

### 1. Physical layer

#### 1.1 Common to all submodes

- **8-FSK**, 8 tones numbered 0 to 7. Tone *n* has frequency `f0 + n · Δf`, where `f0` is the offset and `Δf` the tone spacing.
- **Tone spacing = symbol rate** (`Δf = 12000 / NSPS` Hz, where NSPS is samples per symbol at 12 kHz). Orthogonal FSK, h = 1.
- **Plain continuous-phase FSK. No GFSK shaping** (unlike FT8 since WSJT-X 2.1). The phase carries over from one symbol to the next; the frequency jumps at the symbol boundary.
- **79 symbols** per transmission: 3 Costas sync blocks of 7 symbols (21 symbols) and 58 data symbols (174 coded bits, 3 bits per symbol).
- One transmission carries exactly one **frame**: 72 payload bits + 3 frame-flag bits (section 2).
- Occupied bandwidth as JS8Call marks it: `8 · Δf` (from `f0` to `f0 + 8·Δf`).

#### 1.2 Submodes

| Submode (letter) | ID (bit value) | NSPS @12 kHz | Samples/symbol @48 kHz | Symbol rate = Δf | Symbol time | TX length (79 sym) | Period (cycle) | Start offset in period | Signal ends at | Bandwidth (8·Δf) | Costas variant |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Normal (A) | 0 | 1920 | 7680 | 6.25 Hz | 0.160 s | 12.64 s | 15 s | 0.5 s | 13.14 s | 50 Hz | ORIGINAL |
| Fast (B) | 1 | 1200 | 4800 | 10 Hz | 0.100 s | 7.90 s | 10 s | 0.2 s | 8.10 s | 80 Hz | MODIFIED |
| Turbo (C) | 2 | 600 | 2400 | 20 Hz | 0.050 s | 3.95 s | 6 s | 0.1 s | 4.05 s | 160 Hz | MODIFIED |
| Slow (E) | 4 | 3840 | 15360 | 3.125 Hz | 0.320 s | 25.28 s | 30 s | 0.5 s | 25.78 s | 25 Hz | MODIFIED |
| Ultra (I) | 8 | 384 | 1536 | 31.25 Hz | 0.032 s | 2.528 s | 4 s | 0.1 s | 2.628 s | 250 Hz | MODIFIED |

- **Ultra is compiled out** in the reference read for this spec (`JS8_ENABLE_JS8I = 0`). JS8Call-improved enables it as "JS8 60" (1.2.1). Implement all five.
- The "ID" values are the reference's submode numbers. They matter only inside the app (e.g. a bitmask of submodes to decode is formed as Normal → bit 0, Fast → bit 1, Turbo → bit 2, Slow → bit 3, Ultra → bit 4). They are never transmitted.
- The submode is **not signalled on air**. A receiver tells submodes apart only by trying to decode each one (section 5.5).
- The "letter" (A, B, C, E, I) is what the reference writes in its log file.

#### 1.2.1 Ultra ("JS8 60")

Read in JS8Call-improved (sources above), where the user guide calls JS8 60 an experimental mode from version 2.6: about 3 s of transmission in a 4 s period, more CPU-hungry than the others and possibly unreliable.

- **Enabled:** `JS8_ENABLE_JS8I = 1`. Its parameters are exactly the Ultra row of 1.2 and the Ultra column of 5.1: NSPS 384, period 4 s, start delay 100 ms, MODIFIED Costas arrays, NDOWNSPS 12 (NDOWN 32, FS2 375 Hz), NDD 125, JZ 250, ASTART 0.1 s, BASESUB 36, AZ = 0.64 · baud = 20 Hz. The submode number is 8 (multi-decoder bit 4).
- **Name and thresholds:** shown as "JS8 60" (Turbo is "JS8 40"). Its reassembly threshold (`rxThreshold`) is 50 Hz and its `rxSNRThreshold` −18 dB (Normal −24, Fast −22, Turbo −20, Slow −28).
- **Frames:** as every submode except Normal, free text goes in fast data frames with the DATA flag (3.6.2); nothing else differs on air.
- **Decode order:** the multi-decoder runs Ultra first, then Slow, Turbo, Fast and Normal.
- **Late start (1.5):** as Turbo, `late × 0.5`.
- **Not read:** whether JS8Call-improved offers heartbeats in Ultra.

#### 1.3 Symbol layout and Costas arrays

| Symbols | Content |
|---|---|
| 0 – 6 | Costas block A |
| 7 – 35 | 29 data symbols carrying LDPC parity bits 0 – 86 |
| 36 – 42 | Costas block B |
| 43 – 71 | 29 data symbols carrying message bits 0 – 86 |
| 72 – 78 | Costas block C |

Costas tone values (also table T2):

| Variant | Block A | Block B | Block C |
|---|---|---|---|
| ORIGINAL (Normal only; same as FT8's array) | 4,2,5,6,1,3,0 | 4,2,5,6,1,3,0 | 4,2,5,6,1,3,0 |
| MODIFIED (Fast, Turbo, Slow, Ultra) | 0,6,2,3,5,4,1 | 1,5,0,2,3,6,4 | 2,5,0,6,4,1,3 |

JS8 first used the FT8 array for all blocks; the three different arrays were introduced with the faster submodes. Normal mode kept the original for backwards compatibility. Both variants must be supported, selected by submode.

#### 1.4 Waveform generation (transmit)

The reference transmitter, at audio sample rate `Fs = 48000`:

1. `Ns = 4 · NSPS` samples per symbol.
2. Keep a phase accumulator `φ` (double precision), starting at 0, and an amplitude `a`, starting at 32767 (full scale 16-bit).
3. For sample index `i = 0, 1, …, 79·Ns − 1`: symbol `k = i / Ns`; `φ ← φ + 2π · (f0 + tone[k] · Δf) / Fs`; if `φ > 2π` subtract 2π; output `round(a · sin φ)` as signed 16-bit (round half away from zero). Note the phase is advanced **before** the first sample, so sample 0 is `sin(2π·f/Fs)`, not 0.
4. **Ramp-down only:** once `i > (79 − 0.017) · Ns` (truncated to an integer), multiply `a` by 0.98 every sample, and the output after `79·Ns` samples is silence. There is no ramp-up at the start.

Any implementation that produces a phase-continuous 8-FSK waveform with these frequencies and symbol timing is interoperable; sample-exact equality is not required. A gentle ramp-up/down of a few ms on our side is harmless and recommended for clean spectra.

#### 1.5 Transmit timing

- Periods are aligned to **UTC**: a period of length P seconds starts whenever `(milliseconds since 00:00:00 UTC of the current day) mod (1000·P) = 0`. All period lengths divide 60, so every minute starts a period of every submode.
- The first sample of symbol 0 goes out **start offset** seconds after the period start (0.5 / 0.2 / 0.1 / 0.5 s, table 1.2).
- **Late start:** if transmit begins after the nominal start, the reference skips the part of the waveform that should already have been sent (it starts at waveform sample `(late ms) · 48`), so the remaining symbols stay on their nominal time grid. It allows a late start only up to a fraction of the period: let `ratio = (P − 79·NSPS/12000) / P` (the dead-air fraction) and `late = ratio − txDelay/P`; for Fast `late × 0.75`, Turbo and Ultra `late × 0.5`. If the position in the period is past `late`, it waits for the next period. (`txDelay` is a user setting for PTT lead time.)
- Each frame of a multi-frame message goes in its own period, one frame per period, in order.
- Transmit and receive can use different offsets; the reference "split" and rig control are out of scope here. (Built in `adapters/rig`: split as in JS8Call-improved, audio shifted by `1500 − (offset − offset mod 500)` into 1500–2000 Hz and the transmit dial by the same amount the other way, with Rig or Fake It.)

#### 1.6 Receive timing and the "DT" value

- The reference keeps a **60-second ring buffer at 12 kHz** (720 000 samples). Buffer index 0 corresponds to second 0 of the UTC minute (with the user's optional clock-drift correction applied). The input audio is 48 kHz, low-pass filtered (49-tap FIR, cut-off 4.5 kHz) and decimated by 4.
- The decode window for a period of submode S starts at the period start and is `P · 12000` samples long (it may be decoded before it is complete, see 5.5).
- **DT** (time offset shown to users) = measured start of symbol 0 relative to (period start + start offset), in seconds. A perfectly timed signal has DT = 0.0.
- **Clock tolerance.** The coarse search covers start times from `start offset − JZ·NSPS/4/12000` to `start offset + JZ·NSPS/4/12000` (JZ from table 5.1): about ±2.5 s for Normal, ±3.6 s for Fast, ±2.15 s for Turbo, ±2.56 s for Slow. Signals partly outside the decode window lose symbols; in practice clocks should be within ±1 s of UTC. Our implementation should accept the same range.

---

### 2. Channel coding

#### 2.1 The 87-bit message

| Bits | Width | Field |
|---|---|---|
| 0 – 71 | 72 | Frame payload (section 3), as twelve 6-bit characters of the FRAME64 alphabet (T1), first character first, each MSB first |
| 72 – 74 | 3 | Frame flags `i3` (section 2.2) |
| 75 – 86 | 12 | CRC-12 (section 2.3) |

The reference passes the payload around as a 12-character string over FRAME64 (`0-9 A-Z a-z - +`, index 0 to 63). Character *c* at position *n* contributes bits `6n … 6n+5` = the 6-bit index of *c*.

#### 2.2 Frame flags (`i3`, 3 bits)

| Value bit | Name | Meaning |
|---|---|---|
| 1 (lowest bit, bit 74) | FIRST | first frame of a message |
| 2 (bit 73) | LAST | last frame of a message |
| 4 (bit 72) | DATA | "fast data" frame: the whole 72-bit payload is compressed text (section 3.6). Set only in Fast, Turbo, Slow (never in Normal) |

A single-frame message has FIRST and LAST (`i3 = 3`). A middle frame has neither (`i3 = 0`). The decoder passes `i3` up with the 12 characters.

#### 2.3 CRC-12

- Generator polynomial `g(x) = x^12 + x^11 + x^10 + x^2 + x` (written 0xC06 without the x^12 term; full 0x1C06).
- Input: the 75 bits (payload + `i3`), followed by **13 zero bits** (88 bits in total = 11 bytes). Take the remainder of that 88-bit polynomial divided by `g(x)`, i.e. `CRC = (M(x) · x^13) mod g(x)`, where M is the 75-bit string with bit 0 as the highest power. Shift-register form: `r = 0`; for each of the 88 bits b: `top = bit 11 of r; r = ((r << 1) | b) & 0xFFF; if top: r ^= 0xC06`.
- Then **XOR the result with 42 (0x02A)**. This 12-bit value goes in bits 75 – 86, MSB first.
- (Why 13 zeros and not 12: the reference computes over 11 whole bytes with the CRC field and one spare bit zeroed. Reproduce this exactly; it is not a standard CRC catalogue entry.)
- Receive check: recompute over the 75 received bits the same way and compare with bits 75 – 86.

#### 2.4 LDPC (174, 87) code

- Systematic, rate 1/2. Codeword = **87 parity bits `p[0..86]` followed by the 87 message bits `m[0..86]`** (174 bits).
- Encoding: `p[i] = XOR over j of (G[i][j] AND m[j])`, with the generator rows `G` in table T3.
- Sparse parity-check matrix for decoding: table T4 (87 checks; each codeword bit is in 3 checks; codeword numbering parity first, then message). The generator and check matrices were verified to agree (every codeword from T3 satisfies all checks of T4).
- This is the same (174, 87) code that FT8 used before WSJT-X 2.0. It is **not** FT8's current (174, 91) code.

#### 2.5 Bits to tones

- **No Gray code.** Each group of 3 consecutive codeword bits `(b0, b1, b2)` becomes tone `4·b0 + 2·b1 + b2`.
- Data symbol *k* (k = 0 … 28, symbol index 7 + k) carries parity bits `3k, 3k+1, 3k+2`.
- Data symbol *k* (k = 0 … 28, symbol index 43 + k) carries message bits `3k, 3k+1, 3k+2`.
- Costas blocks fill symbols 0 – 6, 36 – 42, 72 – 78 (section 1.3).

#### 2.6 Differences from FT8 (summary)

| Item | FT8 (WSJT-X ≥ 2.0) | JS8 |
|---|---|---|
| Payload | 77 bits | 72 bits + 3 flag bits = 75 |
| CRC | CRC-14 | CRC-12, poly 0xC06, 13 zero bits appended, XOR 42 |
| FEC | LDPC(174, 91) | LDPC(174, 87) (FT8's pre-2.0 code) |
| Bit-to-tone | Gray coded | natural binary |
| Codeword order on air | message part first | **parity bits first**, message bits second |
| Shaping | GFSK (BT = 2) | plain CPFSK |
| Costas | 3 × (3,1,4,0,6,5,2) | Normal: 3 × (4,2,5,6,1,3,0); others: three different arrays |
| Submodes | one (15 s) | 4 in use (15, 10, 6, 30 s) |
| Message semantics | structured QSO messages | frames of a free-text/command protocol (section 3) |

---

### 3. Message layer

#### 3.1 Frame types

The receiver classifies a decoded frame (12 characters + `i3`) by trying these rules **in this order** and taking the first that succeeds:

| Order | Condition | Frame type |
|---|---|---|
| 1 | `i3` has DATA (4) | **Fast data** (3.6.2) |
| 2 | `i3` lacks DATA, payload bit 0 = 1 | **Normal data** (3.6.1) |
| 3 | payload bits 0–2 = `000` | **Heartbeat / CQ** (3.3) |
| 4 | bits 0–2 = `001` or `010`, and `i3` lacks DATA | **Compound** (`001`) or **compound directed** (`010`) (3.4) |
| 5 | bits 0–2 = `011`, and `i3` lacks DATA | **Directed** (3.5) |

So in Normal mode the first payload bit separates data (1) from the structured types (0); in the other submodes the DATA flag does. A data rule that yields empty text counts as "not this type" and the next rule is tried.

#### 3.2 Field encodings used by several frame types

##### 3.2.1 Standard callsign, 28 bits (directed frames)

1. If the callsign (exactly, upper case) is in table T7 (groups like `@ALLCALL`, and `<....>`), the value is `NBASE + offset` with NBASE = 37·36·10·27·27·27 = 262 177 560.
2. Otherwise: if it ends in `/P`, remove that and set the **portable** flag (carried elsewhere, see 3.5).
3. Country workarounds: a callsign starting `3DA0` is changed to `3D0` + rest; a callsign starting `3X` followed by a letter is changed to `Q` + (rest after `3X`).
4. Length must be 2 to 6, else the callsign cannot be packed (value 0 = failure).
5. Normalise to 6 characters: if the third character is a digit, pad on the right with spaces; else prefix one space and then pad on the right to 6. The result must match: position 1 ∈ {0-9, A-Z, space}, 2 ∈ {0-9, A-Z}, 3 ∈ {0-9}, 4–6 ∈ {A-Z, space}. Otherwise packing fails. (So the digit must be the 2nd or 3rd character, and at most 3 letters follow it.)
6. With ALNUM indices (T1: digits 0–9, letters 10–35, space 36): `v = c1; v = 36v + c2; v = 10v + c3; v = 27v + (c4 − 10); v = 27v + (c5 − 10); v = 27v + (c6 − 10)` (space → 36 − 10 = 26).

Unpacking reverses this (values ≥ NBASE are looked up in T7), trims spaces, undoes the `3D0`→`3DA0` and `Q`+letter → `3X`+letter substitutions, and appends `/P` if the portable flag is set.

A callsign that is a group in T7 or packs by these rules is a **standard** callsign; anything else that is still a valid callsign is **compound** (3.4).

##### 3.2.2 Compound callsign, 50 bits

Used for any callsign (including groups and prefixes/suffixes like `VK2/K1ABC` or `K1ABC/MM`) in compound and heartbeat frames.

1. Remove every character not in `A-Z 0-9 space / @`.
2. If the length is > 3 and the character at position 3 (0-based) is not `/`, insert a space at position 3. Then, if the length is > 7 and the character at position 7 is not `/`, insert a space at position 7.
3. Pad with spaces to 11 characters (characters beyond 11 are dropped).
4. Mixed radix, positions 0 … 10: position 0 uses ALNUM index 0–38 (so `@` is allowed only here); positions 3 and 7 are 1 bit (1 if `/`, else 0); all others use ALNUM index 0–37. Value = `((((((((((c0·38 + c1)·38 + c2)·2 + s3)·38 + c4)·38 + c5)·38 + c6)·2 + s7)·38 + c8)·38 + c9)·38 + c10)`.
5. A value of 0 (empty callsign) is invalid.

Unpack: reverse the radix (position 0 is `value mod 39` after removing the others), map the two 1-bit positions to `/` or space, then **remove all spaces**.

##### 3.2.3 Grid locator, 15 bits

For a 4-character Maidenhead locator `L1 L2 d1 d2` (letters A–R, digits): with `L1, L2 ∈ 0..17` and `d1, d2 ∈ 0..9`:

`grid15 = (179 − 10·L1 − d1) · 180 + (10·L2 + d2)`   (range 0 … 32 399)

Decode `v ≤ 32 400` (the reference also accepts exactly 32 400): `q = v / 180`, `r = v % 180`, `L1 = (179 − q) / 10`, `d1 = (179 − q) % 10`, `L2 = r / 10`, `d2 = r % 10`. Values above 32 400 decode to "no grid". Only the first 4 characters of a longer locator are sent.

Special values of the 15/16-bit "extra" field used in compound and heartbeat frames:

| Value | Meaning |
|---|---|
| 0 … 32 400 | grid (above) |
| 32 401 … 32 409 | unused (no grid, no command) |
| 32 410 … 32 766 | command: `value − 32410` is a packed command (3.4.2) |
| 32 767 | no grid / nothing |

##### 3.2.4 Numbers and SNR values

- A number field holds `n = clamp(N, −30, 31) + 31` (1 … 62); **0 means "no number"**.
- Displayed: for SNR-type commands (codes 25 and 29), `n − 31` formatted as SNR; otherwise plain `n − 31`.
- **SNR text format:** sign always shown, at least two digits: `+05`, `+12`, `-07`, `-24`. Values outside −60 … +60 are shown as empty. (This is the format used in every SNR reply.)

#### 3.3 Heartbeat / CQ frame (type `000`)

Layout (72 bits):

| Bits | Width | Field |
|---|---|---|
| 0 – 2 | 3 | `000` |
| 3 – 52 | 50 | sender callsign, compound encoding (3.2.2), even for standard calls |
| 53 – 63 | 11 | upper 11 bits of a 16-bit `extra` |
| 64 – 68 | 5 | lower 5 bits of `extra` |
| 69 – 71 | 3 | `b3` |

`extra` bit 15 = **CQ flag**. `extra` bits 0 – 14 = grid15 of the sender's 4-character grid, or 32 767 if none.

- CQ flag 0 (**heartbeat**): `b3` = 0 on transmit (ignored on receive). Displayed as `CALL: @HB HEARTBEAT GRID `.
- CQ flag 1 (**CQ**): `b3` = index into T8 (`0 = CQ CQ CQ`, `1 = CQ DX`, `2 = CQ QRP`, `3 = CQ CONTEST`, `4 = CQ FIELD`, `5 = CQ FD`, `6 = CQ CQ`, `7 = CQ`). Displayed as `CALL: @ALLCALL CQ CQ CQ GRID `.

Text that produces it (sender side; leading `MYCALL:` is stripped first, see 3.7): optionally `@ALLCALL ` or `@HB `, then one of `CQ CQ CQ`, `CQ DX`, `CQ QRP`, `CQ CONTEST`, `CQ FIELD`, `CQ FD`, `CQ CQ`, `CQ`, `HB`, `HEARTBEAT` (but not `HEARTBEAT SNR`), then optionally a space and a 4-character grid with first two letters A–R. The longest CQ alternative that matches is listed first above and wins in that order. A heartbeat is always a single frame (`i3 = 3`).

#### 3.4 Compound frames (types `001` and `010`)

Same 72-bit layout as the heartbeat (3 bits type, 50 bits callsign, 16-bit `extra` split 11 + 5, 3 bits `b3` = 0).

##### 3.4.1 Compound (`001`)

Announces a callsign (and optionally a grid). `extra` = grid15 or 32 767. Used:
- as the first frame when the **sender's own** callsign is compound (or when the destination is compound), carrying `MYCALL MYGRID`;
- on its own when the user types a line starting with a back-tick: `` `CALL GRID``.

Displayed `CALL: ` (plus the grid if present). A receiver stores it in a per-offset buffer to fill in a `<....>` field of a following directed frame (3.9).

##### 3.4.2 Compound directed (`010`)

Carries the **destination** callsign (compound encoding) plus a command. The sender is unknown in this frame (it is `<....>`, supplied by the preceding compound frame). `extra = 32410 + C`, where:

- for command codes 25 (` SNR`) and 29 (` HEARTBEAT SNR`): `C = 128 + 64·(code == 29) + (n & 63)`, n = the number field of 3.2.4;
- for any other command: `C = code & 127` (0 … 31).

Decode: `C = extra − 32410`; if `C & 128`: code = 29 if `C & 64` else 25, n = `C & 63`; else code = `C & 127`, no number. Displayed `CALL CMD [NUM] ` with the command text from T6.

#### 3.5 Directed frame (type `011`)

| Bits | Width | Field |
|---|---|---|
| 0 – 2 | 3 | `011` |
| 3 – 30 | 28 | FROM callsign (3.2.1) |
| 31 – 58 | 28 | TO callsign (3.2.1), may be a group from T7 |
| 59 – 63 | 5 | command code (T6) |
| 64 | 1 | FROM portable (`/P`) |
| 65 | 1 | TO portable |
| 66 – 71 | 6 | number n (3.2.4), 0 = none |

Decoded and displayed as `FROM: TO CMD ` or `FROM: TO CMD NUM ` (e.g. `K1ABC: W9XYZ SNR? `, `W9XYZ: K1ABC SNR -07 `). The command text shown is the first entry for that code in T6.

If FROM or TO is the placeholder `<....>` (T7 offset 1), the real callsign comes from a compound frame (3.4).

#### 3.6 Data frames (free text)

Free text is sent with one of two codes: a static Huffman code (Normal only, T5) or the **JSC** dictionary code (T9). Both put a variable number of characters in a frame and pad the rest.

**Padding** (all data frames): bits are appended only while `(bits so far) + (next code word length) < 72` (strictly less, so at least one pad bit always remains). Then append one `0` followed by `1`s up to 72 bits. To unpad, find the **last 0 bit** in the 72 bits; everything before it is content.

##### 3.6.1 Normal data (Normal submode, `i3` without DATA)

- Bit 0 = `1` (data marker). Bit 1 = `0` for Huffman, `1` for JSC. Content starts at bit 2.
- The sender builds both encodings of the remaining text and uses the one that fits **more characters**; on a tie, JSC.
- Huffman can only be used if every remaining character (upper-cased) is in T5; otherwise only JSC is used. Characters are coded one by one, MSB of each code first.
- Receive: bit 0 must be 1; drop it; remember bit 1 (the next bit); find the last 0 in the remaining 71 bits; the content is the bits strictly between bit 1 and that last 0. Decode with T5 (prefix-free; stop at the first bit pattern that matches no code) or with JSC (3.6.3).
- The reference marks this format "deprecated in 2.2" but still sends and decodes it in Normal mode. We must do both.

##### 3.6.2 Fast data (Fast, Turbo, Slow; `i3` with DATA)

- All 72 bits are JSC content plus padding (no marker bits; the DATA flag in `i3` marks the frame).
- Receive: find the last 0 bit; content is everything before it; decode with JSC.

##### 3.6.3 JSC compression

A dictionary of 262 144 strings (T9, index 0 … 262 143). Small indices are single characters (index 0–72 cover space, the letters, digits and ASCII punctuation, plus backslash, line feed and 0x1A); then common words and ham abbreviations, then about 260 000 words in rough frequency order.

Each dictionary index is sent as an (s, c)-dense code with s = 7, c = 9, nibble size b = 4:

- **Encode index → bits.** Let `t = index % 7`, `x = index / 7`. The last part is 5 bits: `(t << 1) | sep`, where `sep` is the "space follows" flag. Before it, while `x > 0`: `x = x − 1`; prepend the 4-bit value `(x % 9) + 7`; `x = x / 9`. So the code word is zero or more 4-bit "continuer" nibbles (values 7–15) followed by one 4-bit "stopper" nibble (0–6) and the 1-bit separator.
- **Decode bits → indices.** Read 4 bits at a time. A nibble ≥ 7 is a continuer; a nibble < 7 is a stopper and is followed by one separator bit (if fewer than 1 bit remains, treat the separator as 0). For a group of k continuers `u1 … uk` (values minus 7) followed by stopper `t`: `j = (…((u1)·9 + u2)·9 + … + uk)`, then `index = j·7 + t + base[k]`, with `base[0] = 0` and `base[k] = base[k−1] + 7·9^(k−1)`, i.e. base = 0, 7, 70, 637, 5740, 51 667, 465 010, 4 185 097. Stop if fewer than 4 bits remain, if a group ends without a stopper, or if any partial value reaches 262 144.
- Output: the dictionary string for each index, followed by one space if its separator bit was 1. Concatenate.

**Splitting text into dictionary entries (sender).** Split the text on single spaces into words, keeping empty words (so `A␠␠B` gives `A`, empty, `B`). For each word in order:
- If the word is empty and it is not the last word, it stands for a literal space: encode dictionary index 67 (the space entry) with sep = 0.
- Otherwise repeat until the word is consumed: take the **longest dictionary entry that is a prefix** of the rest of the word (first character must match; every single printable ASCII character is an entry, so this always succeeds for upper-case text; if nothing matches, drop the rest of the word). Emit its index. `sep = 1` only on the entry that finishes the word, and only if this word is not the last word of the text. The characters consumed by this code word = entry length + sep.
- **Two reference quirks:** never choose index 81 (`@ALLCALL`, the reference's lookup cannot reach it) or index 262 143 (`ROSIDS`, which the reference counts as 1 character consumed, so it re-sends the rest of the word; a bug). With those two excluded, longest-prefix matching reproduces the reference's choices exactly (verified on many strings). A receiver must still decode both indices to their full strings.
- When a frame is full, the next frame continues with the remaining text (characters not yet consumed).

Lower-case letters are not in the dictionary; text is upper-cased before sending.

#### 3.7 Building frames from user text (sender)

The reference turns one line of user text into a list of frames, each with its `i3`. Inputs: my callsign, my 4-character grid, an optional **selected callsign** (the station the user has selected in the UI), the text, and the submode. Steps:

1. If the line starts with `MYCALL:` or `MYCALL ` remove that and any following whitespace.
2. **Auto-address:** if a callsign is selected, the line does not start with it, does not start with a back-tick, and does not start with `@ALLCALL`, a CQ text, `HB`, or a callsign longer than 3 characters, then prefix the selected callsign and a space.
3. Repeat until the line is empty. At each step, try in this order and use the first that applies:
   a. if no directed or data frame has been produced yet for this line, a **heartbeat/CQ** (3.3) matching at the start of the line;
   b. same condition, a **compound** message starting with a back-tick (3.4.1);
   c. same condition, a **directed** message (below);
   d. otherwise a **data** frame (3.6): Normal data in Normal mode, fast data otherwise.
   Remove the characters that the frame covered and continue.
4. **Directed parsing:** the line must start with `TO` (an `@` optionally followed by `A-Z 0-9 /`, or a callsign) immediately followed by a command from T6, and for ` SNR` and ` HEARTBEAT SNR` optionally a number −30 … 31 with optional sign. The command alternatives are tried in this order and the first that matches wins: `AGN?`, `QSL?`, `HW CPY?`, `MSG TO:`, `SNR?`, `INFO?`, `GRID?`, `STATUS?`, `QUERY MSGS?`, `HEARING?`, then (each only if followed by a space or end of line) `STATUS`, `HEARING`, `QUERY CALL`, `QUERY MSGS`, `QUERY`, `CMD`, `MSG`, `NACK`, `ACK`, `73`, `YES`, `NO`, `HEARTBEAT SNR`, `SNR`, `QSL`, `RR`, `SK`, `FB`, `INFO`, `GRID`, `DIT DIT`, and finally the single characters `?`, `>`, or space. The command may be preceded by one optional space (and `?`/`>` normally are not). `TO` must be a valid callsign and must differ from my own callsign.
   - If my callsign and TO are both standard: one **directed** frame.
   - If my callsign is compound, or TO is compound: first a **compound** frame with `MYCALL MYGRID`, then a **compound directed** frame with TO, the command and number.
   - After a directed command, the rest of the line (leading spaces removed) is sent as data frames. If the command has a checksum in T6 and there is remaining text, append a space and the 3-character checksum of that text (3.8) before splitting it into data frames.
   - Once a directed frame has been made, the rest of the line is only ever data.
5. **Forced identification:** if the very first frame of a line would be a data frame (no selected callsign, nothing directed), and the line does not contain my callsign, the line is rewritten as `MYCALL: ` + line first. (A user setting can switch this off.)
6. Set FIRST on the first frame and LAST on the last frame of the line. Data frames in Fast/Turbo/Slow also carry DATA.

Examples of complete outputs are in section 7.

#### 3.8 Message checksum (directed messages with text)

- CRC-16/KERMIT (poly 0x1021 reflected = 0x8408, init 0x0000, input and output reflected, final XOR 0) over the bytes of the text (ASCII/Latin-1; the reference uses the platform's 8-bit encoding).
- Encoded as 3 characters of B41 (T1): `v / 1681`, `(v % 1681) / 41`, `v % 41` (base 41, most significant first).
- Example: text `HELLO THERE` → CRC-16/KERMIT → `J8F`.
- Receiver: after reassembly (3.9), strip leading whitespace; the last 3 characters are the checksum; the message is everything except the last 4 characters (checksum and the space before it). If the checksum does not match, the whole message is discarded silently.
- A 32-bit variant (CRC-32/BZIP2, 6 characters) exists in the reference but no command uses it.

#### 3.9 Receive-side reassembly

Frames of one message arrive in consecutive periods at (nearly) the same offset. The reference keeps one **buffer per offset** and matches a new frame to an existing buffer if its offset is within **±rxThreshold** Hz of the buffer's offset (Normal 10, Fast 16, Turbo 32, Slow 10, Ultra 50 Hz); the buffer then moves to the new offset.

1. **Duplicate suppression:** a frame (same submode and same 12 characters) already seen less than half a period ago is ignored (the multi-pass decoder can produce the same frame twice).
2. A frame with FIRST clears any existing buffer at that offset.
3. A **directed** frame with a buffered command (T6) that does not have LAST, or one whose FROM or TO is `<....>`, opens a buffer at its offset (replacing any open buffer's command, clearing its text).
4. A **compound** (`001`) frame is queued in the buffer at its offset to supply a `<....>`.
5. A **data** frame at an offset with an open buffer is appended to it.
6. When the needed compound frames are present, `<....>` in FROM (first queued compound) and TO (next queued compound) are replaced.
7. When the last data frame has LAST: concatenate all data texts, strip trailing whitespace, verify the checksum if the command has one (3.8), and deliver `FROM`, `TO`, command, number and text as one command.
8. A buffer with no new frame for 60 s is closed as if its last frame had LAST; after 90 s it is discarded.
9. Free text not addressed to us (no directed header) is just shown per offset as it arrives; a frame with LAST ends the line (the UI appends an end-of-transmission symbol, default `♢`).

Directed frames with LAST and no `<....>` are delivered at once. Heartbeats and CQs are delivered as commands `FROM → @HB, " HEARTBEAT"` and `FROM → @ALLCALL, " CQ"` with the grid.

---

### 4. Directed commands and automatic replies

#### 4.1 Command list

Table T6 has the 5-bit codes, texts and flags. On-air meaning:

| Text typed | Code | Meaning | Expected reply from the addressed station (if it auto-replies) |
|---|---|---|---|
| `CALL SNR?` (or `CALL?`) | 0 | What is my signal report? | `MYREQ SNR ±NN` (code 25 with number) |
| `CALL GRID?` | 4 | What is your grid? | `MYREQ GRID <my grid>` (code 15, grid as data text, no checksum) |
| `CALL INFO?` | 16 | Send your info text | `MYREQ INFO <info text>` (code 17 + data) |
| `CALL STATUS?` | 6 | Send your status text | `MYREQ STATUS <status text>` (code 7 + data) |
| `CALL HEARING?` | 3 | Which stations do you hear? | `MYREQ HEARING C1 C2 C3 C4` (code 8 + data; up to 4 most recently heard, excluding the requester, within the call-aging limit) |
| `CALL QUERY MSGS` / `QUERY MSGS?` | 12 | Do you hold messages for me? | `MYREQ YES MSG ID <n>` (code 27 + data) or `MYREQ NO` (code 26). Sent to `@ALLCALL`: answered only if there is a message (no `NO`) |
| `CALL QUERY MSG <n>` | 11 | Send stored message n | `MYREQ MSG <text> FROM <orig sender>` (code 9 + data + checksum) |
| `CALL QUERY CALL <C2>` | 13 | Have you heard C2? | `MYREQ YES <±NN> (<age>)` where age is `now`, `15s`/`30s`/`45s` (multiples of 15 s), `Nm`, `Nh`, `Nd`. No reply if not heard |
| `CALL MSG <text>` | 9 | A message for you (stored in inbox) | `MYREQ ACK` (code 14) |
| `CALL MSG TO: <C2> <text>` | 10 | Store this message for C2 | `MYREQ ACK` |
| `CALL AGN?` | 30 | Repeat your last transmission | the last transmitted message text again |
| `CALL>C2 <text>` | 5 | Relay to C2 | see 4.3 |
| `CALL ACK` | 14 | Acknowledge | none |
| `CALL NACK` | 2 | Negative acknowledge | none |
| `CALL HEARTBEAT SNR ±NN` | 29 | Answer to a heartbeat | none |
| `CALL SNR ±NN` | 25 | Signal report | none |
| `CALL GRID <grid>` | 15 | My grid (logged by every receiver) | none |
| `CALL HEARING <calls>` | 8 | Stations I hear (logged by every receiver) | none |
| `CALL CMD <text>` | 24 | Generic command (not acted on by the reference) | none |
| `CALL STATUS <text>`, `INFO <text>` | 7, 17 | My status / info | none |
| `CALL FB`, `HW CPY?`, `SK`, `RR`, `QSL?`, `QSL`, `YES`, `NO`, `73`, `DIT DIT` | 18–28, 1 | Plain conversation words | none |
| `CALL <free text>` | 31 | Directed free text | none |

(`MYREQ` = the requesting station's callsign; with relays the full relay path, 4.3.) `CALL` can be a callsign, `@ALLCALL`, or a group (`@` + name). A message to a group is processed by every station that has joined that group; `@ALLCALL` by everybody (unless the user opted out of `@ALLCALL`).

**Which commands auto-reply.** Only codes 0, 2, 3, 4, 6, 9, 10, 11, 12, 13, 14, 16, 30 are "auto-reply" commands; of those, the reference actually builds replies for 0, 3, 4, 6, 9, 10, 11, 12, 13, 16, 30 (plus heartbeats, 4.2). Replies are suppressed when: auto-reply is off (for `@ALLCALL` requests, and for the QUERY MSGS / QUERY CALL handlers); the command is to `@ALLCALL` and is SNR?, INFO?, STATUS?, GRID?, HEARING?, MSG, MSG TO:, QUERY, AGN? or a relay (those are answered only when sent to us or to a group we joined; AGN? not to groups either); the requester is on a block list or not on the allow list; we already answered an `@ALLCALL`/`@HB` from that station within the last 15 minutes; the transmitter is idle-locked (watchdog); the user has text in the send box; or a message addressed to us is still being received. INFO?, STATUS? and GRID? are not answered if the corresponding text is empty. Messages to `@ALLCALL` are only acted on if the user has not opted out of `@ALLCALL`.

Replies (other than heartbeat acknowledgements) are queued and sent on **our own current transmit offset**, in the next free period, as normal-priority messages. The user can require confirmation before each automatic reply.

#### 4.2 Heartbeats (HB) and CQ

- **Sending a heartbeat:** text `MYCALL: HEARTBEAT MYGRID4` → one heartbeat frame. The reference sends it at a random free offset between 500 and 1000 Hz (slots of 50 Hz; a slot is free if no signal was heard within ±50 Hz in the last 30 s), or on the current offset if that is ≤ 1000 Hz. Repeated every N minutes if the user enables it. Heartbeats are offered only in Normal, Fast and Slow (not Turbo).
- **Answering a heartbeat** (only in Normal/Fast/Slow, only if heartbeat mode, auto-reply and heartbeat acknowledgements are all enabled, no reassembly buffer is open, and, by default, no callsign is selected in the UI): send `HBCALL HEARTBEAT SNR ±NN` (code 29 with the SNR of the heard heartbeat), followed by ` MSG ID <n>` as data if a stored message waits for that station (or, for a group heartbeat, for that group). Sent at a random free offset in 500 – 1000 Hz (or our own offset if the user chose "heartbeat anywhere"), in the next free period. Each heartbeating station is answered at most once per 15 minutes (heartbeats count as `@ALLCALL`-type traffic).
- Heartbeats and their acknowledgements use a priority just above "low", so the reference's "no low-priority transmission within 30 s of the last one" rule does not apply to them.
- **CQ:** text `CQ CQ CQ MYGRID4` (or another CQ form from T8) → one heartbeat frame with the CQ flag. Receivers log it; there is no automatic reply.

#### 4.3 Relay (`>`)

Sender types `RELAYCALL>FINALCALL <text>` (also chains: `R1>R2>FINAL <text>`). This is a directed frame `FROM → RELAYCALL`, code 5 (`>`), followed by data frames carrying `FINALCALL <text>` + checksum. For example `W9XYZ>K2DEF HI THERE` from K1ABC sends a directed frame `K1ABC: W9XYZ> ` and data `K2DEF HI THERE <crc>`.

When RELAYCALL receives it (and relaying is enabled, and it is not to a group):
- If the text starts with another callsign followed by `>` or a space, RELAYCALL sends `NEXTCALL>REST *DE* FROMCALL` (the space after NEXTCALL becomes `>`), i.e. it forwards with a "from" trailer.
- Otherwise RELAYCALL is the final hop: it builds the path from the `*DE* CALL` (or `VIA CALL`) trailers: path = FROM, then each trailer callsign, from last to first; joined by `>`. If the text begins with an auto-reply command (`SNR?`, `GRID?`, `MSG`, `MSG TO:`, `QUERY MSGS`, `QUERY CALL`, …), it handles that command and sends the reply to the path. Otherwise it stores the message and replies `PATH ACK`.
- Replies to relayed requests go back along the path, e.g. `R1>ORIG SNR -05`.

#### 4.4 Store-and-forward (`MSG TO:`, `QUERY MSGS`, `QUERY MSG n`)

- `CALL MSG TO: C2 <text>` asks CALL to store `<text>` for C2 (base callsign). CALL replies `ACK`.
- When C2 later sends a heartbeat, `QUERY MSGS`, etc., CALL tells it `YES MSG ID n`; C2 fetches with `CALL QUERY MSG n`, and CALL replies `C2 MSG <text> FROM <original sender>` and marks it delivered. Messages addressed to a group can be fetched by anyone.
- Storage, IDs and the inbox database are local; only the texts above are on air.

---

### 5. Decoder

The procedure below is the reference's. Bit-exact behaviour is **not** needed for interoperability; it is described so our decoder reaches similar sensitivity and reports comparable SNR and DT values. The SNR value does matter a little: it is the number we send in `SNR` and `HEARTBEAT SNR` replies.

#### 5.1 Per-submode decoder constants

| Constant | Normal | Fast | Turbo | Slow | Ultra |
|---|---|---|---|---|---|
| NSPS (samples/symbol @12 k) | 1920 | 1200 | 600 | 3840 | 384 |
| NMAX = window samples (= P·12000) | 180 000 | 120 000 | 72 000 | 360 000 | 48 000 |
| NFFT1 = 2·NSPS (spectrum FFT) | 3840 | 2400 | 1200 | 7680 | 768 |
| DF = 12000/NFFT1 (bin spacing, = Δf/2) | 3.125 Hz | 5 Hz | 10 Hz | 1.5625 Hz | 15.625 Hz |
| NSTEP = NSPS/4 (spectrum time step) | 480 | 300 | 150 | 960 | 96 |
| NHSYM = NMAX/NSTEP − 3 | 372 | 397 | 477 | 372 | 497 |
| ASTART (= start offset) | 0.5 s | 0.2 s | 0.1 s | 0.5 s | 0.1 s |
| JSTRT = trunc(ASTART / (NSTEP/12000)) | 12 | 8 | 8 | 6 | 12 |
| JZ (coarse lag range, ± steps) | 62 | 144 | 172 | 32 | 250 |
| NDOWNSPS (samples/symbol after downsampling) | 32 | 20 | 12 | 32 | 12 |
| NDOWN = NSPS/NDOWNSPS; FS2 = 12000/NDOWN | 60; 200 Hz | 60; 200 Hz | 50; 240 Hz | 120; 100 Hz | 32; 375 Hz |
| NDD (downsampler taper length, bins) | 100 | 100 | 120 | 94 | 125 |
| NDFFT1 = NSPS·NDD (baseband FFT length) | 192 000 | 120 000 | 72 000 | 360 960 | 48 000 |
| AZ (candidate de-duplication, Hz) = 0.64·baud (Fast 0.8, Turbo 0.6) | 4.0 | 8.0 | 12.0 | 2.0 | 20.0 |
| BASESUB (SNR calibration, dB) | 40 | 39 | 38 | 42 | 36 |

Shared: ASYNCMIN = 1.5 (candidate threshold), at most 300 candidates, fine frequency search ±2.5 Hz in 0.5 Hz steps, BP at most 30 iterations.

#### 5.2 Candidate search (coarse sync)

1. Input: the decode window `dd[0 … NMAX−1]` as floating-point values of the 16-bit samples (not scaled), starting at the period boundary; missing samples are 0.
2. **Spectrogram:** for `j = 0 … NHSYM−1`, take `dd[j·NSTEP … j·NSTEP + NFFT1 − 1]` (stop if past the end), multiply by a 4-term Nuttall window (`a0 = 0.3635819, a1 = −0.4891775, a2 = 0.1365995, a3 = −0.0106411`, `w[i] = a0 + a1 cos(2πi/N) + a2 cos(4πi/N) + a3 cos(6πi/N)`, then scaled by `N / (300 · Σw)`), real FFT (unnormalised), power `s[i][j] = |X[i]|²` for bins `i = 0 … NSPS−1`. Also `savg[i] = Σ_j s[i][j]`.
3. Search range: user filter `nfa … nfb` (default 0 … 5000 Hz), clamped to 100 … 4910 Hz (keeping the width if it was < 100 Hz). Bins `ia = round(nfa/DF)`, `ib = round(nfb/DF)`.
4. **Noise baseline** (used only for SNR): convert `savg` to dB over 500 … 2500 Hz; take 6 Chebyshev-node points across that span; at each, the 10th percentile of the dB values within ±(span/12) bins; fit a 5th-degree polynomial (least squares); evaluate it over `ia … ib` (mapping `ia … ib` linearly onto the fitted span) and add 0.65 dB. Call this `base_dB[i]`.
5. **Sync metric** for each bin `i ∈ [ia, ib]` and lag `j ∈ [−JZ, +JZ]`: for each Costas block `p = 0, 1, 2` and position `n = 0 … 6`, time index `m = j + JSTRT + 4n + 144p` (4 steps per symbol, block p starts at symbol 36p); if `0 ≤ m < NHSYM`: `T[p] += s[i + 2·costas[p][n]][m]` and `T0[p] += Σ_{f=0..6} s[i + 2f][m]`. For a block set B: `sync(B) = Σ_B T / ((Σ_B T0 − Σ_B T) / 6)`. The metric is the max over B ∈ {{0,1,2}, {0,1}, {1,2}}. Keep, per bin, the best lag and its metric. The candidate's frequency = `i·DF` (tone 0) and start time `xdt = (best j + 0.5) · NSTEP/12000` (relative to ASTART).
6. Normalise all metrics by the value at the 40th percentile (rank `size·4/10` in ascending order).
7. Take candidates in decreasing metric order while metric ≥ 1.5 (and not NaN), at most 300; after taking one, delete all bins within ±AZ Hz of it.
8. Sort candidates by distance from the user's own offset `nfqso`, with anything within 10 Hz of it first, then by frequency.

#### 5.3 Per-candidate decode

1. **Baseband:** once per pass, real FFT of `dd` zero-padded to NDFFT1. For a candidate at f1: copy bins from `round((f1 − 1.5·baud)/DF2)` to `round((f1 + 8.5·baud)/DF2)` (DF2 = 12000/NDFFT1, clipped to the spectrum), taper the first and last NDD+1 bins with a raised cosine (`0.5·(1 + cos(πi/NDD))`), rotate so that f1 is at bin 0, inverse complex FFT of length NDFFT1/NDOWN, scale by `1/sqrt(NDFFT1 · NDFFT1/NDOWN)`. Result: complex baseband `cd` at FS2 samples/s, NDOWNSPS samples per symbol, tone k at k·baud.
2. **Fine time:** `i0 = round((xdt + ASTART)·FS2)`; for `idt` in `i0 ± NDOWNSPS/4`, sync power = `Σ_blocks Σ_n |Σ_t cd[idt + (36p + n)·NDOWNSPS + t] · conj(e^{i 2π costas[p][n] t / NDOWNSPS})|²`. Keep the best `ibest`; `xdt2 = ibest / FS2`.
3. **Fine frequency:** for `δ = −2.5 … +2.5` Hz in 0.5 Hz steps, the same sync power with the reference tones shifted by δ. Rotate `cd` by `−δbest`; `f1 += δbest`.
4. **Symbol spectra:** for each of the 79 symbols, NDOWNSPS-point complex FFT of the symbol's samples (zeros if out of range), magnitude of bins 0 … 7 divided by 1000: `s2[tone][k]`.
5. **Hard sync check:** count the Costas symbols (21) whose largest bin equals the expected tone. Fewer than 7 → reject.
6. **Bit metrics** for the 58 data symbols (in on-air order, so parity bits first): with `ps[0..7]` = magnitudes, `b0 = max(ps4..7) − max(ps0..3)`, `b1 = max(ps2,3,6,7) − max(ps0,1,4,5)`, `b2 = max(ps1,3,5,7) − max(ps0,2,4,6)`. Version A uses linear magnitudes, version B uses `ln(ps + 1e-32)`. Each version is normalised: divide by its standard deviation over all 174 values (or by its RMS if the variance is ≤ 0) and multiply by 2.83. Positive = bit 1.
7. **Up to 4 BP passes:** 1 = version A; 2 = version B; 3 = version A with LLRs 0 … 23 set to 0; 4 = version A with LLRs 0 … 47 set to 0. Each pass runs belief propagation (sum-product, `tanh`/`atanh` form) on T4 with the LLRs as channel input, up to 30 iterations, stopping when all checks pass; give up early if, after iteration 10, the number of failing checks has not decreased for 5 iterations and is > 15. Skip an all-zero codeword.
8. **Accept** if: hard errors `nh` (positions where the decoded bit disagrees with the sign of its LLR) satisfy `0 ≤ nh < 60`; not (`sync < 2.0` and `nh > 35`); not (pass > 2 and `nh > 39`); not (pass 4 and `nh > 30`); and the CRC-12 matches. Here `sync` is the fine-sync power of step 3.
9. **Output:** 12 characters + `i3`, frequency f1, DT = `xdt2 − ASTART`, SNR (5.4), quality = `1 − nh/60` (the UI shows decodes with quality < 0.17 in brackets as doubtful).

#### 5.4 SNR estimate (dB)

- `xsig = Σ_{k=0..78} s2[tone_k][k]²` over all 79 symbols, using the re-encoded tone sequence of the decoded frame.
- `xbase = 10^((base_dB[round(f1/DF)] − BASESUB)/10)` (base_dB from 5.2 step 4; f1 before fine correction).
- `SNR = 10·log10(max(xsig/xbase − 1, 1.259e−10)) − 32`, floored at −60, rounded to the nearest integer. (The older Fortran decoder floored at −28. Normal mode is specified down to about −24 dB, Slow −28, Fast −22, Turbo −20.)
- It approximates SNR in a 2500 Hz reference bandwidth, like WSJT-X. Our own estimate may differ by a dB or two; that is acceptable.

#### 5.5 Multiple submodes, multiple passes, subtraction

- **Subtraction:** after a successful decode in outer pass 1 or 2, regenerate the signal as a unit-amplitude complex CPFSK reference at 12 kHz (tone k at `f1 + k·baud`, phase continuous, NSPS samples per symbol), starting at `xdt2`. Multiply the received real signal by its conjugate, low-pass filter (FFT convolution over NMAX with a normalised `cos²(πj/1400)` window, j = −700 … 700), and subtract `2·Re(filtered · reference)` from `dd`.
- **Outer passes:** up to 3. Each pass recomputes the spectrogram and candidates on the (subtracted) signal and decodes all candidates. Subtract only in passes 1 and 2. Stop when a pass yields no new frame (or a better SNR for a known one). Duplicates (same `i3` and text) keep the best SNR.
- **Submodes at once ("multi-decoder"):** each enabled submode keeps its own decode window aligned to its own periods in the shared 60 s buffer, and the reference runs the submodes one after another on each decode run (order Slow, Turbo, Fast, Normal). Decodes are tagged with the submode they came from.
- **When to decode:** for each submode, let `ready` = samples of the current period received so far and `need = 79·NSPS`. The reference queues a decode of the window (period start, `ready` samples) whenever at least 1.5 s of audio arrived since its last decode of that submode and `ready ≥ need`, or at least 1 s arrived and `ready ≥ need − 1.5 s` (late in the period) or `ready < 1.5 s` (just after a period boundary). Windows are decoded with whatever samples are present (zeros beyond). Decoding pauses while transmitting, for 2 s (Slow: 4 s) after transmit ends, and at least 1 s between decode starts. With the duplicate suppression of 3.9 the repeated decodes produce each frame once.

#### 5.6 Automatic time-drift correction (optional)

The reference can correct the local clock from decoded signals: for a decoded signal, `start = window_start + DT + start offset`; the drift is the distance to the nearest period boundary; a running mean over up to 60 decodes is applied as a clock offset. Optional for us.

---

### 6. Timing summary

| | Normal | Fast | Turbo | Slow |
|---|---|---|---|---|
| Period boundaries (UTC seconds of the minute) | 0, 15, 30, 45 | 0, 10, … 50 | 0, 6, … 54 | 0, 30 |
| TX audio from … to (s after boundary) | 0.5 – 13.14 | 0.2 – 8.10 | 0.1 – 4.05 | 0.5 – 25.78 |
| Dead air before next period | 1.86 s | 1.90 s | 1.95 s | 4.22 s |
| Coarse DT search range | ±2.48 s | ±3.6 s | ±2.15 s | ±2.56 s |

Clock: system time disciplined to UTC (NTP). Practical tolerance ±1 s; decodes survive about ±2 s.

### 6.1 Around the decoder (JS8Call-improved's UI, facts only)

- **End-of-transmission mark:** default `♢` (U+2662), set by the user; shown after a message's last frame. **Missing-frame mark:** default `……` (two U+2026), set by the user. At an offset whose last frame lacks LAST and is not already the mark, once nothing came for 1.5 periods of that submode after it, the mark is added there as if it were a frame.
- **Pills:** from 3.0 the transmit box shows recipient callsigns, relay paths, group callsigns and common directed commands as coloured pills with a tooltip; on by default, a setting turns them off. **Word marks:** words not in the JSC dictionary are marked as they are typed. **Typeahead:** the user may keep typing while the first frames go out; checksummed messages (MSG, relays) cannot use it.
- **Reply button:** sends `SELECTED <reply text>` with macros filled in; only one target (the selected callsign). The "three targets" in our TODO were not found in this source.
- **Call activity icons** (first that applies): `✕` red, the station is on the RX block list; `⚑` it has unread inbox messages to us; `★` it acknowledged us (a directed command to our callsign or base callsign, or text with `: ACK`); `☎` it called CQ in the last 5 minutes; `⚟` heard through a relay.
- **Heard graph:** per band, two maps: who each station is hearing and who heard it. For each directed command from FROM to TO: we hear FROM; unless TO is `@ALLCALL`, FROM hears TO. For a `HEARING` reply, FROM hears each callsign in it. Shown in the callsign's tooltip as HEARING and HEARD BY.
- **Activity store:** call activity and RX text are kept per band in a database next to the inbox and survive restarts; "Clear All Activity" asks first.
- **QSY to centre:** a centre offset (default 1500 Hz); QSY moves the dial by (offset − centre) and moves every stored band-activity offset by the same amount the other way.
- **Signal meter:** 0 – 100 dB, the mean power of the 16-bit input samples in dB (`10·log10(mean x²)`) with the peak (`20·log10(max |x|)`); the guide asks for about 30 – 40 dB. **Attenuation fader:** the transmit audio attenuation, 0 – 45 dB in 0.1 dB steps, default 10 dB (a receive attenuation exists only for TCI audio).

---

## Test vectors

All vectors below were produced by **running the reference code**: the reference frame builder (`Varicode::buildMessageFrames` + `DecodedText`) for the 12-character frames and `i3`, and the reference `JS8::encode` for the tones (compiled in a scratch harness outside the repo). The reference BP decoder decoded each tone sequence back to the same frame with a valid CRC. Payload bits, CRC, the 87-bit message and the parity bits were **independently recomputed** by the spec author's own script written from sections 2 and 3; all values agree with the reference. Fictional example callsigns are used (K1ABC, W9XYZ, grid FN42).

Format: `payload72` = bits 0 – 71; `msg87` = payload + `i3` + CRC; `parity87` = LDPC parity bits (the first half of the codeword; the second half is `msg87`); `tones` = 79 tone numbers, symbol 0 first.

### TV1 Heartbeat, Normal

Input: my call `K1ABC`, grid `FN42`, text `K1ABC: HEARTBEAT FN42`, Normal.

```
frame    2URtg4DOOiD0   i3 = 3 (FIRST|LAST)
display  "K1ABC: @HB HEARTBEAT FN42 "
payload72 000010011110011011110111101010000100001101011000011000101100001101000000
crc12    0x174 = 000101110100
msg87    000010011110011011110111101010000100001101011000011000101100001101000000011000101110100
parity87 010110011001000101000110000000101100011101100111110100110000000101111000011110010100111
tones    4256130263105060054354764600570362474256130023633675204153030541500305644256130
```

Field check: type `000`; callsign `K1ABC` → padded `K1A BC     ` → 50-bit value 0x13CDEF5086B0C; grid FN42 → (179 − 50 − 4)·180 + 132 = 22 632 = 0x5868, CQ flag 0 → extra = 0x5868 (11 high bits `01011000011`, 5 low bits `01000`); b3 = `000`.

Waveform check (computed by the spec author's own script from 1.4, not by the reference; tolerance ±1 LSB): f0 = 1500 Hz, 48 kHz: first samples `6498, 12737, 18471, 23471, 27539, 30513, 32275, 32756`; total length 606 720 samples; last 5 samples `-1817, -1399, -945, -472, 0`.

### TV2 Directed `SNR?`, Normal

Input: my call `K1ABC`, text `W9XYZ SNR?`, Normal.

```
frame    Vk64SVBkzs00   i3 = 3
display  "K1ABC: W9XYZ SNR? "
payload72 011111101110000110000100011100011111001011101110111101110110000000000000
crc12    0x188 = 000110001000
msg87    011111101110000110000100011100011111001011101110111101110110000000000000011000110001000
parity87 110101010100111110010000111110100100010001111100100100110000001000000011000001110110011
tones    4256130652476207644217444601003016634256130375606043437135675660000306104256130
```

Field check: type `011`; FROM K1ABC (normalised ` K1ABC`) = 0xF70C238 (28 bits); TO W9XYZ (` W9XYZ`) = 0xF9777BB; command 0 (`00000`); portable bits 0, 0; number 0 (`000000`).

### TV3 Free text, Normal (two frames, JSC chosen)

Input: my call `K1ABC`, no selected call, text `HELLO WORLD`, Normal. Forced identification makes the line `K1ABC: HELLO WORLD`.

```
frame    v9O7ZdLQNYuM   i3 = 1 (FIRST)
display  "K1ABC: HELLO "
payload72 111001001001011000000111100011100111010101011010010111100010111000010110
crc12    0x0be = 000010111110
msg87    111001001001011000000111100011100111010101011010010111100010111000010110001000010111110
parity87 011110010111100111010100000110111010001111101110101101010110110000000111011111000100100
tones    4256130362747240672175655266007370444256130711130074347253227427026102764256130

frame    tkKF++++++++   i3 = 2 (LAST)
display  "WORLD"
payload72 110111101110010100001111111111111111111111111111111111111111111111111111
crc12    0x924 = 100100100100
msg87    110111101110010100001111111111111111111111111111111111111111111111111111010100100100100
parity87 111111110000110010011010110101001111101011100011011101011111101110110011001001100011001
tones    4256130776062326517534335375663114314256130675624177777777777777777244444256130
```

Frame 2 check: `11` (data, JSC) + code word for `WORLD` + `0` + `1…1` padding.

### TV4 Free text, Fast (fast data frames)

Same input as TV3, submode Fast. Note DATA in `i3` and the MODIFIED Costas arrays.

```
frame    abWUETLfUBXR   i3 = 5 (DATA|FIRST)
display  "K1ABC: HELLO "
payload72 100100100101100000011110001110011101010101101001011110001011100001011011
crc12    0xa9a = 101010011010
msg87    100100100101100000011110001110011101010101101001011110001011100001011011101101010011010
parity87 011010110011011111110010001101111011010100110101010010010110010110110111001011111110101
tones    0623541326337621573246522262667137651502364444540361635255136134133552322506413

frame    UvG+++++++++   i3 = 6 (DATA|LAST)
display  "WORLD"
payload72 011110111001010000111111111111111111111111111111111111111111111111111111
crc12    0xc92 = 110010010010
msg87    011110111001010000111111111111111111111111111111111111111111111111111111110110010010010
parity87 000111110101101100101100101111100010110000101101101010000000010000111101010001111010010
tones    0623541076554545742605552002075217221502364367120777777777777777777662222506413
```

### TV5 Directed message with checksum, Turbo

Input: my call `K1ABC`, text `W9XYZ MSG HELLO THERE`, Turbo. Checksum of `HELLO THERE` = `J8F` (3.8).

```
frame    Vk64SVBkzsa0   i3 = 1
display  "K1ABC: W9XYZ MSG "
payload72 011111101110000110000100011100011111001011101110111101110110100100000000
crc12    0xd06 = 110100000110
msg87    011111101110000110000100011100011111001011101110111101110110100100000000001110100000110
parity87 101100111101010000011110010001111100011000101011110011100011110100101000011000001100111
tones    0623541547520362174305363436450301471502364375606043437135675664400164062506413

frame    UBXVqUcOQ1F+   i3 = 6
display  "HELLO THERE J8F"
payload72 011110001011100001011111110100011110100110011000011010000001001111111111
crc12    0x1ca = 000111001010
msg87    011110001011100001011111110100011110100110011000011010000001001111111111110000111001010
parity87 101110010101000010010001000010000111010110110101000011111011111111010100001001100010100
tones    0623541562502210207266503737724114241502364361341376436463032011777607122506413
```

### TV6 CQ, Slow

Input: my call `K1ABC`, text `CQ CQ CQ FN42`, Slow. Same as TV1 except the CQ flag (extra = 0x8000 | 0x5868) and b3 = 0.

```
frame    2URtg4DOPiD0   i3 = 3
display  "K1ABC: @ALLCALL CQ CQ CQ FN42 "
payload72 000010011110011011110111101010000100001101011000011001101100001101000000
crc12    0x2ac = 001010101100
msg87    000010011110011011110111101010000100001101011000011001101100001101000000011001010101100
parity87 110000110101000011111000110010001111000010111011100111001001101111100011101101100111111
tones    0623541606503706217027347115743554771502364023633675204153031541500312542506413
```

### TV7 SNR reply with number, Normal

Input: my call `W9XYZ`, text `K1ABC SNR -07`, Normal. Number field = −7 + 31 = 24 (`011000`).

```
frame    VoxlT-uOHnaO   i3 = 3
display  "W9XYZ: K1ABC SNR -07 "
payload72 011111110010111011101111011101111110111000011000010001110001100100011000
crc12    0xf6a = 111101101010
msg87    011111110010111011101111011101111110111000011000010001110001100100011000011111101101010
parity87 010000011010001001011011000110001100100101110110001101010111011010100001100101111111100
tones    4256130203211330614456615273241457744256130376273573576703021614430375524256130
```

### TV8 Heartbeat from a compound callsign, Normal

Input: my call `K1ABC/MM`, text `HEARTBEAT FN42`, Normal. Callsign packed as `K1A BC /MM ` (3.2.2).

```
frame    2URtg4urWiD0   i3 = 3
display  "K1ABC/MM: @HB HEARTBEAT FN42 "
payload72 000010011110011011110111101010000100111000110101100000101100001101000000
crc12    0xf0e = 111100001110
msg87    000010011110011011110111101010000100111000110101100000101100001101000000011111100001110
parity87 100111010110010110001111000100101101000100111110111010100101100001110100001001111010011
tones    4256130472626170455047672454164117234256130023633675204706540541500374164256130
```

### More frame-builder outputs (reference frame builder, Normal, grid FN42)

Frames and `i3` only; tones follow from sections 2.3 – 2.5 (check against the vectors above).

| My call | Selected call | Input text | Frames (`i3`) | Display per frame |
|---|---|---|---|---|
| K1ABC/P | — | `W9XYZ SNR?` | `Vk64SVBkzs20` (3) | `K1ABC/P: W9XYZ SNR? ` |
| K1ABC | — | `W9XYZ/MM SNR?` | `AURtg4DOOiD0` (1), `J+8PCiY-W+JG` (2) | `K1ABC: `, `W9XYZ/MM SNR? ` |
| K1ABC | — | `@ALLCALL CQ` | `2URtg4DOP+++` (3) | `K1ABC: @ALLCALL CQ  ` |
| K1ABC | — | `W9XYZ HELLO` | `Vk64SVBkzty0` (1), `tYuK++++++++` (2) | `K1ABC: W9XYZ  `, `HELLO` |
| K1ABC | — | `W9XYZ>K2DEF HI THERE` | `Vk64SVBkzsK0` (1), `v9PddQMu4+Ht` (0), `y9PYF+++++++` (2) | `K1ABC: W9XYZ> `, `K2DEF HI THERE `, `92A` |
| K1ABC | W9XYZ | `GOOD MORNING` | `Vk64SVBkzty0` (1), `zqCJO7++++++` (2) | `K1ABC: W9XYZ  `, `GOOD MORNING` |

Notes: `K1ABC/P` only sets the FROM-portable bit (compare TV2's `…zs00` → `…zs20`). `@ALLCALL CQ` has no grid: extra = 0x7FFF | 0x8000, b3 = 7. The relay example shows a middle frame (`i3` = 0) and the checksum `92A` of `K2DEF HI THERE`. The last row shows auto-addressing (3.7 step 2) producing directed free text (command 31).

### Suggested black-box test (not yet done)

Generate TV1 – TV7 as 48 kHz WAV files with our encoder at f0 = 1500 Hz, start offset per submode, and play them into real JS8Call (or feed via a virtual audio cable) with the clock aligned; it must show the display strings above. Conversely, record real JS8Call transmissions of the same texts and check that our decoder outputs the same frames. Store the WAVs in `testdata/js8/`.

---

## Open questions

1. **Dictionary licensing.** Resolved: RustSDR is AGPL-3.0, so the dictionary (T9), copied as data from GPL-3.0 JS8Call, ships with it under compatible terms.
2. **No on-air / real-app black-box test yet.** Test vectors come from the reference encoder and frame builder only. A WAV round trip through real JS8Call (section "Suggested black-box test") is still to do; it would also confirm the amplitude/ramp behaviour is irrelevant.
   Still open: `adapters/rig` test `js8_dry_run_decodes` sends our own transmit audio through our own decoder. That checks our two halves against each other, not against JS8Call.
3. **Forks and versions.** Only `js8call/js8call` at `a7ff1be0b389` was read. The JS8Call-improved fork and older 2.2.x releases were not checked for protocol differences (e.g. whether any version enables Ultra, stops sending Normal-mode "legacy" data frames, or changed the HB acknowledgement text). The code comments say Normal-mode data frames are deprecated and may stop being sent in a later release.
4. **SNR floor.** The current C++ decoder floors SNR at −60 dB; the Fortran decoder (and JS8Call 2.2 and earlier) floored at −28 dB. Which floor to emulate in SNR replies is a product choice.
   **Resolved:** −60 dB, in `decode.rs` (`snr_db … .max(-60.0)`). The SNR estimator itself differs from 5.4 (see Implementation status).
5. **`ROSIDS` bug.** The reference mis-encodes text containing the word `ROSIDS` (dictionary index 262 143). We exclude that index when encoding; receivers of our text are unaffected.
   **Resolved:** `jsc.rs` never encodes indices 81 and 262 143 (`NEVER_ENCODE`) but still decodes them; test `jsc::tests::quirk_entries_still_decode`.
6. **Checksum byte encoding.** The reference computes CRC-16 over the platform's 8-bit text encoding. For ASCII text this is unambiguous; for the few allowed Latin-1 letters (T9 indices 10 704 – 10 735) Linux/macOS (UTF-8) and Windows (code page) builds may disagree. Suggest restricting checksummed text to ASCII.
   **Resolved:** `message::checksum` uses the Latin-1 byte of each character. Input is not restricted to ASCII.
7. **Heartbeat acknowledgement rate.** The reference rate-limits HB acknowledgements with a cache whose exact expiry semantics were not fully traced (roughly once per few minutes per station). Not an interoperability issue.
   Still open: the reply preview uses the 15-minute rule of `js8-messaging.md` 6.1 gate 5 (`directed.rs`, test `e6_heartbeat`).
8. **Allowed characters.** The reference editor allows ASCII 0x20 – 0x7F, 0x10, 0x1A and the extended Latin-1 letters from T9; Huffman (Normal) covers only the 44 characters in T5. We should restrict input to what the current submode can encode.
   Still open: `build_frames` upper-cases the text and uses Huffman only when every character is in T5. When no dictionary entry matches, the rest of the word is dropped (3.6.3). The transmit box does not restrict what the user types.
