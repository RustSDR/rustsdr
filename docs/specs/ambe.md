# Spec: MBE-family vocoder decoding (AMBE+2 3600x2450, AMBE 3600x2400, IMBE 7200x4400)

- **Spec author:** a spec author (read the reference sources listed below). **Must not implement this spec.**
- **Implementer:** the implementer. Implement from this document, `ambe-tables.md` and `ambe-vectors/` only; never open the reference sources.
- **Sources:** (all rows also in `KNOWLEDGE.md` § Provenance)
  - mbelib, https://github.com/szechyjs/mbelib, commit `9a04ed5`, ISC. Read: the three codec decoders, the error-correction file, the synthesis file and the constant headers (tables). Its tables were the starting point for `ambe-tables.md`.
  - mbelib-neo, https://github.com/arancormonk/mbelib-neo, commit `2c67e24`, GPL-2.0-or-later (with ISC upstream parts). Read: the decoder sources, the tone header, `docs/dvsi-parity.md` (measurements against a DVSI AMBE-3000 chip) and `legal/patents.md`. Its encoders were **compiled outside the repo** to produce the test frames (section 15).
  - JMBE, https://github.com/DSheirer/jmbe, commit `4a4ec40`, GPL-3.0. Read: the AMBE and IMBE frame and parameter classes, the tone enumeration, the legacy synthesizer (it follows TIA-102.BABA equations 105 to 142 closely). Used to cross-check tables and the synthesis.
  - greyfoxsolid/vocoder, https://github.com/greyfoxsolid/vocoder, commit `d519d0c`, GPL-3.0 as a whole (it bundles mbelib from DroidStar under ISC, Pavel Yazev's IMBE vocoder under GPL-3.0-or-later and MMDVMHost tables under GPL-2.0-or-later). Read: `NOTICE.md` (D-STAR constants measured on a DVSI chip), the test program and the Yazev unvoiced synthesis. Its two real-radio prompt files `test/refframes/*.ambe` (G4KLX gateway prompts, GPL-2.0-or-later) were decoded **outside the repo** to validate the deinterleaving, FEC and the D-STAR pitch law; they are not committed.
  - dmrgo, https://github.com/USA-RedDragon/dmrgo (package `v2/vocoder`, https://pkg.go.dev/github.com/USA-RedDragon/dmrgo/v2/vocoder), commit `3f03e03`, MIT. The package holds only the 72-bit AMBE+2 channel coding (interleave rule, Golay, PR mask) and one silence frame; no speech codec. Used to cross-check section 3.
  - dsd, https://github.com/szechyjs/dsd, commit `59423fa`, ISC, and dsd-fme, https://github.com/lwvmobile/dsd-fme, commit `8c21246`, ISC (some D-STAR header files GPL-2.0). Read: the per-protocol voice extraction and the interleave tables (DMR, dPMR, NXDN, YSF, D-STAR, P25 Phase 1).
  - OP25, https://github.com/boatbod/op25, commit `5d343be`, GPL-3.0. Consulted for cross-checks only.
  - TIA-102.BABA (IMBE) and TIA-102.BABA-1 (half-rate AMBE+2) were **not** read directly. Equation numbers quoted here are as cited by JMBE and mbelib-neo.
  - This repository's protocol decoders, `plugins/channels/dmr/src/{dmr,dpmr,nxdn,ysf,dstar,p25}.rs` (section 11).
  - Test vectors were produced by the spec author's own reference decoder, written from this spec in a scratch directory outside the repo. Its parameter decoding was checked against a scratch build of mbelib (to 3e-6 in log2 magnitude for all three codecs, with mbelib switched to this spec's table corrections). Its output was checked against mbelib-neo's decoder and against the encoder's input (section 15).
- **Companion files:** `docs/specs/ambe-tables.md` (all quantiser tables, per-L allocations, interleave permutations, tone table); `docs/specs/ambe-vectors/` (frames, expected intermediate values and PCM).

## Implementation status

- **Implemented in:** `crates/sdr-vocoder/src/fec.rs` (sections 2, 3, 6.1, 7.1, 11.5, plus the matching encoders the synthetic transmitters use), `lib.rs` (`Decoder`: sections 4 to 10 and 12), `tables.rs` (generated from `ambe-tables.md`). Protocol side: `plugins/channels/dmr/src/speech.rs` (`Mbe` picks the codec: D-Star → AMBE 3600x2400, 144 bits → IMBE, 104 bits → YSF VD2, 72 bits → AMBE+2) and the voice extraction in `dmr.rs`, `dpmr.rs`, `nxdn.rs`, `ysf.rs`, `dstar.rs`, `p25.rs`, `p25p2.rs`.
- **Done:** sections 1 to 12 for all three codecs: FEC, frame classes, tones (5, 6.5), repeat and mute (8), enhancement and smoothing (9), synthesis (10). Every protocol in section 11 delivers frames, including YSF Voice FR (11.6) and P25 Phase 2 (11.9, see `p25p2.md`). Encrypted voice is never decoded (`speech.rs`); dPMR version 3 calls are muted.
- **Not implemented:** every Optional DVSI behaviour in section 13 (the implementation follows the normative column); NXDN EFR.
- **Shared FEC:** the Golay(23,12)/(24,12) decoder in `fec.rs` is a syndrome table of the 2048 weight 0..3 patterns (2.1). The DMR, P25, M17 and YSF decoders use it for their own Golay words through `Code::golay` in `plugins/channels/dmr/src/fec.rs`, not a 4096-word search (commit d7905fb). CRC-16, Reed-Solomon and Viterbi are shared in `crates/sdr-dsp` (`crc.rs`, `rs.rs`, `viterbi.rs`); the vocoder itself needs none of them.
- **Tests:** `crates/sdr-vocoder/src/tests.rs`: `building_blocks` (Golay, Hamming at all 15 positions, PR mask, IMBE per-L allocation), `channel_vectors` (all of `channel.txt`, exact), `parameter_vectors` (`params.txt`), `pcm_vectors` (all 14560 samples of each `.s16` file are reproduced exactly), `tone_frames`. `plugins/channels/dmr/src/tests.rs`: `speech_frames_per_protocol` (synthetic RF for DMR, dPMR, NXDN48/96, P25, YSF VD1/VD2/FR and D-STAR back to the test signal's info bits; encrypted calls flagged), `speech_audio_and_slot_choice`, `speech_runs_in_real_time`, `p25_phase2_encrypted_slot_stays_muted`; `p25p2.rs` `t6_silence_4v`.
- **Deviations from this spec:**
  - A mute (8.3) also restarts S_E, τ_M, the repeat counter and any tone phase. Section 8.3 lists only what is kept, so this is a reading, not a contradiction.
  - Section 12 "start every call from this state": `speech.rs` makes a fresh decoder when a stream has been idle for more than the hang time (1 s) or the codec changes.
- **`shortcut:` limits in the code:**
  - `crates/sdr-vocoder/src/lib.rs`: the mute reset above; check it against off-air error bursts.
  - `plugins/channels/dmr/src/dstar.rs`: voice is taken a superframe at a time, so the last partial superframe (up to 420 ms) is not played.
  - `plugins/channels/dmr/src/dpmr.rs`: the version field (scrambling) is read where the repo's own synth puts it; not checked on air.

Conventions:

- A **frame** is 20 ms. It decodes to N = 160 samples at 8000 Hz, signed 16-bit.
- Bit strings are written MSB first. `d0` is the first info bit. "Bit k of an n-bit field" counts from the LSB (bit 0). Where a field is built from listed bits, the first listed bit is its MSB.
- Hex vectors are left-aligned: the first bit is the MSB of the first hex digit, and the string is padded with zero bits to whole digits.
- `floor`, `ceil` and `round` are the usual real functions. `x mod m` is non-negative. Log base 2 is written `log2`. Indices of harmonics run l = 1..L.
- Do the parameter maths in `f64` where an integer is taken from a real (L, band index). Section 15 shows `f32` is enough elsewhere.
- "(−1)" marks the value from the previous frame. "(0)" or no mark is the current frame.
- **Recommended** marks a deviation from the reference behaviour that this project should adopt. **Optional** marks DVSI-chip behaviour an implementation may adopt; the vectors do not use it.

---

## Behaviour

### 1. Overview

All three codecs share one speech model. Each frame carries:

- a fundamental frequency w0 (radians per sample), giving L harmonics (9 ≤ L ≤ 56);
- a voiced/unvoiced flag per harmonic;
- a log2 magnitude per harmonic, coded as a residual against a prediction from the previous frame.

Decoding a frame takes these steps:

1. Collect the frame's air bits from the radio protocol (section 11).
2. Deinterleave the air bits into codewords (`ambe-tables.md` section 5).
3. Run the FEC (section 2) to get the info bits and per-codeword error counts.
4. Classify the frame: voice, silence, tone, erasure or repeat (sections 4.2, 6.2, 8).
5. Reconstruct the model parameters (sections 4, 6, 7).
6. Apply spectral enhancement and adaptive smoothing (section 9).
7. Synthesise 160 samples: voiced harmonics plus unvoiced noise (section 10).

| Codec | Name used here | Air bits | Info bits | Codewords | Used by |
|---|---|---|---|---|---|
| AMBE+2 3600x2450 | "half rate", A2 | 72 | 49 | Golay(24,12), Golay(23,12) with PR, 25 uncoded | DMR, dPMR, NXDN, YSF V/D mode 1 and 2, P25 Phase 2 |
| AMBE 3600x2400 | D-STAR, DS | 72 | 48 | Golay(24,12), Golay(24,12) with PR, 24 uncoded | D-STAR |
| IMBE 7200x4400 | IMBE | 144 | 88 | 4 x Golay(23,12), 3 x Hamming(15,11), 7 uncoded; PR over words 1..6 | P25 Phase 1, YSF Voice FR |

YSF "Voice FR" is IMBE: frames deinterleaved by the YSF FR table decode with the P25 IMBE decoder unchanged (section 11.6).

### 2. Error-correction building blocks

#### 2.1 Golay(23,12)

- **Generator:** g(x) = x^11 + x^10 + x^6 + x^5 + x^4 + x^2 + 1 (0xC75).
- **Codeword:** 12 data bits (MSB first), then 11 parity bits. The parity is the remainder of data(x)·x^11 divided by g(x).
- **Encoding check:** data 0x001 encodes to 0x000C75.
- **Decoding:**
  1. Compute the syndrome: the parity recomputed from the received data bits, XOR the received parity.
  2. Look up the unique error pattern of weight 0 to 3 that has this syndrome (the code is perfect, so all 2048 syndromes have one).
  3. XOR the pattern into the word.
- **Error count:** the weight of that pattern, 0..3, over all 23 bits. Count parity-bit errors too.

#### 2.2 Golay(24,12)

- **Codeword:** the 23-bit Golay codeword, then one overall even-parity bit (24 bits, parity bit last).
- **Decoding:**
  1. Decode the first 23 bits as in 2.1.
  2. Recompute the overall parity of the corrected 23-bit word and compare it with the received 24th bit.
- **Error count ε:** the 23-bit count, plus 1 if the parity bit disagrees. ε = 4 means 4 errors were detected and could not be corrected. The data from step 1 is still used.

#### 2.3 Hamming(15,11) (IMBE words c4..c6)

- **Word layout:** a 15-bit word, bit 14 sent first. Data is in bits 14..4 (data MSB = bit 14). Parity is in bits 3..0.
- **Parity bits:** parity bit 3−i is the XOR of the data bits selected by mask i:

| i | mask (over the 15-bit word) | parity bit |
|---|---|---|
| 0 | 0x7F08 | 3 |
| 1 | 0x78E4 | 2 |
| 2 | 0x66D2 | 1 |
| 3 | 0x55B1 | 0 |

- **Syndrome:** 4 bits. Bit 3−i is the parity of (received word AND mask i).
- **Correction:** if the syndrome is nonzero, flip the single bit whose position is given below and count 1 error.

| bit position | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| syndrome | 1 | 2 | 4 | 8 | 3 | 5 | 6 | 7 | 9 | 10 | 11 | 12 | 13 | 14 | 15 |

> Note: mbelib's correction table is wrong for single errors at positions 2..7. It flips the wrong bit there. The table above is verified exhaustively. Vector `channel.txt [imbe-p25]` covers positions 2, 5 and 7.

#### 2.4 PR (pseudo-random) modulation

Some codewords are XORed with a mask that depends on the first codeword's 12 data bits u0. This turns a wrong correction of word 0 into garbage that is detected downstream.

1. Set p(0) = 16·u0.
2. Step p(n) = (173·p(n−1) + 13849) mod 65536 for n = 1, 2, ….
3. Mask bit n (n = 1, 2, …) is the top bit of p(n), i.e. p(n) / 32768.
4. Mask bits are applied in order, starting at n = 1, to the modulated words MSB first.
5. On receive, first decode word 0. Then rebuild the mask from the *corrected* u0, XOR it in, then decode the remaining words.

Example: u0 = 0 gives mask bits 0,1,0,0,0,0,1,0,…. u0 = 0xFFF gives 0,0,0,0,1,0,1,1,….

### 3. AMBE+2 3600x2450 channel frame

1. **Deinterleave.** Map the 72 air bits k = 0..71 to X[0..71] with the DMR permutation (`ambe-tables.md` 5.1). The same permutation serves DMR, dPMR, NXDN and YSF V/D mode 1. As a rule, X index = 18·((k mod 8) mod 4) + 2·floor(k/8) + floor((k mod 8)/4).
2. **Split.** A = X[0..23] (Golay(24,12)), B = X[24..46] (23 bits), C = X[47..71] (25 bits, uncoded).
3. **Decode A** (2.2). Its data is u0, with error count ε0.
4. **Demodulate B.** XOR B with PR mask bits 1..23 from u0 (2.4).
5. **Decode B** as Golay(23,12) (2.1). Its data is u1, with error count ε1.
6. **Info bits:** d0..d11 = u0, d12..d23 = u1, d24..d48 = C (u2 = d24..d34, u3 = d35..d48).
7. **Total error count:** εT = ε0 + ε1. Errors in C are not detectable.

Known frame: DMR AMBE+2 silence. The air bits `B9E881526173002A6B` give d = `F801A99F8CE080` (49 bits, padded), with ε0 = ε1 = 0 and b0 = 124.

### 4. AMBE+2 parameters

#### 4.1 Bit allocation

| Field | Bits | Built from (first = MSB) | Meaning |
|---|---|---|---|
| b0 | 7 | d0 d1 d2 d3 d37 d38 d39 | pitch / frame class |
| b1 | 5 | d4 d5 d6 d7 d35 | voicing codebook |
| b2 | 5 | d8 d9 d10 d11 d36 | gain step |
| b3 | 9 | d12 … d19, **d43** | PRBA G2..G4 |
| b4 | 7 | d20 d21 d22 d23, **d40 d41 d42** | PRBA G5..G8 |
| b5 | 5 | d24 d25 d26 d27 d44 | HOC block 1 |
| b6 | 4 | d28 d29 d30 d45 | HOC block 2 |
| b7 | 4 | d31 d32 d33 d46 | HOC block 3 |
| b8 | 3 | d34 d47 d48 | HOC block 4 |

> **Correction.** The b3 LSB and the b4 low bits differ from the TIA-102.BABA-1 Table 8 printing and from mbelib, which use b3 LSB = d40 and b4 low bits = d41 d42 d43. The allocation above is what DVSI's coder uses (JMBE and mbelib-neo agree). Real DMR frames from a DVSI encoder decode correctly only with it.

#### 4.2 Frame classes (in this order)

1. **Tone frame** if d0..d5 are all 1 and either (d45..d48 are all 0) or (d12..d15 equal d20..d23). See section 5.
2. **Voice** if b0 ≤ 119.
3. **Erasure** if 120 ≤ b0 ≤ 123. Mute the frame (section 8.3).
4. **Silence** if b0 = 124 or 125. Decode as voice, except: w0 = 2π/32, L = 14, all harmonics unvoiced.
5. **Erasure** if b0 = 126 or 127 without the tone signature of step 1.

#### 4.3 Pitch and harmonic count

- f0 = `A2_F0[b0]` (cycles per sample). w0 = 2π·f0. L = `A2_L[b0]`.
- **Correction:** `A2_L[17]` = 12; the printed table has 11.

#### 4.4 Voicing

- For each harmonic l: band j = min(floor(16·l·f0), 7).
- v_l = `A2_VUV[b1][j]` (1 = voiced).

#### 4.5 Gain

- γ = `A2_DG[b2]` + 0.5·γ(−1).

#### 4.6 Spectral magnitudes

1. **PRBA vector.**
   - G1 = 0.
   - (G2, G3, G4) = `A2_PRBA24[b3]`.
   - (G5, G6, G7, G8) = `A2_PRBA58[b4]`.
2. **DCT to R.** For i = 1..8:
   - R_i = Σ_{m=1..8} a_m · G_m · cos(π·(m−1)·(i−0.5)/8).
   - a_1 = 1 and a_m = 2 for m ≥ 2.
3. **Block lengths.** Take J1..J4 from `LMPRBL[L]`. They sum to L. **Correction:** L = 20 is (4,5,5,6).
4. **Block coefficients.** For block i = 1..4:
   - C_{i,1} = (R_{2i−1} + R_{2i}) / 2.
   - C_{i,2} = (R_{2i−1} − R_{2i}) / (2·√2).
   - C_{i,k} for k = 3..min(J_i, 6) = entry k−3 of row b_{4+i} of `A2_HOC(4+i)`. Block 1 uses b5 and HOC5, … block 4 uses b8 and HOC8.
   - C_{i,k} = 0 for k > 6.
5. **Inverse DCT.** For each block i and j = 1..J_i:
   - T_{i,j} = Σ_{k=1..J_i} a_k · C_{i,k} · cos(π·(k−1)·(j−0.5)/J_i), with the same weights a.
   - Concatenate the blocks in order to get T_1..T_L.
6. **Prediction.** Uses the previous frame's L(−1) and log2 magnitudes P_l = log2M_l(−1).
   - Set P_0 = P_1.
   - For l > L(−1), P_l = P_{L(−1)}.
   - For each l: k_l = l·L(−1)/L, δ_l = k_l − floor(k_l), and the interpolated prediction is Q_l = (1−δ_l)·P_{floor(k_l)} + δ_l·P_{floor(k_l)+1}.
7. **Log magnitudes.** With ρ = 0.65:
   - Λ = γ − 0.5·log2(L) − (1/L)·Σ_l T_l.
   - log2M_l = T_l + ρ·Q_l − (ρ/L)·Σ_{λ=1..L} Q_λ + Λ.
8. **Linear magnitudes.**
   - M_l = 2^(log2M_l).
   - If harmonic l is unvoiced, multiply M_l by 0.2046/√w0.
   - Keep the unscaled log2M_l for the next frame's prediction.

### 5. AMBE+2 tone frames

- **Tone ID:** d12..d19 (8 bits).
- **Amplitude code:** AD = d6..d11, then d44 (7 bits).
- **Frequencies** (`ambe-tables.md` section 6):
  - IDs 5..122: one tone at 31.25·ID Hz.
  - IDs 128..143: DTMF. 144..159: KNOX. 160..163: call progress (dual tones).
  - Any other ID: treat the frame as a repeat (section 8.1, "invalid parameters").
- **Level per component:** dB = −2.523 + (90.30/127)·(AD − 127), relative to an RMS of 32768. Each component is a sinusoid with peak 32768·√2·10^(dB/20). Dual tones play both components at this level.
- **Clipping:** at AD near 127 a single tone exceeds full scale and clips. That is the measured DVSI behaviour.
- **Phase:** keep each component's phase continuous across consecutive tone frames. The starting phase is not specified, and the vectors compare RMS and frequency only.
- **State:** a tone frame leaves the speech model and the synthesis state unchanged. The next voice frame predicts from the last voice frame.
- **Optional:** DVSI plays tone frequencies on a 2^−19 cycle-per-sample grid. The difference is below 0.01 Hz.

### 6. AMBE 3600x2400 (D-STAR)

#### 6.1 Channel frame

1. **Air bits.** The 72 air bits are the voice field of a D-STAR frame, taken as 9 bytes. Air bit k is bit (k mod 8), LSB first, of byte floor(k/8), in received order.
2. **Deinterleave** with `ambe-tables.md` 5.2 into X[0..71]. There is no scrambling.
3. **Decode A.** A = X[0..23] is Golay(24,12): data u0, error count ε0.
4. **Demodulate and decode B.** B = X[24..47] is a **Golay(24,12)** word. XOR it with PR mask bits 1..24 (from u0), then decode it as 2.2: data u1, error count ε1 (0..4).
5. **Uncoded bits:** C = X[48..71].
6. **Info bits:**
   - d0..d11 = u0, d12..d23 = u1.
   - d24 = X[47] as received (B's parity bit; not used by the parameters).
   - d25..d48 = C.

All 2970 frames of a real DVSI-encoded D-STAR prompt satisfy the scrambled parity of step 4 with zero errors. mbelib ignores B's parity bit.

Known frame: the D-STAR null (silence) voice bytes `9E 8D 32 88 26 1A 3F 61 E8` give d = `F854AA4EF4050`, with ε0 = ε1 = 0 and b0 = 124.

#### 6.2 Bit allocation and classes

| Field | Bits | Built from (first = MSB) |
|---|---|---|
| b0 | 7 | d0 d1 d2 d3 d4 d5 d48 |
| b1 | 4 | d38 d39 d40 d41 |
| b2 | 6 | d6 d7 d8 d9 d42 d43 |
| b3 | 9 | d10 d11 d12 d13 d14 d15 d16 d44 d45 |
| b4 | 7 | d17 d18 d19 d20 d21 d46 d47 |
| b5 | 4 | d22 d23 d25 d26 |
| b6 | 4 | d27 d28 d29 d30 |
| b7 | 4 | d31 d32 d33 d34 |
| b8 | 3 | d35 d36 d37 |

Classes:

| b0 | Class |
|---|---|
| 0..123 | voice |
| 124 | silence (w0 = 2π/32, L = 14, all unvoiced; rest decoded normally) |
| 126 | tone (6.5) |
| 125, 127 | lost frame: repeat (8.1) |

#### 6.3 Pitch, harmonic count, voicing, gain

These follow DVSI-chip measurements (mbelib-neo, and independently greyfoxsolid/vocoder NOTICE), not mbelib.

- **Pitch:** f0 = 2^(−4.24738 − 0.0217705·(b0 + 0.5)) cycles per sample. w0 = 2π·f0.
  - mbelib used 2^(−4.311767578125 − 0.021336·(b0 + 0.5)), which plays about 3.5 % flat.
  - On the real prompt pair (the same recording in D-STAR and DMR), the formula above gives a median D-STAR/DMR pitch ratio of 0.991. mbelib's gives 0.961.
- **Harmonic count:** L = floor(0.4627/f0), clamped to 9..56. Compute in `f64`: b0 = 54 gives 20.0013.
- **Voicing:** band j = min(floor(16·l·f0), 7). v_l = bit (3 − floor(j/2)) of b1. Each b1 bit covers two of the eight bands, MSB lowest.
- **Gain:** γ = `DS_DG[b2]` + 0.5·γ(−1).

#### 6.4 Spectral magnitudes

Same as 4.6 steps 1..8, with these changes:

- Use the tables `DS_PRBA24[b3]`, `DS_PRBA58[b4]` and `DS_HOC5..8`.
- Index HOC block 4 with 2·b8, not b8.
- Use ρ = **0.8**. mbelib uses 0.65; DVSI measurements give 0.8.
- `LMPRBL` is shared with AMBE+2, including the L = 20 correction.

#### 6.5 D-STAR tone frames (b0 = 126)

- **Tone index:**
  1. Read s = d6 d7 d8 as a 3-bit number.
  2. Look up h = (4, 0, 1, 2, 3, 7, 6, 5)[s].
  3. Index = h·32 + d9·16 + d42·8 + d43·4 + d10·2 + d11.
- **Volume:** the 8-bit number d12 d13 d14 d15 d16 d44 d45 d17 (MSB first).
- **Level per component:** dB = 3.540 + 0.35495·(volume − 255), relative to an RMS of 32768. Waveform as in section 5.
- **Frequencies:**
  - Index 5..122: single tone, 31.25·index Hz.
  - Index 128..143: DTMF, with row = (index − 128) mod 4 over (697, 770, 852, 941) Hz and column = (index − 128) / 4 over (1209, 1336, 1477, 1633) Hz.
  - Index 144..147: call progress, the frequencies of AMBE+2 IDs 160..163.
  - Anything else: lost frame (repeat).

### 7. IMBE 7200x4400

#### 7.1 Channel frame

1. **Deinterleave** the 144 air bits into X[0..143] (P25: `ambe-tables.md` 5.3; YSF FR: 5.4).
2. **Split:**
   - c0..c3 = X[0..22], X[23..45], X[46..68], X[69..91] (Golay(23,12)).
   - c4..c6 = X[92..106], X[107..121], X[122..136] (Hamming(15,11)).
   - c7 = X[137..143] (7 bits, uncoded).
   - Each word is MSB first.
3. **Decode c0** (2.1). Its data is u0, with error count ε0.
4. **Demodulate.** Build 114 PR mask bits from u0. XOR bits 1..23 into c1, 24..46 into c2, 47..69 into c3, 70..84 into c4, 85..99 into c5, and 100..114 into c6.
5. **Decode** c1..c3 as Golay(23,12) (ε1..ε3) and c4..c6 as Hamming(15,11) (ε4..ε6).
6. **Info bits:**
   - u0..u3 are 12 bits each, u4..u6 are 11 bits each, u7 = c7 (7 bits).
   - The 88-bit vector is u0 ‖ u1 ‖ … ‖ u7, MSB first: positions 0..11 are u0, 12..23 u1, 24..35 u2, 36..47 u3, 48..58 u4, 59..69 u5, 70..80 u6, 81..87 u7.
7. **Total error count:** εT = ε0 + … + ε6.

#### 7.2 Pitch

1. **b0** (8 bits) = u0 bits 11..6, then u7 bits 2 and 1 (u7 bit 2 is the second-to-last bit of b0).
2. **Validity:** if b0 > 207 the frame is invalid; repeat it (8.1).
3. **Fundamental:** w0 = 4π/(b0 + 39.5).
4. **Harmonic count:** L = floor(0.9254·floor(π/w0 + 0.25)).
5. **Voicing bits:** K = floor((L+2)/3) if L ≤ 36, else 12.

#### 7.3 Bit prioritisation (recovering b1..b(L+1))

1. **Build a 75-bit stream S** from u0 bits 2..0 ‖ u1 ‖ u2 ‖ u3 ‖ u4 ‖ u5 ‖ u6 ‖ u7 bits 6..4, each MSB first.
2. **b1** (K bits, the voicing) = S[39 .. 39+K−1], MSB first.
3. **b2** (6 bits, the gain):
   - bits 5..3 = u0 bits 5..3;
   - bits 2..1 = S[39+K], S[40+K];
   - bit 0 = u7 bit 3.
   - u7 bit 0 is a sync bit and is ignored.
4. **Remove** S[39 .. 40+K] (K+2 bits). The remaining 73 − K bits form S'.
5. **Bit counts.** The parameters b3..b(L+1) have these bit counts (`ambe-tables.md` 4.2, row L):
   - b3..b7: the "bits" of G2..G6;
   - b8..b(L+1): the HOC list.
   - The counts sum to 73 − K.
6. **Distribute S'.** Take S' bits in order.
   1. For t = (largest count) down to 1:
   2. for each parameter i = 3..L+1 in order whose count is ≥ t:
   3. append the next S' bit as the next (lower) bit of b_i.
   - Each parameter is filled MSB first.

This algorithm reproduces mbelib's precomputed bit-order table exactly for every L from 9 to 56.

#### 7.4 Parameters

- **Voicing.** For l = 1..L: v_l = bit (K − κ) of b1, where κ = min(ceil(l/3), K). b1 bit K−1 is its MSB and covers harmonics 1..3.
- **Gain vector.** G1 = `IM_B2[b2]`.
  - For m = 2..6: with (B, Δ) from row L of 4.2 for G_m and b = b_{m+1}:
  - G_m = Δ·(b − 2^(B−1) + 0.5) if B > 0, else 0.
- **DCT to R.** R_i = Σ_{m=1..6} a_m·G_m·cos(π·(m−1)·(i−0.5)/6) for i = 1..6, with a as in 4.6.
- **Block coefficients.** J1..J6 come from row L.
  - C_{i,1} = R_i.
  - C_{i,k} for k = 2..J_i take the HOC parameters b8, b9, … in order: block 1 k = 2..J1, then block 2, and so on.
  - With B the bit count of that parameter and b its value: C_{i,k} = `IM_QSTEP[B]`·`IM_SDEV[k]`·(b − 2^(B−1) + 0.5) if B > 0, else 0.
- **Inverse DCT.** Per block as in 4.6 step 5, giving T_1..T_L.
- **Prediction.** As 4.6 step 6, except P_0 = 0 (not P_1).
  - ρ = 0.4 if L ≤ 15; 0.03·L − 0.05 if 15 < L ≤ 24; 0.7 if L > 24.
- **Log magnitudes.** log2M_l = T_l + ρ·Q_l − (ρ/L)·Σ_λ Q_λ. There is no Λ term: the gain is inside the DCT.
- **Linear magnitudes.** M_l = 2^(log2M_l). There is no unvoiced scaling for IMBE.

### 8. Repeat, mute and erasure

Run these rules after the FEC and before the parameters are rebuilt.

#### 8.1 Error rate and repeat

**Error rate.** Update ε_R first, every frame, including tone, erasure and repeat frames:

| Codec | ε_R update |
|---|---|
| AMBE+2 and D-STAR | ε_R = 0.95·ε_R(−1) + 0.001064·εT |
| IMBE | ε_R = 0.95·ε_R(−1) + 0.000365·εT |

**Repeat** the frame if any of these holds:

| Codec | Repeat when |
|---|---|
| AMBE+2 and D-STAR | ε0 ≥ 4, or (ε0 ≥ 2 and εT ≥ 6), or the class rules say "repeat" |
| IMBE | b0 > 207, or (ε0 ≥ 2 and εT ≥ 10 + 40·ε_R) |

- **Optional:** the DVSI chip repeats AMBE+2 on ε0 ≥ 4 alone.
- **Repeat** means: reuse the previous frame's model parameters (w0, L, v, log2M, M, γ) unchanged. Add 1 to the repeat counter. Run 9 and 10 as normal.
- **Any frame that is not a repeat** resets the repeat counter to 0.
- **Exempt classes:** a tone frame with a valid ID is played, and an erasure class is muted, without applying the repeat or mute tests. Only the ε_R update applies to them.

#### 8.2 Mute

After 8.1, **mute** if any of these holds:

| Codec | Mute when |
|---|---|
| AMBE+2 and D-STAR | ε_R > 0.096, or repeat counter ≥ 4 |
| IMBE | ε_R > 0.0875, or repeat counter ≥ 4 |

#### 8.3 Mute and erasure handling

A muted frame (or an AMBE+2 erasure class, 4.2) outputs 160 zero samples and resets the decoder:

- Reset the model and synthesis state to the initial values of section 12.
- Keep ε_R, the voiced phases ψ and φ, and the noise frame counter.
- Clear the unvoiced overlap buffer.

**Recommended:** mute voice that the protocol marks as encrypted, without decoding it (section 11.8).

### 9. Spectral enhancement and adaptive smoothing

Input: the frame's w0, L, v_l and M_l (after unvoiced scaling for AMBE). Also εT, ε_R, and for IMBE ε4 (for AMBE use ε4 = 0).

#### 9.1 Enhancement

1. Compute R_M0 = Σ_l M_l² and R_M1 = Σ_l M_l²·cos(w0·l).
2. For each l:
   - If 8·l ≤ L, M̄_l = M_l.
   - Otherwise compute the weight
     W_l = √M_l · [ 0.96·π·(R_M0² + R_M1² − 2·R_M0·R_M1·cos(w0·l)) / (w0·R_M0·(R_M0² − R_M1²)) ]^(1/4),
     clamp it to [0.5, 1.2], and set M̄_l = W_l·M_l.
3. Multiply every M̄_l by √(R_M0 / Σ_l M̄_l²), so the energy is unchanged.
4. If R_M0 = 0, all M̄_l = 0.
5. Update the energy tracker: S_E = max(0.95·S_E(−1) + 0.05·R_M0, 10000).

#### 9.2 Adaptive smoothing

1. **Voicing override.** Unless (ε_R ≤ 0.005 and εT ≤ 4):
   - V_M = 45.255·S_E^0.375 / exp(277.26·ε_R) if ε_R ≤ 0.0125 and ε4 = 0;
   - V_M = 1.414·S_E^0.375 otherwise.
   - Every harmonic with M̄_l > V_M becomes voiced for synthesis.
   - These overridden flags are used for synthesis only. The stored v_l used by a later repeat are not changed.
2. **Amplitude threshold.** A_M = Σ_l M̄_l.
   - τ_M = 20480 if ε_R ≤ 0.005 and εT ≤ 6;
   - otherwise τ_M = 6000 − 300·εT + τ_M(−1).
   - If A_M > τ_M, scale every M̄_l by τ_M/A_M.
   - **Optional:** DVSI does not apply this scaling.

### 10. Synthesis

**State kept between frames:**

- the previous synthesised frame's w0, L, smoothed voicing and M̄ (written "(−1)");
- voiced phases ψ_l and φ_l for l = 1..56;
- the previous unvoiced block u_w(−1) (256 values);
- the noise frame counter m.

**Window** (synthesis window, n an integer):

| n | ws(n) |
|---|---|
| \|n\| ≤ 55 | 1 |
| 55 < \|n\| ≤ 105 | (105 − \|n\|)/50 |
| \|n\| > 105 | 0 |

**Noise generator:**

- U(0) = 3147, U(k+1) = (171·U(k) + 11213) mod 53125.
- Frame m uses u_m(i) = U(160·m + i) for i = 0..255.
- m starts at 0 and advances by 1 for each synthesised frame. Muted and tone frames do not advance it.

#### 10.1 Unvoiced part

1. **Window the noise.** x(i) = u_m(i)·ws(i − 128) for i = 0..255.
2. **DFT.** X(k) = Σ_i x(i)·e^(−j2πki/256) for k = 0..128.
3. **Band edges.** For each unvoiced harmonic l (after 9.2):
   - a_l = ceil((l − 0.5)·256·w0/(2π));
   - b_l = min(ceil((l + 0.5)·256·w0/(2π)), 128).
   - The band is bins a_l..b_l − 1.
4. **Scale the band.** If the band is non-empty, multiply its bins by 146.17696·M̄_l / √(mean of |X(k)|² over the band).
5. **Zero the rest.** Every bin not in an unvoiced band is set to 0, including bin 128.
6. **Inverse DFT.** Take the real inverse DFT (Hermitian extension, factor 1/256) to get u_w(i), i = 0..255. Index it as n = i − 128, so n runs −128..127; u_w = 0 outside that range.
7. **Overlap-add.** For n = 0..159:
   - s_uv(n) = [ws(n)·u_w(−1)(n) + ws(n − 160)·u_w(0)(n − 160)] / [ws(n)² + ws(n − 160)²].
   - The denominator is never 0.
8. **Save** u_w(0) as u_w(−1) for the next frame.

#### 10.2 Voiced part

1. **Phase update.** For l = 1..56:
   - ψ_l(0) = ψ_l(−1) + (w0(−1) + w0(0))·l·80.
   - If l ≤ floor(L/4): φ_l(0) = ψ_l(0).
   - Otherwise: φ_l(0) = ψ_l(0) + (L_uv/L)·(2π·u_m(l)/53125 − π).
   - L_uv is the number of unvoiced harmonics in the current frame after 9.2. u_m(l) is the current frame's noise value with index l.
   - The phases may be reduced mod 2π.
2. **Per-harmonic flags.** For l = 1..max(L, L(−1)):
   - V0 = current voicing (0 if l > L), V1 = previous voicing (0 if l > L(−1));
   - A0 = M̄_l(0) (0 if l > L), A1 = M̄_l(−1) (0 if l > L(−1)).
   - n runs 0..159.
3. **Cases:**
   - **Neither voiced:** add nothing.
   - **Previous only:** 2·ws(n)·A1·cos(w0(−1)·l·n + φ_l(−1)).
   - **Current only:** 2·ws(n − 160)·A0·cos(w0(0)·l·(n − 160) + φ_l(0)).
   - **Both voiced, and l ≥ 8 or |w0(0) − w0(−1)| ≥ 0.1·w0(0):** the sum of the two terms above.
   - **Both voiced otherwise:** 2·a(n)·cos θ(n), where
     - a(n) = A1 + (n/160)·(A0 − A1);
     - Δφ = φ_l(0) − φ_l(−1) − (w0(−1) + w0(0))·l·80;
     - Δω = (Δφ − 2π·floor((Δφ + π)/(2π))) / 160;
     - θ(n) = φ_l(−1) + (w0(−1)·l + Δω)·n + (w0(0) − w0(−1))·l·n²/320.
4. **Store** the current w0, L, smoothed voicing and M̄ as "(−1)".

#### 10.3 Output

- s(n) = s_v(n) + s_uv(n).
- Round to the nearest integer and clip to −32768..32767.
- The same synthesis and scale serve all three codecs. On the test sequence the output level matches the encoder input within 0.3 dB (section 15).

### 11. Where the voice frames are (per protocol)

Each subsection gives the bits that the existing decoders in `plugins/channels/dmr/src` already have, and the order to pass to the codec.

**Recommended interface:** hand the codec the frame's air bits in transmission order: 72 bits (AMBE), 144 bits (IMBE) or 104 bits (YSF V/D mode 2). D-STAR is the exception: pass its 9 bytes as received.

#### 11.1 DMR (AMBE+2)

- **Burst layout** (`dmr.rs`, `voice_burst`): the 264-bit burst after the 24-bit CACH is 108 vocoder bits ‖ 48 centre bits (sync or EMB plus embedded signalling) ‖ 108 vocoder bits.
- **Voice bits:** join the two 108-bit halves into V[0..215]. The three frames are V[0..71], V[72..143] and V[144..215]. Frame 2 is therefore burst bits 72..107 followed by 156..191.
- **Order:** frames are in time order, 3 per 60 ms burst. 6 bursts (A..F) make a superframe of 18 frames.
- **Deinterleave:** 5.1.

#### 11.2 dPMR (AMBE+2)

- **Frame layout** (`dpmr.rs`): a 384-bit payload frame (80 ms) is 24 bits (FS2 or colour code) ‖ 72-bit CCH ‖ 4 × 72-bit TCH.
- **Voice bits:** frame bits 96..383, as four AMBE+2 frames in order. 4 frames make a 320 ms superframe of 16 vocoder frames.
- **Scrambling:** the TCH is not scrambled (only the CCH is). Deinterleave with 5.1.
- **Vendor scrambling** (CCH "Version" field = 3) is out of scope. Mute those calls.

#### 11.3 NXDN (AMBE+2 "EHR")

- **Frame layout:** `nxdn.rs` descrambles all 182 dibits after the frame sync word into b[0..363]: LICH b[0..15], SACCH b[16..75].
- **Voice slots:** b[76..147], b[148..219], b[220..291], b[292..363] are four 72-bit AMBE+2 frames when they carry voice.
- **Steal flag** (in the LICH): 11 = all four are voice; 10 = the first two are voice and the second half is FACCH1; 01 = the first half is FACCH1 and the last two are voice; 00 = no voice.
- **Deinterleave:** 5.1. NXDN96 also carries EHR; see open question 5.

#### 11.4 YSF V/D mode 1 (DT = 0, AMBE+2)

- **Payload:** the 720-bit payload after the 40-bit sync and the 200-bit FICH is 5 blocks of 144 bits.
- **Blocks:** each block is 72 DCH bits ‖ 72 voice bits (`ysf.rs`, `layout`).
- **Frames:** each 72-bit voice field is one AMBE+2 frame. Deinterleave with 5.1.

#### 11.5 YSF V/D mode 2 (DT = 2, AMBE+2 "VeCH")

1. **Blocks:** each 144-bit block is 40 DCH bits ‖ 104 VeCH bits.
2. **Deinterleave and dewhiten.** For each VeCH, received bit k goes to position X = 26·(k mod 4) + floor(k/4). Then XOR X[i] with whitening bit PN(i) (`ambe-tables.md` 5.5).
   - PN is the PN9 sequence the repo's `ysf.rs` `whiten` already makes: a 9-bit register preset to 0x1C9; output the register's bit 0; feed (bit 0 XOR bit 4) into bit 8 and shift right.
3. **Repetition code:** X[0..80] are 27 bits, each sent 3 times in a row. Majority-vote each triple to get d0..d26. Count the disagreeing bits as the frame's error count εT. Set ε0 = 0.
4. **Remaining bits:** X[81..102] are d27..d48, unprotected. X[103] is spare.
5. **Decode:** the result is the 49 AMBE+2 info bits directly. Go straight to section 4; there is no Golay and no PR.

#### 11.6 YSF Voice FR (DT = 3, IMBE)

- **Normal frames:** the 720-bit payload is 5 × 144-bit IMBE frames.
- **First frame:** in a frame with FT = 1 and FN = 0 it is 6 × 72 bits (5 DCH plus 1 reserved) followed by 2 × 144-bit IMBE frames.
- **Deinterleave** each 144-bit frame with 5.4, then decode exactly as P25 IMBE (section 7), PR included.
- ~~**Repo gap:** `ysf.rs` `layout` returns (72, 72, 0) for this mode. The implementer must add the FR layout.~~
- **Done:** `ysf.rs` `layout` gives (0, 0, 144) for Voice FR, and the FT = 1, FN = 0 frame skips the 6 × 72 DCH bits. `PERM_IMBE` serves both 5.3 and 5.4 (the two tables are equal).

#### 11.7 D-STAR (AMBE 3600x2400)

- **Frame layout** (`dstar.rs`): after the 660-bit header, each 96-bit frame is 72 voice bits then 24 slow-data bits. Every 21st data part is the resync pattern.
- **Finding the voice:** the decoder tracks the position of a data part. Its voice frame is the 72 bits just before it.
- **Bits to pass:** use the sliced bits in received order, packed LSB first per byte (section 6.1).

#### 11.8 P25 Phase 1 (IMBE)

- **LDU1 and LDU2:** after removing the status symbols (every 36th dibit), the bits counted from the start of the 48-bit frame sync hold nine 144-bit voice frames.
- **Offsets:** the frames start at 112, 256, 440, 624, 808, 992, 1176, 1360 and 1536 (`p25.rs`, `LDU_VOICE`).
- **Bit order:** within a frame, air bit 2j is the high bit and air bit 2j+1 the low bit of voice dibit j. Deinterleave with 5.3.

**Encryption** (Recommended: mute, do not decode):

| Protocol | Encrypted when |
|---|---|
| P25 | ALGID ≠ 0x80 |
| DMR | PI header or privacy flag |
| NXDN | cipher type ≠ 0 |

#### 11.9 P25 Phase 2 (AMBE+2)

- **Codec:** the same 72-bit AMBE+2 frame and channel coding as section 3.
- **Placement:** the burst layout and interleave are not specified here~~; there is no Phase 2 decoder in the repo (open question 1)~~.
- They are specified in `docs/specs/p25p2.md` and implemented in `plugins/channels/dmr/src/p25p2.rs`. Its 72-bit frames go to `ambe2450` unchanged.

### 12. Initial state

| Group | Initial values |
|---|---|
| Model | w0 = 0.02985·π, L = 30, all v_l = 0, all log2M_l = 0, M_l = 0, γ = 0 |
| Synthesis "(−1)" | same w0 and L, all unvoiced, M̄ = 0 |
| Phases | ψ = φ = 0 |
| Unvoiced overlap | u_w(−1) = 0 |
| Counters and trackers | m = 0, S_E = 75000, τ_M = 20480, ε_R = 0, repeat counter 0 |

Start every call from this state. A codec instance belongs to one stream (one DMR slot, one call).

### 13. Recommended and optional deviations (summary)

| Item | Reference | This spec |
|---|---|---|
| Hamming(15,11) correction | mbelib table (wrong at positions 2..7) | correct table (2.3) |
| AMBE+2 b3/b4 bit assignment | BABA-1 print, mbelib | DVSI assignment (4.1) |
| AMBE+2 L[17], LMPRBL[20] | 11; (4,4,6,6) | 12; (4,5,5,6) |
| D-STAR pitch, L, ρ | mbelib guesses | chip-measured (6.3, 6.4) |
| D-STAR B word | 23-bit, parity ignored | Golay(24,12) with PR over 24 bits |
| AMBE+2 repeat | TIA rule (normative here) | Optional: ε0 ≥ 4 only |
| τ_M amplitude limit | TIA | Optional: skip (DVSI) |
| AMBE+2 gain | — | Optional: DVSI caps γ at 13 |
| Synthesis | TIA single-frame WOLA (normative) | Optional: DVSI 10 ms subframes (not specified) |
| D-STAR voicing | band rule (6.3) | Optional: DVSI also voices a band when the band 250 Hz above is voiced |
| Encrypted voice | — | Recommended: mute |

### 14. Patent and licence notes

- **Patents.** MBE, IMBE and AMBE are DVSI technology covered by patents. The basic IMBE patents have expired. Some AMBE+2 half-rate patents may still be in force (mbelib-neo's research record lists US 8,359,197, projected to 2028-05-20, and a watchlist). The mbelib README carries a patent notice. Nothing here is a legal opinion.
- **Copyright.** This spec is a fresh description in the author's words. No reference code, and no code-shaped pseudocode from it, was copied. Numeric tables are reproduced because they are needed for interoperability; they derive from the TIA standards as transcribed by the sources.
- **Source licences:**
  - mbelib, dsd, dsd-fme (most files): ISC.
  - dmrgo: MIT.
  - mbelib-neo: GPL-2.0-or-later.
  - JMBE, OP25, greyfoxsolid/vocoder: GPL-3.0.
  - The G4KLX prompt frames: GPL-2.0-or-later.
- **Nothing third-party is committed.** The committed vectors come from the author's own synthetic input, encoded with a scratch build of mbelib-neo, and decoded by the author's own reference.

### 15. How the reference was validated

- **FEC.** Golay correction is exhaustive for all weight ≤ 3 patterns. The Hamming syndromes were checked for all 15 positions. The DMR interleave table was compared with the column rule and found identical across the DMR, dPMR, NXDN and YSF V/D 1 tables. The YSF VD2 whitening was checked against the repo's `whiten`.
- **Real frames.** The DMR prompt (2971 frames) and the D-STAR prompt (2970 frames), both from DVSI encoders, decode with zero corrected errors in every codeword, and every frame classifies as voice.
- **D-STAR channel coding.** Encoding the test frames with this spec's channel coding reproduces mbelib-neo's D-STAR bytes exactly.
- **Parameters.** With table corrections applied to both sides and mbelib's own D-STAR constants substituted, the parameter decoding matches mbelib in L, w0 and voicing exactly, and in log2M to within 3.1e-6, over all 91 frames of each codec.
- **Output level and spectrum.** On the 91-frame test sequence the per-frame level on loud frames is within −0.08 dB (AMBE+2), −0.15 dB (D-STAR) and −0.24 dB (IMBE) of the encoder input on average. The log-spectral distance to the input is 9.3, 9.3 and 9.0 dB. mbelib-neo's own decoder gives 9.2, 8.6 and 8.8 dB on the same frames.
- **Sensitivity.** Rounding the synthesis inputs and output to `f32` changes the PCM by a segmental SNR above 70 dB.

---

## Test vectors

All files are in `docs/specs/ambe-vectors/`.

**Input.** The input is a 1.8 s synthetic speech-like signal: three formant vowels with gliding pitch, a noise fricative and silences. It was generated by the spec author's script and encoded with mbelib-neo's encoders. The info bits are the vectors; the encoder is not needed.

| File | Content |
|---|---|
| `frames-ambe2450.txt`, `frames-ambe2400.txt`, `frames-imbe.txt` | 91 frames of info bits per codec (49, 49 and 88 bits, hex left-aligned) |
| `channel.txt` | (a) channel coding: one frame per interleave (DMR, D-STAR bytes, YSF VD2, P25, YSF FR) with the air bits, the deinterleaved codewords, the PR mask, and error cases (positions given both as codeword index X and air index) with the expected info bits and error counts; the DMR silence and D-STAR null frames |
| `params.txt` | (b) frames 6, 7, 27 and 41 of each codec, decoded in sequence from frame 0 with clean channel: fields, γ, G, R, J, T, w0, f0, L, voicing, log2M, M, enhanced M̄, R_M0, R_M1, S_E |
| `pcm.txt` | (c) for each codec, the decoded PCM: sample count, SHA-256 of the int16 little-endian file, overall RMS, the 64 samples starting at frame 6 (hex, two's complement), and per-frame RMS in dB; plus two AMBE+2 tone frames (ID 32 at AD 120, DTMF "1" at AD 100) |
| `pcm-ambe2450.s16`, `pcm-ambe2400.s16`, `pcm-imbe.s16` | the full reference PCM, 14560 samples each |

**How to check:**

1. **Channel vectors:** exact match of info bits and every error count.
2. **Parameter vectors:** integers exact; reals within 1e-4 (log2M, T, R, G) and 1e-3 relative (M, M̄).
3. **PCM:** decode each frame file in order with εT = 0, from the initial state.
   - Pass: segmental SNR against the reference `.s16` ≥ 40 dB over the frames whose reference RMS exceeds 100, and every per-frame RMS within 0.1 dB.
   - The SHA-256 matches only for an `f64` implementation that follows this spec operation for operation.
   - `crates/sdr-vocoder` is such an implementation: `pcm_vectors` finds all 14560 samples equal for each codec.
4. **Tone frames:** RMS within 0.05 dB and the frequencies exact; the phase is free.

---

## Open questions

1. **P25 Phase 2.** The AMBE+2 frame is as in section 3. The burst layout, interleave and scrambling of the 4V/2V bursts are not specified, because there is no decoder in the repo to hook into. Write a separate spec when Phase 2 TDMA is added. **Resolved:** `docs/specs/p25p2.md` covers the bursts; `p25p2.rs` passes each 72-bit frame to `ambe2450` (test `t6_silence_4v` decodes four silence frames from a 4V burst).
2. **AMBE+2 voicing codebook.** JMBE's rows 1, 3, 11, 13 and 15 differ from mbelib's (used here). No chip measurement settles it. mbelib-neo's patent notes mention that rows 16..31 are all unvoiced in the patent description, which matches both.
3. **AMBE+2 pitch table.** JMBE's f0 entries 20..30, 66..76 and 111..119 differ slightly (under 0.5 %) from mbelib's (used here).
4. **AMBE+2 erasure classes** (b0 120..123, and 126..127 without the tone signature). Here they mute and reset. mbelib does the same. DVSI may instead play comfort noise. Still open: the implementation mutes and resets as specified (`Parsed::Erasure` in `lib.rs`); DVSI behaviour is unchecked.
5. **NXDN96 voice.** dsd-fme reports only EHR (AMBE+2) on NXDN96 and has never seen EFR. EFR (full-rate) is not covered. Still open: EHR on NXDN96 decodes (`speech_frames_per_protocol`, synthetic RF); EFR is not implemented.
6. **YSF Voice FR.** It has not been tested on an off-air recording here. The layout of the FT = 1, FN = 0 sub-header frame comes from dsd-fme only. Still open: the layout is implemented in `ysf.rs` and passes the synthetic round trip in `speech_frames_per_protocol`; still no off-air test.
7. **Harmonics above L.** When L changes between frames, harmonics present in only one frame are synthesised as if unvoiced with zero magnitude in the other (10.2 step 2). This follows the TIA text as read through JMBE. It is not checked against a chip.
8. **DVSI synthesis.** The chip synthesises in 10 ms subframes and differs in level limiting. This spec keeps the TIA single-frame synthesis. The vectors test this spec, not chip parity.
9. **Tone frames and synthesis state.** This spec leaves the synthesis state untouched over tones, so the overlap after a tone restarts from the last voice frame. DVSI behaviour is unknown. The D-STAR tone index mapping (6.5) is from mbelib-neo only. Still open: implemented as specified; tone phase carries across consecutive tone frames (`tone_frames` checks two).
10. **Error statistics.** The repeat and mute thresholds have only been exercised on synthetic errors, not on off-air frames. Still open: see the `shortcut:` note on mute in `lib.rs`.
