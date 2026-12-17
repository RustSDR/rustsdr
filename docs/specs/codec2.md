# Spec: Codec 2 speech decoder, 3200 and 1600 bit/s (as carried by M17)

- **Spec author:** a spec author (clean room). Read the reference listed below. **Must not implement this spec.**
- **Implementer:** implement from this document and `codec2-tables.md` only; never open the Codec 2 sources.
- **Sources:** (all in `KNOWLEDGE.md` § Provenance)
  - codec2 by David Rowe, https://github.com/drowe67/codec2, commit `78bad41`, LGPL-2.1. Read for facts only: `src/codec2.c` (create, 3200 and 1600 decoders, one-frame synthesis, output limiter), `src/quantise.c` / `quantise.h` (Wo, energy and LSP dequantisers, LSP ordering and separation, LPC → amplitudes, LPC post filter, low-pitch correction), `src/interp.c` (Wo, energy, LSP interpolation), `src/lsp.c` (LSP → LPC), `src/phase.c` (phase0 model), `src/postfilter.c` (background-noise phase randomiser), `src/sine.c` (constants, synthesis window, overlap-add synthesis, random number generator), `src/pack.c` (bit unpacking, Gray code), `src/defines.h`, `src/codec2_fft.h`, `src/kiss_fftr.c` (FFT scaling only), `src/generate_codebook.c` and `src/CMakeLists.txt` (how the tables are built), `src/codebook/dlsp1.txt`–`dlsp10.txt`, `lsp1.txt`–`lsp10.txt` (tables), and Rowe's algorithm description `doc/codec2.tex` (sections "Sinusoidal Synthesis", "Phase Synthesis", "LPC/LSP based modes", appendix "Quantisation and Bit Packing").
  - M17 Protocol Specification Part I – Air Interface, version 2.2.0, https://spec.m17project.org/ (`files/M17_spec.pdf`), §2.8 Stream Mode, §3.1–3.2 TYPE field and voice application.
  - This repository: `plugins/channels/dmr/src/m17.rs`.
  - The worked examples (§13) come from a scratch script the spec author wrote from this spec (not committed). They were **not** compared with output of the reference program (building it was not possible in the spec session).
- **Companion file:** `docs/specs/codec2-tables.md` (LSP tables and quantiser constants).

## Implementation status

- **Implemented in:** `crates/sdr-vocoder/src/codec2.rs` (`Codec2`, both modes, §1–§11 and §14). M17 side: `plugins/channels/dmr/src/m17.rs` (`stream` decodes the payload, §12) and `plugins/channels/dmr/src/speech.rs` (`Mbe`: 16 octets → two 3200 frames, 8 octets → one 1600 frame).
- **Done:** §1–§12. Encrypted M17 streams are flagged and never decoded.
- **Not implemented:** frame-loss concealment (open question 2).
- **Tests:** `codec2.rs`: `constants` (§14 values, L = 79 at index 0), `example_3200` and `example_1600` (§13, including the a_k and A_m sanity values to 1e-3), `steady_vowel_has_its_pitch`, `sequences_stay_in_range`. `plugins/channels/dmr/src/tests.rs`: `m17_codec2_voice_plays` (synthetic M17 RF back to the sent frames, in order, and audible audio), `m17_stream_text_late_entry_and_encryption`.
- **Deviations from this spec:**
  - An all-zero frame plays as 160 or 320 zero samples, state kept (see §12).
  - §1 "reset at each new stream": `speech.rs` makes a fresh decoder when the stream has been idle for more than the hang time (1 s) or the mode changes, not on each new LSF.
- **`shortcut:` limits in the code:**
  - `crates/sdr-vocoder/src/codec2.rs`: the all-zero frame rule above.
  - `plugins/channels/dmr/src/m17.rs`: lost frames (FN gaps) are not filled with silence; the audio just runs short.

## Conventions

- Fs = 8000 Hz. A **sub-frame** is N = 80 samples (10 ms). All synthesis runs per sub-frame.
- A **3200 frame** is 64 bits = 8 bytes = 2 sub-frames (20 ms, 160 samples). A **1600 frame** is 64 bits = 8 bytes = 4 sub-frames (40 ms, 320 samples).
- π is written in the reference as 3.141592654 and 2π as 6.283185307; use these values where this spec says π or 2π inside a formula that yields an integer (see §14).
- `floor` is the usual real floor. "trunc" means truncate toward zero. `int(x + 0.5)` for x ≥ 0 is round-half-up.
- Indices of harmonics run m = 1..L. LSPs are indexed i = 1..10 in equations (index 0..9 in arrays).
- The reference uses 32-bit floats almost everywhere; §14 says where that matters.
- "(prev)" marks a value kept from the last sub-frame of the previous frame.

---

## Behaviour

### 1. Model and decoder state

Each sub-frame is described by:

- ω0, the fundamental (radians per sample), and L = floor(π / ω0) harmonics;
- a voicing flag v (1 = voiced);
- an LPC energy E (linear power);
- ten LSP frequencies ω1 < … < ω10 (radians), which define an all-pole spectral envelope.

The decoder turns each sub-frame into harmonic amplitudes A_m (from the LPC envelope), harmonic phases θ_m (synthesised, never transmitted) and then 80 output samples by inverse DFT and overlap-add.

**Decoder state** (persistent across frames), with initial values:

| State | Initial value |
|---|---|
| ω0(prev) | 2π/160 (the same f32 value as ω0,min) |
| v(prev) | 0 |
| E(prev) | 1.0 |
| LSP(prev), i = 1..10 | (i − 1) · π / 11, i.e. 0, 0.285599, 0.571199, 0.856798, 1.142397, 1.427997, 1.713596, 1.999195, 2.284795, 2.570394 rad |
| excitation phase φ_ex | 0.0 |
| background-noise estimate bg (dB) | 0.0 |
| overlap-add buffer y[0..159] | all 0 |
| random generator state `seed` | 1 (see §7.3) |

A 3200 decoder and a 1600 decoder never share state. One decoder instance per M17 stream; reset it at each new stream (new LSF).

### 2. Bit packing (both modes)

- The 64 bits are read from the 8 bytes **most significant bit first**: bit 0 of the frame is bit 7 of byte 0, bit 8 is bit 7 of byte 1, and so on. Fields are consecutive, with no gaps; a field may straddle a byte boundary.
- Within a field the first bit read is the field's MSB.
- **Every field is Gray coded** (including the LSP indexes; for 1-bit fields Gray coding changes nothing). After reading the raw field g, the index is the binary value b with b = g XOR (g >> 1) XOR (g >> 2) XOR … (prefix XOR from the MSB down). Equivalently bit k of b is the XOR of bits k and above of g.
- No CRC, no spare bits, no delta coding of Wo or energy in these two modes.

#### 2.1 Codec 2 3200: field order (64 bits)

| # | Field | Bits | Applies to |
|---|---|---|---|
| 1 | v_a, voicing | 1 | sub-frame 0 |
| 2 | v_b, voicing | 1 | sub-frame 1 |
| 3 | Wo index | 7 | sub-frame 1 |
| 4 | Energy index | 5 | sub-frame 1 |
| 5–14 | LSP difference indexes d1 … d10 | 10 × 5 | sub-frame 1 |

Total 1 + 1 + 7 + 5 + 50 = 64. Sub-frame 0 carries only its voicing bit; everything else for sub-frame 0 is interpolated (§4).

#### 2.2 Codec 2 1600: field order (64 bits)

| # | Field | Bits | Applies to |
|---|---|---|---|
| 1 | voicing | 1 | sub-frame 0 |
| 2 | voicing | 1 | sub-frame 1 |
| 3 | Wo index | 7 | sub-frame 1 |
| 4 | Energy index | 5 | sub-frame 1 |
| 5 | voicing | 1 | sub-frame 2 |
| 6 | voicing | 1 | sub-frame 3 |
| 7 | Wo index | 7 | sub-frame 3 |
| 8 | Energy index | 5 | sub-frame 3 |
| 9–18 | absolute LSP indexes, widths 4,4,4,4,4,4,4,3,3,2 | 36 | sub-frame 3 |

Total 2 + 12 + 2 + 12 + 36 = 64.

### 3. Dequantisation

#### 3.1 Fundamental ω0 (7 bits, linear)

ω0,min = 2π/160, ω0,max = 2π/20 (pitch period 160 … 20 samples, F0 50 … 400 Hz).

  ω0 = ω0,min + idx · (ω0,max − ω0,min) / 128, idx = 0..127

So the top level (ω0,max) is never produced; idx 127 gives 0.3120117 rad (397.3 Hz). F0 in Hz = ω0 · 8000 / (2π). Then L = floor(π / ω0). L ranges from 79 (idx 0, see §14) down to 10 (idx 127).

The decoded ω0 is used for its sub-frame **whatever that sub-frame's voicing bit says** (an unvoiced sub-frame 1 or 3 keeps its transmitted ω0; only interpolated sub-frames are forced to ω0,min, §4.1).

#### 3.2 Energy E (5 bits, linear in dB)

  E_dB = −10 + idx · 50/32, E = 10^(E_dB / 10), idx = 0..31

Range −10 dB (E = 0.1) to +38.4375 dB (E = 6978.31). Step 1.5625 dB. E is the LPC prediction-error power on the scale of 16-bit PCM input (the encoder computes it as Σ a_k R(k) from the autocorrelation R of a 320-sample windowed buffer).

#### 3.3 LSPs, 3200 mode (differences, 50 bits)

Look up each of the ten indexes in its difference table (`codec2-tables.md` §1) to get d̂_i in Hz. Then

  f_1 = d̂_1, f_i = f_(i−1) + d̂_i (i = 2..10), ω_i = f_i · π / 4000

No reordering or separation step is applied in 3200 mode: every d̂_i ≥ 25 Hz so the LSPs are always increasing. Note the sum can exceed 4000 Hz (up to 9800 Hz with all-maximum indexes); the reference does not limit it and neither should the decoder (cos() of the value is all that is used later).

#### 3.4 LSPs, 1600 mode (absolute, 36 bits)

1. Look up each index in its absolute table (`codec2-tables.md` §2): f_i in Hz, ω_i = f_i · π / 4000. Adjacent tables overlap, so the result may be out of order.
2. **Ordering fix.** Scan i = 2..10 (1-based). When ω_i < ω_(i−1): let t = ω_(i−1); set ω_(i−1) = ω_i − 0.1 and ω_i = t + 0.1 (radians), then continue the scan from **i = 3** (the reference restarts its loop with a counter that is incremented before the next test, so the pair (ω1, ω2) is not re-tested after a swap). Stop when i passes 10. Equality is not a swap.
3. **Minimum separation.** For i = 2, 3, 4: if ω_i − ω_(i−1) < 50 · π/4000, set ω_i = ω_(i−1) + 50 · π/4000. Then for i = 5..10: if ω_i − ω_(i−1) < 100 · π/4000, set ω_i = ω_(i−1) + 100 · π/4000. One pass, in increasing i, each test using the already updated ω_(i−1).

### 4. Rebuilding the sub-frames (interpolation)

#### 4.1 Wo of an interpolated sub-frame

Given an interpolated sub-frame with its own received voicing bit v, and its neighbours "before" (b) and "after" (a), each with (ω0, v):

1. If v = 1 and v_b = 0 and v_a = 0: set v = 0 (this changed v is what the rest of the sub-frame's decoding uses: phase synthesis, post filter).
2. If v = 1:
   - v_b = 1 and v_a = 1: ω0 = 0.5 · ω0_b + 0.5 · ω0_a;
   - v_b = 0, v_a = 1: ω0 = ω0_a;
   - v_b = 1, v_a = 0: ω0 = ω0_b.
3. If v = 0: ω0 = ω0,min.
4. L = floor(π / ω0).

The weight is always 0.5 for Wo (also in 1600 mode).

#### 4.2 Energy of an interpolated sub-frame

  E = sqrt(E_b · E_a)  (the geometric mean; mid-point in dB)

#### 4.3 LSPs of an interpolated sub-frame

  ω_i = (1 − w) · ω_i(prev) + w · ω_i(new), per i, with weight w given below.

#### 4.4 Which sub-frame gets what

**3200** (frame = sub-frames 0, 1):

| Sub-frame | v | ω0, L | E | LSPs |
|---|---|---|---|---|
| 0 | received v_a, then §4.1 with b = (prev), a = sub-frame 1 | §4.1 | sqrt(E(prev) · E1) | w = 0.5 between LSP(prev) and LSP1 |
| 1 | received v_b | decoded (§3.1) | decoded E1 | decoded LSP1 (§3.3) |

**1600** (frame = sub-frames 0..3):

| Sub-frame | v | ω0, L | E | LSPs |
|---|---|---|---|---|
| 0 | received, §4.1 with b = (prev), a = sub-frame 1 | §4.1 | sqrt(E(prev) · E1) | w = 0.25, LSP(prev) → LSP3 |
| 1 | received | decoded | decoded E1 | w = 0.50, LSP(prev) → LSP3 |
| 2 | received, §4.1 with b = sub-frame 1, a = sub-frame 3 | §4.1 | sqrt(E1 · E3) | w = 0.75, LSP(prev) → LSP3 |
| 3 | received | decoded | decoded E3 | decoded LSP3 (§3.4) |

Notes: in 1600 mode the LSPs are interpolated over 40 ms (only sub-frame 3 has LSPs), while Wo and E are interpolated over 20 ms. Sub-frame 1's ω0 and v enter §4.1 for sub-frame 2 as received (they are never modified).

**State update** at the end of each frame: ω0(prev), v(prev), E(prev), LSP(prev) ← those of the last sub-frame (1 for 3200, 3 for 1600), as decoded (not as interpolated, and v as received).

### 5. LSP → LPC

Given ω_1..ω_10, form

  P(z) = (1 + z⁻¹) · Π_{k=1..5} (1 − 2 cos(ω_(2k−1)) z⁻¹ + z⁻²)
  Q(z) = (1 − z⁻¹) · Π_{k=1..5} (1 − 2 cos(ω_(2k)) z⁻¹ + z⁻²)

(odd-numbered LSPs ω1, ω3, …, ω9 go with P, even-numbered ω2, …, ω10 with Q.)

  A(z) = (P(z) + Q(z)) / 2 = Σ_{k=0}^{10} a_k z⁻ᵏ, a_0 = 1

(The z⁻¹¹ terms cancel.) The synthesis envelope is E / |A(e^{jω})|². Sign convention: a_k are the coefficients of A(z) as written (A(z) = 1 + a_1 z⁻¹ + …), not prediction coefficients.

### 6. LPC → harmonic amplitudes {A_m}

Done per sub-frame, with that sub-frame's a_k, E, ω0, L.

#### 6.1 Envelope

Let the 512-point DFT of the zero-padded sequence a_0..a_10 be

  Â(k) = Σ_{n=0}^{10} a_n e^{−j2πkn/512}, k = 0..256

Keep Â(k): its phase is reused in §7. The (unscaled) power envelope is

  P(k) = 1 / (|Â(k)|² + 10⁻⁶), k = 0..255

#### 6.2 LPC post filter (always on in the reference decoder: β = 0.2, γ = 0.5, bass boost on)

1. Weighting filter: W(k) = Σ_{n=0}^{10} a_n γⁿ e^{−j2πkn/512}, k = 0..255.
2. R(k) = sqrt(|W(k)|² · P(k)) (= |A(e^{jω}/γ)| / |A(e^{jω})|).
3. e_before = 10⁻⁴ + Σ_{k=0}^{255} P(k).
4. P(k) ← P(k) · R(k)^(2β) for k = 0..255 (i.e. multiply by (R^β)²).
5. e_after = 10⁻⁴ + Σ_{k=0}^{255} P(k) (after step 4).
6. P(k) ← P(k) · (e_before / e_after) · E for k = 0..255.
7. Bass boost: P(k) ← P(k) · 1.96 (= 1.4²) for k = 0..63 (below 1000 Hz).

#### 6.3 Band energies

With r = 2π/512:

  a_m = int((m − 0.5) · ω0 / r + 0.5), b_m = min(int((m + 0.5) · ω0 / r + 0.5), 256)

  A_m = sqrt( Σ_{k=a_m}^{b_m − 1} P(k) ), m = 1..L

(An empty band gives A_m = 0.)

#### 6.4 Low-pitch correction

If ω0 < π · 150 / 4000 (= 0.1178097 rad, F0 < 150 Hz): A_1 ← 0.032 · A_1.

### 7. Phase synthesis ("phase0")

#### 7.1 Excitation phase track (every sub-frame, voiced or not)

  φ_ex ← φ_ex + ω0 · 80
  φ_ex ← φ_ex − 2π · floor(φ_ex / (2π) + 0.5)   (wrap to about [−π, π))

The update uses this sub-frame's ω0 only.

#### 7.2 Harmonic phases

For m = 1..L:

- k_m = int(m · ω0 / r + 0.5) (r = 2π/512; k_m ≤ 256). H_m = conj(Â(k_m)) — the phase of the synthesis filter 1/A at the harmonic (magnitude is irrelevant).
- Excitation:
  - voiced (v = 1, after §4.1): X_m = e^{j m φ_ex};
  - unvoiced: X_m = e^{jψ}, ψ = 2π · rand() / 32767, a fresh random number per harmonic in order m = 1..L.
- θ_m = atan2(Im(H_m X_m), Re(H_m X_m) + 10⁻¹²).

#### 7.3 Random numbers

One generator, shared by §7.2 and §8, state `seed` (unsigned, keep modulo 2³²):

  seed ← seed · 1103515245 + 12345 (mod 2³²); rand() = (seed >> 16) & 0x7FFF  (0..32767)

The reference holds this state in a process-wide variable that starts at 1 and is never reset; a per-decoder state starting at 1 matches the reference for the first decoder in a process. Per sub-frame, random numbers are drawn either in §7.2 (unvoiced) or in §8 (voiced), never both.

### 8. Background-noise post filter (phase randomiser)

After §7, per sub-frame:

1. e = 10 · log10( (10⁻¹² + Σ_{m=1}^{L} A_m²) / L ) (dB).
2. If e < 40 and v = 0: bg ← 0.9 · bg + 0.1 · e.
3. If v = 1: threshold T = 10^((bg + 6) / 20). For m = 1..L in order, if A_m < T: θ_m ← 2π · rand() / 32767.

A_m is not changed here, only phases.

### 9. Sinusoidal synthesis (overlap-add)

Window, 160 points (triangular, 80-sample overlap, t(n) + t(n + 80) = 1):

  t(n) = n / 80 for n = 0..79; t(n) = 1 − (n − 80) / 80 for n = 80..159

Per sub-frame:

1. **Shift:** y[n] ← y[n + 80] for n = 0..78; y[79] ← 0. (y[159] of the previous sub-frame is discarded.)
2. **Spectrum:** S(k) = 0 for k = 0..256. For m = 1..L in order: k = min(int(m · ω0 · 512 / (2π) + 0.5), 255); S(k) ← A_m e^{jθ_m} (overwrite; if two harmonics land on one bin the higher m wins).
3. **Inverse DFT,** real, unnormalised, with Hermitian extension S(512 − k) = conj S(k):

   s(n) = Σ_{k=0}^{511} S(k) e^{+j2πkn/512} = 2 · Σ_{k=1}^{255} |S(k)| cos(2πkn/512 + arg S(k)), n = 0..511

   (S(0) and S(256) are always 0 here.) There is **no 1/512 factor**, and the factor 2 is real: a harmonic of amplitude A_m becomes a cosine of peak amplitude 2·A_m. Index n is time relative to the sub-frame's centre, modulo 512 (n = 433..511 are times −79..−1).
4. **Overlap-add:** y[n] ← y[n] + s(433 + n) · t(n) for n = 0..78; y[n] ← s(n − 79) · t(n) for n = 79..159 (assignment, not add).
5. **Output:** x[n] = y[n], n = 0..79 (copy; the limiter in §10 must not change y).

Closed form: output sample n (0..78) of sub-frame l is t(n) · s_l(n − 79 mod 512) + t(n + 80) · s_(l−1)(n + 1); sample 79 is t(79) · s_l(0) only.

### 10. Output scaling to 16-bit PCM

1. Gain 1.0 (no other scaling; the PCM level follows from E directly).
2. Limiter ("ear protection") on the 80 samples x[0..79]: M = max(0, max_n x[n]) (positive peak only). If M > 30000: x[n] ← x[n] · (30000 / M)² for all n (an excess of D dB is turned into a cut of 2D dB).
3. Clip and convert: x > 32767 → 32767; x < −32767 → −32767 (not −32768); otherwise trunc(x) toward zero.

### 11. Per-frame procedure

**3200** (input 8 bytes, output 160 samples):

1. Unpack (§2.1), dequantise ω0, L, E1, LSP1 (§3.1–3.3).
2. Build sub-frame 0 (§4.4).
3. For sub-frame 0 then 1: LSP → a_k (§5); A_m with post filter (§6.1–6.3); low-pitch correction (§6.4); phases (§7); randomiser (§8); synthesis (§9); output (§10).
4. Update state (§4.4).

**1600** (input 8 bytes, output 320 samples): the same with §2.2, §3.4 and four sub-frames 0..3.

### 12. M17 carriage

From M17 spec v2.2.0 §2.8.1, §3.1.2, §3.2.1, and `m17.rs`:

- The LSF TYPE field's Data Type (TYPE bits 2..1, `typ >> 1 & 3` in `m17.rs::kind_of`) selects the codec: **2 = voice, Codec 2 3200**; **3 = voice + data, Codec 2 1600**; 1 = data only (no voice). Play voice only when Encryption Type (`typ >> 3 & 3`) is 0 (none); the spec forbids playing a stream as voice when its encryption is not supported.
- Each stream frame (40 ms) carries, after depuncturing (P2) and Viterbi decoding of its 272 type-3 bits, 144 type-1 bits + 4 flush bits: bytes 0–1 = FN (16-bit frame number, big-endian; bit 15 set = last frame of the stream; bits 14..0 count 0..0x7FFF and wrap), bytes 2–17 = STREAM (128 bits). `m17.rs::stream_frame` builds exactly this (FN then 16 payload octets); ~~`Decoder::stream` currently decodes only the LICH and would need the matching de-puncture + Viterbi of `t3[96..]` to reach the payload.~~ `stream` now depunctures (P2) and Viterbi-decodes `t3[96..]` and passes the payload octets on as voice.
- **Voice (3200):** STREAM bytes 0–7 = the earlier 20 ms Codec 2 3200 frame, bytes 8–15 = the later one. Feed each 8-byte group unchanged (byte order and bit order as transmitted) to the decoder; 320 samples per stream frame. The time order follows from the spec's "128 bits extracted at a time from the continuous stream" (application data in order).
- **Voice + data (1600):** STREAM bytes 0–7 = one Codec 2 1600 frame (40 ms, 320 samples); bytes 8–15 are arbitrary data, not part of the codec.
- The last frame may be zero-padded; an all-zero 3200 frame decodes to two unvoiced sub-frames at E = 0.1 (near silence), so no special case is needed.
  - The implementation does special-case it: an all-zero frame outputs zeros and keeps the state. By §6 the frame's bunched 25…250 Hz LSPs give an audible low hum, not near silence (`Codec2::decode`; checked in `sequences_stay_in_range`).
- Missed frames: FN tells how many 40 ms frames were lost. The reference codec has no concealment (see Open questions).

### 13. Worked examples (unpacking and dequantisation)

These start from a freshly created decoder (state as in §1). Values are from the spec author's scratch script written from this spec (f32 for ω0 per §14, f64 elsewhere); allow ±1e-5 on radians and ±1e-4 relative on E.

#### 13.1 Codec 2 3200 frame `CB D5 CB 6A 54 F5 B5 8F`

| Field | Raw bits (Gray) | Raw value | Index (after Gray decode) | Decoded |
|---|---|---|---|---|
| v_a | 1 | 1 | 1 | voiced |
| v_b | 1 | 1 | 1 | voiced |
| Wo | 0010111 | 23 | 26 | ω0 = 0.0951068 rad (F0 = 121.094 Hz), L = 33 |
| Energy | 10101 | 21 | 25 | 29.0625 dB, E = 805.842 |
| d1 (D-A) | 01110 | 14 | 11 | 300 Hz |
| d2 (D-A) | 01011 | 11 | 13 | 350 Hz |
| d3 (D-A) | 01101 | 13 | 9 | 250 Hz |
| d4 (D-B) | 01001 | 9 | 14 | 550 Hz |
| d5 (D-B) | 01010 | 10 | 12 | 450 Hz |
| d6 (D-B) | 01111 | 15 | 10 | 350 Hz |
| d7 (D-A) | 01011 | 11 | 13 | 350 Hz |
| d8 (D-A) | 01101 | 13 | 9 | 250 Hz |
| d9 (D-A) | 01100 | 12 | 8 | 225 Hz |
| d10 (D-A) | 01111 | 15 | 10 | 275 Hz |

Sub-frame 1 LSPs:

| i | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 |
|---|---|---|---|---|---|---|---|---|---|---|
| Hz | 300 | 650 | 900 | 1450 | 1900 | 2250 | 2600 | 2850 | 3075 | 3350 |
| rad | 0.235619 | 0.510509 | 0.706858 | 1.138827 | 1.492257 | 1.767146 | 2.042035 | 2.238385 | 2.415099 | 2.631084 |

Sub-frame 0 (interpolated from the initial state): v = 1 (received 1; prev unvoiced, next voiced, so no trap) → ω0 = ω0 of sub-frame 1 = 0.0951068, L = 33; E = sqrt(1 · 805.842) = 28.3874; LSPs (rad) 0.117810, 0.398054, 0.639029, 0.997813, 1.317327, 1.597571, 1.877816, 2.118790, 2.349947, 2.600739.

Intermediate values for sub-frame 1 (from the scratch script, f64; not checked against the reference, use as a sanity check, tolerance 1e-3 relative):

- a_0..a_10 = 1.0, −0.214212, 0.109092, −0.707568, 0.404054, −0.167586, 0.385498, −0.149637, 0.016155, −0.174513, −0.005261.
- A_1..A_8 after §6.2–6.4 = 6.522 (after the ×0.032 low-pitch correction, ω0 < 0.11781), 154.332, 147.255, 153.018, 179.752, 176.361, 144.528, 90.869; A_33 = 13.031.

#### 13.2 Codec 2 1600 frame `48 F6 63 4E 70 4C 60 DF`

| Field | Raw | Index | Decoded |
|---|---|---|---|
| v sub-frame 0 | 0 | 0 | unvoiced |
| v sub-frame 1 | 1 | 1 | voiced |
| Wo1 | 17 | 30 | ω0 = 0.1036971, L = 30 |
| E1 | 29 | 22 | 24.375 dB, E = 273.842 |
| v sub-frame 2 | 1 | 1 | voiced |
| v sub-frame 3 | 0 | 0 | unvoiced |
| Wo3 | 49 | 33 | ω0 = 0.1101398, L = 28 |
| E3 | 20 | 24 | 27.5 dB, E = 562.341 |
| LSP1..10 indexes | 14, 7, 0, 4, 12, 6, 0, 6, 7, 3 | 11, 5, 0, 7, 8, 4, 0, 4, 5, 2 | 500, 450, 500, 1400, 1750, 1500, 1500, 2700, 3000, 3300 Hz |

LSP ordering fix (§3.4 step 2), radians, each line the vector after one swap:

1. swap at i = 2: 0.253429, 0.492699, 0.392699, 1.099557, 1.374447, 1.178097, 1.178097, 2.120575, 2.356194, 2.591814
2. swap at i = 3: 0.253429, 0.292699, 0.592699, …(unchanged)
3. swap at i = 6: …, 1.099557, 1.078097, 1.474447, 1.178097, …
4. swap at i = 5: …, 0.978097, 1.199557, 1.474447, 1.178097, …
5. swap at i = 7: …, 0.978097, 1.199557, 1.078097, 1.574447, …
6. swap at i = 6: …, 0.978097, 0.978097, 1.299557, 1.574447, …

After ordering: 0.253429, 0.292699, 0.592699, 0.978097, 0.978097, 1.299557, 1.574447, 2.120575, 2.356194, 2.591814 (ω4 = ω5 is not a swap).
After separation (only i = 5 moves, to ω4 + 100 Hz): **LSP3 = 0.253429, 0.292699, 0.592699, 0.978097, 1.056637, 1.299557, 1.574447, 2.120575, 2.356194, 2.591814**.

Sub-frames:

| Sub-frame | v used | ω0 | L | E | LSPs (rad) |
|---|---|---|---|---|---|
| 0 | 0 | ω0,min = 0.0392699 | 79 | 16.5482 | 0.063357, 0.287374, 0.576574, 0.887123, 1.120957, 1.395887, 1.678809, 2.029540, 2.302645, 2.575749 |
| 1 | 1 | 0.1036971 | 30 | 273.842 | 0.126715, 0.289149, 0.581949, 0.917448, 1.099517, 1.363777, 1.644021, 2.059885, 2.320495, 2.581104 |
| 2 | 1 (prev voiced, next unvoiced → ω0 of sub-frame 1) | 0.1036971 | 30 | 392.419 | 0.190072, 0.290924, 0.587324, 0.947772, 1.078077, 1.331667, 1.609234, 2.090230, 2.338345, 2.586459 |
| 3 | 0 (keeps its own ω0) | 0.1101398 | 28 | 562.341 | LSP3 above |

### 14. Implementation notes (precision)

- **ω0 and L.** Compute ω0,min = f32(6.283185307 / 160), ω0,max = f32(6.283185307 / 20), step = f32((ω0,max − ω0,min) / 128), ω0 = f32(ω0,min + step · idx), then L = floor(3.141592654 / ω0) in f64. With these values π/ω0,min = 79.9999978, so **unvoiced interpolated sub-frames use L = 79**, not 80 (Rowe's description says 80; the reference computes 79). Index 0 is the only Wo index whose π/ω0 lies within 1e-4 of an integer. Interpolated ω0 = f32(0.5 · ω0_b + 0.5 · ω0_a).
- Bin indices a_m, b_m, k_m: compute in f64 from the f32 ω0 and r = f32(6.283185307 / 512). Rounding-edge disagreements with the reference are possible but rare and inaudible.
- Everything else can be f32 or f64; the output will not be bit-exact with the reference either way (it uses f32 sin/cos and its own FFT), so tests on PCM should use a tolerance or a level/spectrum comparison.
- The two 512-point DFTs in §6 can be done with any FFT or by direct evaluation (11 taps); the inverse in §9 needs a 512-point real inverse FFT or a sum over at most L ≤ 79 non-zero bins.

## Test vectors

§13 gives unpacking and dequantisation vectors derived from this spec. No reference PCM output was captured (see Open questions).

## Open questions

1. **No reference PCM.** The spec author could not build or run the reference decoder in the spec session, so the A_m values in §13.1 and all PCM behaviour are checked only for self-consistency (a scratch synthesis of §13.1 sub-frame 1 gave about 880 RMS / 4900 peak, a plausible speech level). Before calling the decoder conformant, decode a real M17 recording (or c2enc output) with the reference `c2dec` and compare levels and spectra black-box, and add the files to `testdata/`. Still open: the implementation matches §13 (including the a_k and A_m sanity values) and plays a pitched vowel (`steady_vowel_has_its_pitch`), but there is still no reference PCM.
2. **Frame loss.** Codec 2 has no concealment. Proposal: for each missed M17 frame (FN gap or failed Viterbi/CRC-free decode), output 320 zero samples and leave the decoder state as is; alternatively repeat the last frame's parameters with E reduced. Behaviour of M17 reference receivers (m17-tools, OpenRTX) not checked. Still open: missed frames are skipped; nothing is output for them (`shortcut:` in `m17.rs`).
3. **Order of the two 3200 frames within STREAM.** The M17 spec says only "128 bits encoded speech"; earlier-first follows from its "continuous stream" wording, not from an explicit table. Confirm with a real capture (wrong order sounds clearly choppy). Still open: earlier-first is implemented; `m17_codec2_voice_plays` checks the order only against the repo's own transmitter.
4. **Shared random generator.** The reference's generator is process-wide and never reset, so a second decoder in the same process (or a decoder after earlier use) will draw different unvoiced phases from ours. Inaudible, but it matters if anyone tries bit-exact comparison. **Resolved:** each `Codec2` has its own generator starting at 1 (`Codec2::new`), as §7.3 says.
5. **LSPs above 4000 Hz in 3200 mode** (possible only with odd or corrupted frames): the reference passes them through unchanged; this spec does the same. Whether to clamp is a design choice, not a compatibility one. **Resolved:** passed through unchanged; `unpack` does not clamp.
6. The M17 spec's text that a Voice+Data receiver uses "the first 64 bits" for voice is clear; the meaning of the other 64 bits (data type, framing) is application-defined and out of scope here. **Resolved:** only bytes 0–7 reach the decoder (`m17.rs` passes 8 octets for Data Type 3).
