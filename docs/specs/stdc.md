# Spec: Inmarsat-C / mini-C STD-C EGC (receive-only, broadcast only)

- **Spec author:** a spec author, from public Inmarsat/IMO/GMDSS documentation and open scytale-c / tekmanoid-style
  decoder *descriptions* read for facts only (frame geometry, BPSK parameters, descrambler recurrence, FEC
  geometry, packet/EGC field layout). All text here is written in the author's own words; no GPL source was
  copied or paraphrased line by line. **The spec author must not implement this spec** — a different agent
  implements from this document alone, without reading any GPL source.
- **Sources:** (rows added to `KNOWLEDGE.md` § Provenance)
  - sigidwiki "Inmarsat-C TDM" (frequencies, DBPSK NCSC, EGC = SafetyNET + FleetNET).
  - Wavecom W61PC/W74PC manual page "SAT-C-TDM / SAT-C-TDMA / SAT-C-EGC" (BPSK, 1200 Bd, R=1/2 K=7,
    10368-symbol/8.64 s TDM frame, unscrambled unique word, interleaving, required SNR >15 dB).
  - NASA NTRS 19940018330 (low-cost Inmarsat-C BPSK demodulator: unfiltered BPSK, rate-1/2 conv coding at
    1200 sym/s, carrier/phase estimation, symbol sync, matched filter, frame deinterleave, UW detect/track,
    erasure sensing, Viterbi).
  - thebaldgeek.github.io "stdc.html" and cartoonman WAVECOM pages (NCS channel table, service names).
  - scytale-c-derived C++ library `cropinghigh/inmarsatc` (`inmarsatc_decoder.*`, `inmarsatc_demodulator.*`,
    `inmarsatc_parser.*`), read by the spec author for **facts only**: frame geometry constants, UW bit
    patterns, descrambler recurrence, depermute/deinterleave dimensions, packet descriptor bytes, and the
    EGC (B1/B2) field layout.
  - **scytale-c** (https://bitbucket.org/scytalec/scytalec, branch `develop` @ b903ded, GPL-3.0-or-later per
    its file headers and `gpl-3.0.txt`; no SPDX tags), read by the spec author for **facts only**:
    `ScytaleC.Decoder` (UW finder, depermuter, deinterleaver, Viterbi, descrambler, frame constants) and
    `PacketDecoders` (packet checksum, frame-number time base, EGC area-address bit layout). The items marked
    *(confirmed from reference)* below come from this read. No code was copied.
  - Multiframe 0xBD/0xBE reassembly (§4.1), read for **facts only**: scytale-c `develop` @
    b903ded (`PacketDecoderBD.cs`, `PacketDecoderBE.cs`, `PacketDetector.cs`, `PacketDecoder.cs`,
    `MultiStreamFrameElements.cs`, `Interfaces/DataArgs.cs`) and `cropinghigh/inmarsatc` @ cda1242
    (`inmarsatc_parser.cpp`/`.h`, BD/BE decode and dispatch). Where the two differ, §4.1 says so.

## Implementation status
- **Implemented in:** `plugins/channels/stdc/src/` (`lib.rs` demod, UW search, `Assembler`; `frame.rs`
  pipeline, checksum, walk; `egc.rs` B1/B2 parse; `synth.rs` test encoder); the K=7 r=1/2 Viterbi is the
  shared soft-decision `sdr_dsp::viterbi::Viterbi` (`crates/sdr-dsp/src/viterbi.rs`), also used by wxsat LRPT.
  App view: `crates/sdr-app/src/ui/stdc.rs`.
- **Done:** §2 Costas + Gardner demod (hard decisions), §3.1–§3.5 frame pipeline, §4 walk and checksum (the
  two zeroed check bytes are summed as value 0), §4.1 multiframe 0xBD/0xBE reassembly with the frame-gap rule,
  §5 B1/B2 parse and double-header join, §5.1 service table, §5.2 NAVAREA number from A[1], §5.3 IA5/hex,
  §6 lock state + C/N0/BER estimate, §8 message list (Distress/Urgency pinned) and lock indicator.
- **Partial:** §2 the matched filter is a plain lowpass FIR, not RRC; no CMA equalizer. §4 descriptors 0x7D
  (only its frame number is read), 0x81 and 0xAB are walked, not surfaced as context.
- **Done:** §5.2 rectangle/circle decode (`egc.rs` `area`, test `area_addresses`) and their point on the §8 map.
- **Not implemented:** §2 item 7 soft symbols (the Viterbi gets hard bits as ±1); a real capture in
  `testdata/` (§9).
- **Tests:** `frame.rs`: `frame_pipeline_round_trips`, `descramble_is_self_inverse_and_deterministic`,
  `unique_word_is_doubled_bits_and_not_periodic`, `viterbi_corrects_a_bit_error`, `walk_applies_length_rules`;
  `lib.rs`: `multiframe_spec_vectors`, `multiframe_negative_cases`, `multiframe_times_out`,
  `egc_boundary_drops_addressed_traffic`, `b1_b2_double_header_joins`, `end_to_end_iq_decodes_egc`,
  `end_to_end_multiframe_egc`, `decodes_from_any_start_in_the_frame`; `egc.rs`:
  `parses_egc_header_and_ia5_text`, `distress_priority_and_sar_category`.
- **Deviations from this spec:** §3.4 the Viterbi traces back from the best final state (lowest-numbered on a
  tie) and assumes no tail, instead of forcing the state-0 path for the last 6 bits. §3.1 after the first
  in-tolerance UW hit it slides 4 more symbols and keeps the closest (the "ours" refinement). §4.1.3 a BD
  that times out is shown as a truncated part, not discarded silently.
- **`shortcut:` limits in the code:** `frame.rs`: hard-decision Viterbi input only, so weak frames that soft
  decisions would save are lost. `lib.rs`: C/N0 is a rough symbol-SNR estimate and BER comes from the UW
  distance; neither is calibrated.

---

## Scope and boundary (HARD RULE)

**Decode ONLY broadcast EGC (Enhanced Group Call): SafetyNET and FleetNET.** These are open maritime-safety
and commercial broadcasts addressed to groups/areas, not to any one vessel.

**Do NOT decode private or addressed LES store-and-forward message traffic.** Specifically, the implementer
must *not* decode the content of addressed/individual packet types (e.g. individual poll `0xA3`, individual
`Message` `0xAA`, confirmation `0xA8`, login/ack/distress-alert-ack packets). Those carry traffic directed at
a named mobile terminal. The decoder produces **no position or identity of any individual vessel** beyond
what a broadcast EGC message's own text contains. SafetyNET area addresses (NAVAREA/METAREA, rectangles,
circles) and the broadcast text are in scope; a mobile's identity is not.

Implementation rule: the packet dispatcher recognises every descriptor (to walk the frame correctly), but
only the **EGC double-header packets `0xB1` / `0xB2`** (and the Bulletin Board `0x7D` and Announcement `0x81`
for channel/LES context and the message list) are parsed into user-visible output. Addressed-traffic
descriptors are counted/skipped, never surfaced as content.

---

## 1. Signal

| Item | Value |
|---|---|
| Direction | Forward (space-to-earth) **TDM** carrier; L-band downlink |
| Band | ~1537.0–1545.0 MHz (MSS L-band). Known NCS/EGC carriers: AOR-W 1537.70, IOR 1537.10, AOR-E 1541.45, POR 1541.45 MHz. Individual LES TDM carriers lie nearby in the same band. |
| Modulation | BPSK, unfiltered/narrowband; the NCS "common channel" is often described as **DBPSK** (differential), see §2 on absolute vs differential phase |
| Symbol rate | **1200 symbols/s** (= 1200 Bd). One symbol = one coded bit before FEC |
| Occupied bandwidth | ~2.5 kHz signal; use a 5–10 kHz receiver passband |
| Carrier | Continuous — the TDM carrier transmits even with no user messages (idle/fill frames) |
| Error protection | Convolutional code **rate 1/2, constraint length K = 7** → 600 bits/s net user rate before framing overhead |
| TDM frame | **10368 symbols = 8.64 s** per frame, highly interleaved and scrambled, with an unscrambled unique word for frame sync |

A later implementer sees STD-C as a very slow, very narrow BPSK carrier. One 8.64 s frame yields **640 bytes**
of descrambled packet data (see §3).

### 1.1 Band plan / channel roles
- **NCSC (Network Co-ordination Station Common channel):** the per-ocean-region common channel listed above.
  It carries the Bulletin Board, EGC broadcasts, and signalling. For EGC-only reception, tuning the regional
  NCSC carrier is sufficient.
- **LES TDM channels:** individual Land Earth Station carriers in the same band; EGC can also appear here, but
  the common-channel EGC on the NCSC is the primary target.

---

## 2. Demodulation chain (from IQ to hard/soft symbols)

Input: complex baseband IQ centred on (or near) the carrier. Reference implementations run the whole chain at
**48 kHz** complex sample rate (40 samples/symbol at 1200 sym/s); any convenient rate that is an integer
multiple of 1200 works. The RTL-SDR path in the wild uses ~250 kHz capture decimated down.

Stages (describe *what*, not a specific library's code):

1. **AGC / normalisation** — bring the complex signal to roughly unit magnitude so later loop gains are stable.
2. **Coarse carrier placement** — the carrier offset after tuning is small but nonzero. A practical trick
   (used by reference decoders) is to start the carrier-recovery NCO *above* the expected sync tone (e.g. a
   2600 Hz default inside a 500–4500 Hz search window) and let the loop pull down onto the carrier.
3. **Matched filtering** — BPSK matched filter / root-raised-cosine receive filter. Rolloff is a tuning
   parameter (not fixed in the sources; treat as ~0.3–0.5, confirm against a capture). Unfiltered-BPSK
   demodulators (NASA 19940018330) instead use a simple integrate-and-dump matched filter.
4. **Carrier recovery (Costas loop)** — a BPSK (order-2) Costas loop recovers carrier phase/frequency.
   Reference loop constant: `alpha ≈ 0.0065`, `beta = alpha²/4`. Lock is detected when the running
   phase-error sum trends to ~0 (|errsum| below a small threshold such as 1.0). This loop value feeds the
   lock indicator (§8).
5. **Symbol timing recovery** — a Gardner-style timing-error detector / interpolator locks the 1200 Hz symbol
   clock. Optionally a short CMA equalizer (reference: 9 taps) cleans residual ISI.
6. **Phase resolution** — BPSK has a 180° ambiguity. The frame UW exists in two polarities (§3.1); the UW
   finder resolves absolute polarity by matching the "normal" or the bit-inverted unique word, so a true
   absolute-phase lock is not required. **No differential decoding is applied anywhere** — not before the UW
   search and not before the Viterbi. The channel is treated as plain (coherent) BPSK: one hard decision per
   symbol from the sign of the in-phase sample (positive → 1), the UW match picks the polarity, and a
   reversed-polarity frame is complemented as a whole (§3.1). *(confirmed from reference)* The "DBPSK" label in
   some sources should not be implemented as a differential pre-decode.
7. **Soft/erasure symbols** — produce one value per symbol. The reference Viterbi takes an **8-bit
   offset-binary soft value**: 0–255, **128 = erasure** (no information), **high values = bit 1, low values =
   bit 0**. The reference demodulator only makes hard decisions and maps them to **0 → 28, 1 → 228** before
   the Viterbi (i.e. ±100 around 128). *(confirmed from reference)* A true soft demodulator should map its
   in-phase value onto the same scale (bit 1 above 128). Hard-only decoding works but loses coding gain on weak
   signals.

Output of this stage: a continuous stream of per-symbol values at 1200/s, plus a lock flag and an error metric.

---

## 3. Frame / bitstream (symbols → 640 packet bytes)

The frame pipeline is five stages. Buffer symbols into one **10368-symbol** frame once the unique word is
found, then: **unique-word strip → depermute → deinterleave → Viterbi → descramble**.

Frame geometry (all confirmed constants):

| Constant | Value | Meaning |
|---|---|---|
| Frame length | **10368** symbols (8.64 s) | one TDM frame incl. UW |
| Block layout | **64 blocks × 162 symbols** | 64·162 = 10368 |
| UW per block | **2 symbols** at block start | 64·2 = **128 UW symbols** total |
| Data symbols | **10240** | 64 × 160 (after stripping 2 UW symbols per block) |
| Viterbi output | **640 bytes** = 5120 bits | 10240 coded symbols ÷ 2 (rate 1/2) |
| Usable bytes | **639** + 1 flush byte | the last byte flushes the encoder back to state 0 |

The **"16-symbol flush"** of the frame literature is not an extra field: it is the encoding of the final
(flush) byte, i.e. the last 16 of the 10240 coded symbols. Frame = 128 UW symbols + 10240 coded symbols =
10368, nothing else. The encoder starts each frame in state 0 and the flush returns it to state 0, so every
frame decodes on its own. *(confirmed from reference)*

Symbol numbering used below: **T[n], n = 0 … 10367**, is the frame in **time order**, T[0] being the first
symbol received (the first UW symbol of transmitted block 0). Transmitted block (row) **j = 0 … 63** occupies
T[162·j … 162·j + 161]; within a block the 2 UW symbols come first, then 160 data symbols in ascending column
order. (The reference stores the frame newest-first and reverses it before depermuting; that is an internal
detail — work in time order.)

### 3.1 Unique word (frame sync) *(confirmed from reference)*
The UW is a **64-bit** pattern, **one bit per transmitted block**, and each bit is sent **twice**: the 2
symbols at the head of transmitted block j are both equal to UW bit j (j = 0 … 63, in **transmission order**,
i.e. before depermuting). In interleaver terms, columns 0 and 1 of the 64 × 162 matrix are identical and
hold the UW. 2 · 64 = 128 UW symbols, matching the "128-symbol UW" in the frame literature. The UW is sent
**unscrambled** and is never descrambled or decoded; it is simply dropped after sync (§3.2).

Normal-polarity UW, bit j for transmitted block j = 0 … 63 (first bit first):
```
0000 0111 1110 1010 1100 1101 1101 1010
0100 1110 0010 1111 0010 1000 1100 0010
```
(32 ones, 32 zeros.) Reverse-polarity UW = bitwise complement.

The full **128 UW symbols in transmission order**, normal polarity (symbols T[162·j] and T[162·j+1] for
j = 0 … 63, grouped 8 per group = 4 blocks per group):
```
00000000 00111111 11111100 11001100 11110000 11110011 11110011 11001100
00110000 11111100 00001100 11111111 00001100 11000000 11110000 00001100
```
These 128 symbols are **not contiguous on air**: each pair is followed by that block's 160 data symbols.

**Not a half-frame repetition.** The 128-symbol sequence is "each bit doubled", not "64 bits sent twice". The
64-bit pattern is not periodic: comparing it with every cyclic block-rotation of itself (computed by the spec
author), the smallest disagreement is **28 of 64 blocks = 56 of 128 symbols** (at the half-frame rotation of 32
blocks; all other rotations differ in 30–36 blocks). Against the complemented pattern the smallest disagreement
over all rotations is also 28 blocks (56 symbols). So a frame start, a half-frame offset and a polarity flip are
far apart: a frame misaligned by any whole number of blocks scores ≥ 56 mismatches, well above the tolerance.
A model that repeats the 64-bit pattern twice is wrong and makes half-frame offsets ambiguous — do not use it.

How the reference searches:
- **Input:** hard symbols (0/1) in time order, **no differential decoding**.
- **Metric:** for a candidate frame start s, for each j = 0 … 63 compare both T[s + 162·j] and
  T[s + 162·j + 1] with UW bit j; count mismatches (0 … 128). Count separately against the complement.
- **Decision:** declare a frame if either count is **≤ tolerance**. Tolerance is user-settable 0 … 30,
  **default and maximum 30**. If the complement count is within tolerance the frame is reversed polarity and
  **every symbol of the frame (UW and data) is complemented** before depermuting.
- **Search schedule:** the test is re-run for every new symbol (sliding window of 10368). After a frame is
  declared, the next search starts only after another full 10368 symbols have arrived, so consecutive frames
  are taken back-to-back without re-searching mid-frame (a simple flywheel).
- **Mid-frame polarity slips:** the reference flags a frame as "mid-stream reversed" when the mismatch count
  is odd (the two copies of a UW bit disagree). When it detects a frame after a gap of more than 1.6 frames, it
  also tries to rescue the partial frame before it by complementing its tail and re-testing. Both are optional
  extras.
- **Our recommendation (not from the reference):** the first offset that drops to ≤ 30 can be one symbol early
  on noisy input (a one-symbol slip pairs one UW symbol with one data symbol, ~32 expected mismatches). Prefer
  the offset with the **lowest** count within ±2 symbols of the first hit, and confirm with the next frame at
  +10368.

### 3.2 Depermute (block de-permutation) *(confirmed from reference)*
The 64 blocks are sent in a permuted order. With interleaver row **i** (0 … 63) and transmitted block **j**:
```
j = (23 · i) mod 64        i = (39 · j) mod 64        (23 · 39 = 897 ≡ 1 mod 64)
```
So depermuted row i is transmitted block `src(i) = (23·i) mod 64`, read from T in time order:
row i = T[162·src(i) … 162·src(i) + 161]. Examples: row 0 ← block 0, row 1 ← block 23, row 2 ← block 46.
`src(i) = 23·i mod 64` is **confirmed**, provided T is in time order (first received symbol first).
The 2 UW symbols are dropped **after** depermuting (the reference drops them while loading the deinterleaver);
since they sit at the head of every block, dropping them before or after gives the same result.

### 3.3 Deinterleave *(confirmed from reference)*
Write the 64 depermuted rows, without their 2 UW symbols, **row by row** into a 64 × 160 matrix M
(M[i][c] = symbol c of row i's data, c = 0 … 159), then read it **column by column** (all 64 rows of column 0,
then column 1, …). The coded-symbol stream C[k], k = 0 … 10239, is therefore:
```
C[64·c + i] = M[i][c] = T[ 162 · ((23·i) mod 64) + 2 + c ]        i = 0…63, c = 0…159
```
Equivalently, the data symbol at T[162·j + 2 + c] is coded symbol C[64·c + ((39·j) mod 64)]. On the
transmit side the encoder output fills the matrix column by column (64 at a time, top to bottom) and the rows
are sent in the permuted order above, UW first.

### 3.4 Viterbi (convolutional FEC decode) *(confirmed from reference)*
Decode the 10240 coded symbols C[0 … 10239] as **5120 symbol pairs (C[2t], C[2t+1])**, one pair per info bit
t, with a **K = 7, 64-state** Viterbi decoder, producing **5120 bits = 640 bytes**.

- **Code:** the NASA-standard K=7 rate-1/2 pair, **no output inversion**. Let u[t] be the encoder input bit at
  step t (u before t = 0 is 0):
  - **first symbol** C[2t] = u[t] ⊕ u[t−2] ⊕ u[t−3] ⊕ u[t−5] ⊕ u[t−6]
  - **second symbol** C[2t+1] = u[t] ⊕ u[t−1] ⊕ u[t−2] ⊕ u[t−3] ⊕ u[t−6]

  In octal with the current input as the most significant of 7 bits that is **133 first, then 171**
  (0o133 = 0x5B, 0o171 = 0x79). In the opposite bit order (current input = bit 0, oldest = bit 6, the
  convention of Karn's 1995 decoder) the same masks read **0x6D first, 0x4F second**. Note it is 133 *first*,
  the reverse of the CCSDS ordering, and neither output is inverted. (Derived by the spec author from the
  reference's butterfly table; the solution is unique.)
- **Polarity:** both generators have odd weight, so complementing every input bit complements every coded
  symbol. A missed polarity flip therefore decodes to complemented data, not to garbage — rely on the UW
  polarity (§3.1).
- **Start/end:** start with state 0 favoured (state 0 metric 0, all others very negative). The decoder runs
  over all 5120 steps; the last 6 decoded bits are taken from the state-0 path (they are flush zeros).
  The implementation starts in state 0 but traces back from the best final state (lowest-numbered
  on a tie) with no tail assumed; the round-trip tests pass either way.
- **Soft input:** §2 item 7 (0–255, 128 erasure, high = 1). The reference builds its branch-metric table from
  a Gaussian model with amplitude 100, Es/N0 5 dB, bias 0, scale 4, and keeps the larger metric.
- **Output bit order:** decoded bit t is placed MSB-first: byte ⌊t/8⌋, bit 7 − (t mod 8). §3.5 then reverses
  each byte.

### 3.5 Descramble *(confirmed from reference)*
Two steps on the 640 Viterbi bytes:

1. **Reverse the bit order of every byte** (bit 0 ↔ bit 7, 1 ↔ 6, 2 ↔ 5, 3 ↔ 4). Net effect with §3.4: info
   bit t lands in packet byte ⌊t/8⌋ at bit (t mod 8) — bytes are sent **LSB first**.
2. **Complement 4-byte groups.** Split the 640 bytes into **160 groups of 4**. A flag sequence f[0 … 159]
   says which groups to complement (all 32 bits of group g are inverted when f[g] = 1).

Flag generator: an 8-bit register R, **seed 0x80**, reset to the seed **at every frame** (the reference
computes the 160 flags once and applies the same table to every frame). For g = 0 … 159:
f[g] = bit 0 of R; new bit = bit 0 ⊕ bit 2 ⊕ bit 3 ⊕ bit 4 of R (mask 0x1D); R = (R shifted right by 1) with
the new bit in bit 7. (The reference names register bits x7 … x0 from bit 0 upward, hence "x7 ⊕ x5 ⊕ x4 ⊕ x3";
the old wording here was ambiguous — use the masks.) The register has period 255.

The 160 flags, f[0] first, written as 20 bytes with f[0] as the MSB of the first byte (74 ones):
```
01 1C 4B 81 92 6E 41 5B 59 61 F6 F5 D1 0D 8F 39 8B 48 A5 4E
```
(First flags: 0000000100011100…; groups 7, 11, 12, 13 are the first complemented ones.) The seed 0x40 in
some older documents is wrong.

The UW symbols are *not* descrambled (they were unscrambled on air and already stripped).

Result: **640 descrambled packet bytes per frame.** A frame number is carried in the descrambled stream
(reference: bytes [2],[3] → `frame_no = byte2<<8 | byte3`); use it to order and de-duplicate frames and to tie
EGC continuation packets together. *(confirmed from reference)* Precisely, these are offsets +2/+3 of the
**Bulletin Board packet `0x7D`**, which normally opens the frame at byte 0; only trust the number when that
packet's checksum (§4) passes. The frame number counts 8.64 s frames from **00:00 UTC** (10000 frames per day):
time of day = frame_no × 8.64 s.

### 3.6 Frame quality
Carry a per-frame confidence: UW Hamming distance, Viterbi path metric / corrected-symbol count, and a derived
BER estimate. A frame failing the UW tolerance is dropped. These feed the C/N0 and lock display (§8).

---

## 4. Packets (walking the 640-byte frame)

The 640 bytes are a sequence of variable-length packets, each starting with a **descriptor byte**. Length
rules:

| Descriptor form | Condition | Packet length (bytes incl. descriptor) |
|---|---|---|
| Short | bit 7 == 0 (`desc & 0x80 == 0`) | `(desc & 0x0F) + 1` |
| Medium | `desc >> 6 == 0b10` (0x80–0xBF) | `frame[pos+1] + 2` (second byte is a length) |
| Long / fill | otherwise | consume remainder of frame (`640 - pos`) |
| End | `desc == 0x00` | end of frame; stop walking |

Descriptor table (for correct frame walking; **only the EGC/context rows are surfaced to the user** — §Scope):

| Hex | Name | Surfaced? |
|---|---|---|
| 0x27 | Logical Channel Clear | no (walk only) |
| 0x2A | Inbound Message Ack | no |
| 0x08 | Acknowledgement Request | no |
| 0x6C | Signalling Channel | no |
| 0x7D | Bulletin Board | context (channel/LES/network info) |
| 0x81 | Announcement | context (upcoming EGC) |
| 0x83 | Logical Channel Assignment | no |
| 0x91 | Distress Alert Ack | no (addressed) |
| 0x92 | Login Ack | no (addressed) |
| 0x9A | Enhanced Data Report Ack | no (addressed) |
| 0xA0 | Distress Test Request | no |
| 0xA3 | Individual Poll | **no — addressed traffic, do not decode content** |
| 0xA8 | Confirmation | **no — addressed** |
| 0xAA | Message | **no — addressed store-and-forward traffic** |
| 0xAB | LES List | context (LES id ↔ name table) |
| 0xAC | Request Status | no |
| 0xAD | Test Result | no |
| **0xB1** | **EGC double header, part 1** | **YES — broadcast EGC** |
| **0xB2** | **EGC double header, part 2** | **YES — broadcast EGC** |
| 0xBD | Multiframe Packet Start | yes, only to reassemble an EGC that spans frames |
| 0xBE | Multiframe Packet Continue | yes, only to reassemble an EGC |

**Packet checksum** *(confirmed from reference)*: every short/medium packet ends in a 2-byte check value
(the packet length above includes it; the last two bytes, high byte first). Compute it by running two 8-bit
sums (mod 256) over all bytes of the packet, with its last two bytes taken as 0: for each byte B,
C0 = C0 + B, then C1 = C1 + C0 (both start at 0). The check value is CB1 = C0 − C1 and CB2 = C1 − 2·C0
(mod 256), stored as CB1 then CB2. The reference accepts a packet whose stored value equals this **or is
0x0000** (some packets carry no check value). Drop a packet whose check fails.
The implementation (`checksum` in `frame.rs`) follows this exactly: the two check bytes are
not skipped but summed as value 0, so they still advance C1.

Walking rule: start at byte 0, read descriptor, compute length, parse (or skip), advance `pos += length`,
repeat until `0x00` or end of frame. Unknown descriptors fall into the "consume remainder" rule — stop and
wait for the next frame rather than mis-parsing.

### 4.1 Multiframe EGC reassembly (0xBD / 0xBE) *(confirmed from reference unless marked "ours")*
An inner packet that does not fit in the rest of a frame is sent in pieces: a **Multiframe Packet Start
`0xBD`** carries the first piece, and one or more **Multiframe Packet Continue `0xBE`** packets carry the
rest. Neither wrapper adds a header of its own beyond descriptor + length: the BD body *is* the start of the
inner packet (its own descriptor and length byte included), and a BE body is just the next run of inner
bytes. There is no message id, sequence number, part count or frame number in either wrapper.

**Scope (unchanged HARD RULE):** keep the reassembly buffer only when the inner descriptor is **`0xB1` or
`0xB2`** (EGC). A BD whose inner descriptor is anything else — in particular addressed **`0xAA`** Message
traffic, which the reference shows does occur inside BD — is walked and checksummed but its bytes are never
stored, and any BE that follows it is dropped unread (see "orphan BE" below).

#### 4.1.1 0xBD layout (Multiframe Packet Start)
A medium packet (§4): packet length **N = byte[+1] + 2**, which includes the 2-byte check value at the end.

| Offset from `pos` | Width | Field |
|---|---|---|
| +0 | 1 | `0xBD` |
| +1 | 1 | Length; N = value + 2 |
| +2 | 1 | **Inner descriptor** (first byte of the inner packet) — must be `0xB1`/`0xB2` to keep |
| +3 | 1 | **Inner length byte** (second byte of the inner packet): inner total length **M = value + 2** |
| +4 … +N−3 | N − 6 | First part of the inner packet's body (for EGC: inner offset +2 onwards, i.e. the service code is at BD offset +4) |
| +N−2, +N−1 | 2 | BD's own check value (§4), over the BD packet bytes +0 … +N−1 |

- The **first piece** is BD bytes +2 … +N−3: **F = N − 4 bytes**, copied to inner offsets 0 … F−1 of a
  fresh buffer of M bytes. Inner offset k = BD offset k + 2 for k < F.
- M is computed from the inner descriptor with the §4 length rule: medium (0x80–0xBF) → `byte[+3] + 2`;
  short (bit 7 = 0) → `(desc & 0x0F) + 1`. For EGC the inner packet is always medium, so **M = byte[+3] + 2**,
  at most 257. (A long/fill inner descriptor ≥ 0xC0 gives no length; the reference then fails on it — drop it.)
- M counts the inner packet's 2 check bytes, but **those 2 bytes are never transmitted** (§4.1.4): the
  pieces together carry exactly **M − 2** bytes.

#### 4.1.2 0xBE layout (Multiframe Packet Continue)
Also a medium packet: packet length **N = byte[+1] + 2**.

| Offset from `pos` | Width | Field |
|---|---|---|
| +0 | 1 | `0xBE` |
| +1 | 1 | Length; N = value + 2 |
| +2 … +N−3 | N − 4 | Next run of inner-packet bytes, appended at the current fill position |
| +N−2, +N−1 | 2 | BE's own check value (§4), over the BE packet bytes +0 … +N−1 |

The BE body has no inner descriptor, no offset and no identifier: its N − 4 bytes simply continue where the
previous piece stopped.

#### 4.1.3 Matching and state
- **One pending buffer per received channel** (per demodulated carrier / stream). No identifier ties a BE to
  its BD; a BE always belongs to **the most recent BD on the same channel**. A new BD replaces any pending
  buffer (the old one is discarded).
- BD and BEs are matched **across frames in reception order**. The reference does not compare frame numbers
  and has no time-out (see the frame-gap rule below, ours). A BE in the same frame as its BD is handled the
  same way.
- **Checks:** BD and BE each carry their own §4 check value. A BD that fails its check clears the pending
  buffer (nothing is started). A BE that fails its check discards the pending buffer.
- **Orphan BE:** a BE with no pending buffer (BD missed, BD failed its check, or BD held a non-EGC inner
  packet) is dropped; its bytes are never shown.
- **Complete:** after appending a BE, the buffer is complete when the fill count reaches **M − 2**. Then:
  1. the last 2 bytes of the M-byte buffer stay **0x00 0x00** (the untransmitted inner check value);
  2. decode the M-byte buffer as a single packet starting at offset 0 with the normal dispatcher (§4, §5):
     its §4 check value is 0x0000, which §4 already accepts; the §5 payload length
     `M − 2 − 8 − L` excludes those 2 zero bytes;
  3. clear the pending buffer. Decode only the one packet at offset 0; do not walk on past it.
  The reassembled packet takes the **frame number and time of the frame holding the completing BE**.
- **Overflow:** if a BE would take the fill count past M − 2 the parts do not belong together — discard the
  pending buffer and the BE (ours; one reference silently drops the extra bytes, the other errors out).
- **BE that leaves the buffer short of M − 2:** keep it pending and append the next BE (ours; matches
  `cropinghigh/inmarsatc`; scytale-c instead discards the buffer after any BE that does not complete it, so
  it only ever joins BD + exactly one BE). Since M ≤ 257 and one BE can carry up to 253 bytes, BD + one BE is
  the normal case.
- **BD alone already complete** (F ≥ M − 2): the references never complete on a BD. Treat F > M − 2 as
  invalid (drop) and F = M − 2 as complete straight away (ours; should not occur on air).
- **Out of order / missing parts:** there is no sequence number, so out-of-order parts cannot be detected,
  only their effects (overflow, or text that runs on wrongly). A lost BE leaves the buffer pending.
- **Frame-gap / time-out rule (ours, not in either reference):** discard the pending buffer when (a) a frame
  is lost — the next frame's valid Bulletin Board frame number (§3.5) is not the BD frame's number + 1
  (mod 10000), or no frame was found within one frame period — or (b) the frame after the BD's frame has been
  fully walked without completing it. This stops a stale BD from being glued to an unrelated BE after a
  dropout, which the references allow.
  The implementation does not throw the timed-out part away silently: it ends the pending buffer
  and shows the part received as an EGC marked truncated (the app labels it "(incomplete)"), because the start
  of a safety broadcast is still useful. A BE arriving after the time-out is an orphan. Test:
  `multiframe_times_out` (lost frame number, a walked frame without the BE, no frame in a frame period, and
  the 9999 → 0 day wrap).

#### 4.1.4 Inner check value
The inner packet's own 2-byte check value is **not sent**: the pieces carry M − 2 bytes and the reassembled
buffer ends in two zero bytes. Integrity rests on the BD and BE check values only. The reference accepts the
zero value as "no check value" (§4); its authors note this as a workaround they did not resolve (Open
question 5).

#### 4.1.5 Worked test vector *(derived)*
Computed by the spec author from this section and §4/§5, not taken from any capture or reference output.
Inner EGC packet, M = 25 bytes (`0xB1`, length byte 0x17): service code 0x31 (NAVAREA/METAREA, L = 4),
byte +3 = 0x21 (no continuation, priority 1 Safety, repetition 1), message id 0x1234, packet number 1,
presentation 0 (IA5), address `00 01 00 00` (NAVAREA I), text "HELLO WORLD". As reassembled (last 2 bytes
zero, not transmitted):
```
B1 17 31 21 12 34 01 00 00 01 00 00 48 45 4C 4C 4F 20 57 4F 52 4C 44 00 00
```
(a) BD + one BE — first piece F = 10 bytes, BE carries the remaining 13 (10 + 13 = 23 = M − 2):
```
BD 0C B1 17 31 21 12 34 01 00 00 01 D8 FD
BE 0F 00 00 48 45 4C 4C 4F 20 57 4F 52 4C 44 A3 74
```
(b) Same inner packet, BD + two BEs (8 + 5 bytes) — completes only under the "keep pending" rule above:
```
BD 0C B1 17 31 21 12 34 01 00 00 01 D8 FD
BE 0A 00 00 48 45 4C 4C 4F 20 03 A1
BE 07 57 4F 52 4C 44 96 1D
```
Expected for both: every wrapper passes its §4 check; the reassembled buffer equals the 25 bytes above; it
decodes as an EGC with service 0x31, Safety, message id 0x1234, NAVAREA 1, text "HELLO WORLD". Negative
cases: flip any byte of a wrapper → that wrapper fails its check and nothing is output; drop the BD → both
BEs are orphans and dropped; replace the inner `B1` by `AA` (fixing the BD check value) → nothing is stored or
output.

---

## 5. EGC packet layout (0xB1 / 0xB2)

Both descriptors share one layout; `0xB1` and `0xB2` are the two halves of an EGC "double header". Both are
**medium-length** packets (`length = frame[pos+1] + 2`).

| Offset from `pos` | Field | Decode |
|---|---|---|
| +0 | Descriptor | 0xB1 or 0xB2 |
| +1 | Length | packet length = value + 2 |
| +2 | **Service code / message type** | 1 byte; maps to service + address length (§5.1) |
| +3, bit 7 | Continuation flag | `(b>>7) & 1` — message continues in a later packet |
| +3, bits 6–5 | **Priority** | 0 Routine, 1 Safety, 2 Urgency, 3 **Distress** |
| +3, bits 4–0 | Repetition | repeat count/number for the broadcast |
| +4..+5 | **Message id (sequence)** | 16-bit `b4<<8 | b5` |
| +6 | Packet number | sequence within the message; `== 1` marks the first/new payload packet |
| +7 | Presentation | IA5 vs binary indicator for the text (0 = IA5 text) |
| +8 .. +8+L−1 | **Address** | L = address length from service code (§5.1); NAVAREA / area / group id |
| +8+L .. end | **Message text (payload)** | length = `packet_length − 2 − 8 − L`; trailing CRC excluded |

Notes:
- **Priority = 3 (Distress)** flags SAR/distress broadcasts for prominent display.
- **LES id and C/N0 are not fields inside B1/B2.** The originating **LES/NCS identity** is taken from the
  channel context (the NCS ocean region being tuned, and the Bulletin Board `0x7D` / LES List `0xAB` tables).
  **C/N0 is a receiver-side measurement** from the demodulator/frame quality (§8), shown alongside each
  message, not a transmitted header value. (If a specific EGC subtype does carry an LES identity in its
  address, surface it; otherwise show the ocean-region/NCS source — see Open Questions.)

### 5.1 Service code → address length and meaning
The service code (offset +2) selects both the human-readable service/area type and the number of address
bytes to consume:

| Code | Service / message type | Address bytes |
|---|---|---|
| 0x00 | System — All-ships general call | 3 |
| 0x02 | **FleetNET** — Group Call | 5 |
| 0x04 | **SafetyNET** — rectangular-area navigational warning | 7 |
| 0x11 | System — Inmarsat System Message | 4 |
| 0x13 | **SafetyNET** — coastal warning | 6 |
| 0x14 | **SafetyNET** — shore-to-ship distress, circular area | 7 |
| 0x23 | System — EGC System Message | 6 |
| 0x24 | **SafetyNET** — circular-area warning | 7 |
| 0x31 | **SafetyNET** — NAVAREA / METAREA warning | 4 |
| 0x33 | System — Download Group Identity | 6 |
| 0x34 | **SafetyNET** — SAR, rectangular area | 7 |
| 0x44 | **SafetyNET** — SAR, circular area | 7 |
| 0x72 | **FleetNET** — Chart Correction Service | 5 |
| 0x73 | **SafetyNET** — Chart Correction, fixed areas | 6 |
| other | Unknown | 3 (default) |

Message categories to label in the UI: **SAR** (0x14, 0x34, 0x44), **navigational/meteorological warnings**
(0x04, 0x13, 0x24, 0x31), **shore-to-ship / coastal** and **chart correction** (0x72, 0x73), **FleetNET
commercial group** (0x02), **NAVAREA/METAREA** (0x31).

### 5.2 Address / NAVAREA decoding
The address field encodes the geographic target. For area services the address carries NAVAREA/METAREA number
and, for rectangular/circular services, a coordinate + extent describing the area. Minimum viable decode
(matches reference maturity): byte 0 of the address is a type/coordinator byte; the remaining `L−1` bytes are
the area parameters.

- **Coastal (0x13) and NAVAREA/METAREA (0x31):** decode the NAVAREA number (1–21, roman I–XXI) and
  coordinator so the message can be filed by area.
- **Rectangular area (0x04, 0x34):** a corner latitude/longitude plus a width/height extent (degrees).
- **Circular area (0x14, 0x24, 0x44):** a centre latitude/longitude plus a radius.
- **Bit layout** *(confirmed from reference)*. Let A[0 … L−1] be the address field (starting at packet offset
  +8). The reference does not interpret A[0]; the area data starts at **A[1]** (packet offset +9). Bits are
  numbered 7 (MSB) … 0.

  | Service | A[1] | A[2] | A[3] | A[4] |
  |---|---|---|---|---|
  | 0x00 all ships, 0x31 NAVAREA/METAREA | NAVAREA/METAREA number (1–21) | – | – | – |
  | 0x13 coastal | NAVAREA number (reference decodes only this byte) | not decoded | – | – |
  | 0x04, 0x34 rectangle | bit 7: 1 = South, 0 = North; bits 6–0: SW-corner latitude, whole degrees | SW-corner longitude, whole degrees (0–255) | bit 7: 1 = West, 0 = East; bits 6–0: extent northward (0–127) | extent eastward (0–255) |
  | 0x14, 0x24, 0x44 circle | as rectangle: hemisphere bit + centre latitude, whole degrees | centre longitude, whole degrees | bit 7: 1 = West, 0 = East; bits 6–0: radius high 7 bits | radius low 8 bits (radius = 15 bits) |

  Latitude/longitude are **whole degrees with a hemisphere bit**; there is no half/quarter-degree field. The
  reference treats the rectangle extents and the circle radius as **nautical miles** (it plots corners by
  great-circle offsets of extent × 1.852 km from the SW corner). The SafetyNET user manual describes rectangle
  extents in **degrees** — the unit is still open (see Open Questions); plot circles now, and rectangles only
  once the unit is checked against a broadcast whose text states the area.

Boundary reminder: these are **broadcast area addresses**, never an individual vessel's position/identity.

### 5.3 Message text (IA5)
EGC text is **IA5** (7-bit ASCII). Extract the payload bytes (offset +8+L to end−CRC) and mask each byte with
`0x7F` to get the character. When presentation (offset +7) marks the payload binary, or a binary-content
heuristic trips (control characters outside the printable/newline set), present as a hex dump instead of text.
Normalise CR/LF for display. The message text is the authoritative human content of the broadcast.

---

## 6. C/N0 and lock (receiver-side metrics)

STD-C is a **weak, narrowband** signal. There is no C/N0 field on air; derive it at the receiver:

- **Lock:** from the Costas carrier loop (phase-error sum near zero) plus a steady UW match frame-to-frame.
  Show a 3-state indicator: searching / carrier lock / frame sync.
- **C/N0 estimate:** from the post-lock SNR (signal power vs noise in the ~2.5 kHz band) and the frame BER /
  Viterbi corrections. The Wavecom reference requires **>15 dB SNR (20 dB recommended)** in-band; expressed as
  carrier-to-noise-density this is roughly **C/N0 ≈ 31–40 dBHz** for reliable decoding (noise bandwidth ~34 dB
  above 1 Hz). Below that, frames start failing the UW tolerance.
- Expect ~100+ EGC messages/day on a good installation; a marginal antenna shows as intermittent UW sync and
  rising BER.

---

## 7. Hardware note

- **Antenna:** L-band (~1.5 GHz) **patch or helix** aimed at the geostationary satellite (fixed elevation for
  the user's latitude/longitude; the carrier is continuous so peaking is easy).
- **LNA + bias tee:** the signal is weak; an inline L-band **LNA** powered through a **bias tee** is effectively
  required. ~~A dedicated `bias_tee` device setting is being added separately~~ (the `bias_tee`
  device setting now exists for RTL-SDR, rtl_tcp, HackRF and MSi2500) — this decoder depends on it to power
  the LNA for RTL-SDR / similar front ends.
- **Front end:** any SDR covering ~1537–1545 MHz. Capture a few hundred kHz (e.g. 250 kHz) and decimate to an
  integer multiple of 1200 sym/s (48 kHz works) for the demod chain.
- **C/N0 expectation:** see §6 — plan for a marginal link; soft-decision Viterbi with erasures is what makes
  weak frames decode.

---

## 8. Views the app shows

1. **EGC message list** (main tab): one row per decoded broadcast — time received, service/message type
   (SAR / nav warning / met warning / coastal / NAVAREA / FleetNET), priority (Routine/Safety/Urgency/
   **Distress** highlighted), area / NAVAREA, LES/NCS source (ocean region), and the IA5 text (expandable).
   Distress/Urgency pinned to the top.
2. **C/N0 + lock indicator:** searching / carrier-lock / frame-sync state, live C/N0 (dBHz) and BER, UW Hamming
   distance, frames/min.
3. **Map:** NAVAREA / area positions for SafetyNET area broadcasts (circular → centre+radius, rectangular →
   box, NAVAREA → region highlight). Done: circles and rectangles go on the map as one point (centre or SW
   corner) with the radius or the bare extent numbers in its label; the packing is still unverified on air
   (§5.2). No individual-vessel markers ever.

---

## 9. Test vectors

Capture into `testdata/` (black-box, no GPL output copied):
- A short IQ capture (cf32) of an NCS EGC carrier with the known tuning offset, plus the expected: UW lock
  frame number(s), the 640 descrambled bytes of one frame, the walked packet list, and the decoded EGC
  (service code, priority, message id, address hex, IA5 text).
- A hand-built frame to exercise: descriptor length rules (short/medium/end), B1→B2 double-header join, and
  `0xBD`/`0xBE` multiframe reassembly (use the derived bytes and negative cases of §4.1.5).
- A synthetic descrambler/UW self-check: known 640-byte input → known descrambled output (validates seed 0x80,
  the 4-byte-group recurrence, and the (i·23)%64 depermute as a pure unit test, no hardware).
  - Descrambling an all-zero 640-byte Viterbi output must give exactly the §3.5 flag table expanded to bytes:
    group g = four 0xFF bytes where f[g] = 1, four 0x00 bytes otherwise (first complemented group: bytes
    28–31).
  - Round trip: encode a random 5120-bit frame (last 8 bits zero) with the §3.4 code, interleave and permute
    by the §3.3/§3.2 formulas, insert the §3.1 UW pairs, then feed it (and its complement, and a copy rotated
    by 32 blocks) through the receiver. Expected: frame found at offset 0 with 0 mismatches; complement found
    as reversed polarity; the 32-block rotation scores 56 mismatches and is rejected.
- **No reference test vector exists.** scytale-c ships no IQ, audio, symbol or frame sample files and no unit
  tests; its `Tester` and `LiteralHexFeed` tools only accept hex lines of already-descrambled 640-byte frames
  typed in by the user. A real capture of our own is still needed for end-to-end validation.
- The hand-built and synthetic items above exist as unit tests (no files in `testdata/`):
  `walk_applies_length_rules`, `b1_b2_double_header_joins`, `multiframe_spec_vectors` and
  `multiframe_negative_cases` (the §4.1.5 bytes, which `synth::multiframe` reproduces exactly),
  `descramble_is_self_inverse_and_deterministic`, `frame_pipeline_round_trips`,
  `unique_word_is_doubled_bits_and_not_periodic`, and `end_to_end_iq_decodes_egc` (synthetic BPSK IQ). The
  real IQ capture is still missing.

---

## Open questions (flag uncertain / optional)

Resolved from scytale-c and moved into the body: generator polynomials and output order (§3.4), deinterleaver
orientation (§3.3), UW layout and search (§3.1), depermute direction (§3.2), descrambler details (§3.5),
differential vs absolute BPSK (§2), 16-symbol flush (§3), lat/lon packing (§5.2).

1. **LES identity for EGC** — B1/B2 carry no explicit LES id; confirm whether any EGC subtype embeds an LES id
   in its address, else show the NCS/ocean-region source from channel context (`0x7D`/`0xAB`). The reference
   does not interpret address byte A[0] (§5.2); what it holds is unknown.
2. **RRC rolloff / timing-loop gains** — demod loop constants in §2 are reference starting points, not
   normative; tune against a capture.
3. **Rectangle extent unit** — the reference reads the rectangle extents (and circle radius) as nautical
   miles; public SafetyNET descriptions give rectangle extents in degrees. Check against a broadcast whose text
   states its area before plotting rectangles. Coastal-warning (0x13) bytes after the NAVAREA number are not
   decoded by the reference.
4. **UW acquisition rule** — the reference takes the first offset within tolerance 30; the "lowest count
   near the first hit" refinement in §3.1 is ours and untested on air.
   Still open: implemented as "slide 4 more symbols after the first hit, keep the closest"
   (`UW_SEARCH` in `lib.rs`); `decodes_from_any_start_in_the_frame` passes on synthetic IQ, not yet on air.
5. **Multiframe inner check value** (§4.1.4) — the inner packet's 2 check bytes are not sent and the
   reference accepts the resulting 0x0000 with a "workaround, to fix" note. Whether a real check over the
   reassembled bytes exists somewhere (e.g. hidden in the last piece) is unknown; check on a capture that
   both wrapper checks pass and the inner bytes add up to exactly M − 2.
   Still open: the code completes at M − 2 and accepts the zero inner value
   (`multiframe_spec_vectors`); no capture yet.
6. **More than one BE per BD** (§4.1.3) — scytale-c joins BD + exactly one BE and discards otherwise;
   `cropinghigh/inmarsatc` keeps appending. Our spec keeps appending. Whether a broadcaster ever splits one
   inner packet over two or more BEs is not known.
   **Resolved:** for our decoder, it keeps appending; case (b) of `multiframe_spec_vectors` joins
   BD + two BEs across two frames. Whether broadcasters do this is still unknown.
7. **Where the BE arrives, and the frame-gap rule** — neither reference checks frame numbers or times out a
   pending BD. Our "BE must arrive in the BD's frame or the next one" rule (§4.1.3) is an assumption; relax it
   if a capture shows a BE two or more frames after its BD.
   Still open: the rule is implemented (`Assembler::frame`, `check_gap`) and tested by
   `multiframe_times_out`; it has not been checked against a capture.
8. **Multiframe for other inner packets** — the reference sample shows BD wrapping both `0xB2` (EGC) and
   `0xAA` (addressed). Only EGC is reassembled here (Scope); nothing else about non-EGC inner packets matters.
   **Resolved:** a BD whose inner descriptor is not 0xB1/0xB2 stores nothing, so its BEs are
   orphans (`multiframe_negative_cases`).
