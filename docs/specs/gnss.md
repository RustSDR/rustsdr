# Spec: GNSS (satellite navigation) receiver

- **Spec author:** a spec author (clean room). **Must not implement this spec.**
- **Sources:** public interface control documents and standard GNSS-SDR textbook material only — see
  the list in §15 and the rows added to `KNOWLEDGE.md` § Provenance. No GPL source code was copied; where a
  published algorithm is implemented in GPL projects (GNSS-SDR, GNSS-SDRLIB, RTKLIB) it is described
  here from the standards and from general knowledge of the algorithm, in the author's own words.

Clean room: this is written from the signal and message standards (IS-GPS-200, the Galileo OS SIS
ICD, the GLONASS ICD, the BeiDou B1I ICD) and from standard spread-spectrum / least-squares theory.
A later implementer builds from this file and the cited standards, not from any receiver's source.

## Implementation status
- **Implemented in:** `plugins/channels/gnss/src/` (`code.rs`, `acquire.rs`, `track.rs`, `nav.rs`, `inav.rs`, `pvt.rs`,
  `glonass.rs`, `synth.rs`, `lib.rs`), not a separate `crates/sdr-gnss`. App view `crates/sdr-app/src/ui/gnss.rs`
  (sky plot, clock panel; the fix goes on the shared map). MCP rounding in `crates/sdr-mcp/src/live.rs`.
- **Done:** §2 C/A codes; §3 FFT code-phase + Doppler acquisition over 10 ms (powers of every code period added, so noise stays below the 35 dB-Hz gate; one period let noise through as ~39 dB-Hz); a channel whose carrier-lock indicator stays under 0.2 is dropped; §4 DLL + FLL-assisted Costas PLL;
  §5.1 parity; §7 Keplerian SV position; §8 pseudorange; §9 least-squares fix with PDOP/HDOP/VDOP (a fix is
  kept only if residual RMS < 100 m and PDOP < 6); §10.3 GLONASS L1OF (FDMA channels, meander, time mark,
  Hamming single-error correction, strings 1-4 of one frame, RK4 PZ-90 integration) as a separate
  `glonass` preset; §10.2 Galileo E1-B I/NAV (4 ms symbols, page-part sync, 30×8 de-interleaving, K=7
  Viterbi, even/odd pages, CRC-24, words 1-5/0/6 into ephemeris, BGD and time) with the ICD's
  memory codes, which the user downloads (the `sdr-galileo` adapter takes them from the ICD PDF's
  attachment; they are never shipped); §12 sky plot, map
  marker, clock panel; §0 privacy (MCP log rounds the fix to ~1 km and drops altitude).
- **Partial:** §5/§6 LNAV follows the IS-GPS-200 layout below, checked against the standard's tables but
  not yet against an off-air capture; §10.2 Galileo E1 is tracked as BOC(1,1) (not CBOC) on E1-B only,
  with no side-peak check, the GST-GPS time offset is ignored, and without downloaded codes (the demo)
  a per-PRN stand-in code is used; §12 UTC uses a fixed 18 s leap count.
- **Done:** §10.4 SBAS on L1 (PRN 120–158 searched a few at a time after each pass over the
  others; 2 ms symbols, K=7 Viterbi, rotating preamble, CRC-24Q; MT1, MT2–5/MT0, MT24, MT25, MT18,
  MT26 kept with ages) applied to the fix with the grid ionosphere; the MOPS troposphere for every fix.
  Not done there: integrity and protection levels (MT6, MT7, MT10, variances), MT9 GEO ranging, MT12,
  MT17.
- **Partial:** §10.1 BeiDou B1I: D1 (PRN 6–58) only, its own band setting (`beidou`), BDT shown as GPS
  time (+14 s, week +1356); GEO satellites (D2, 500 bit/s, extra ephemeris rotation) are not decoded.
- **Not implemented:** §9 velocity; `rustsdr gnss` CLI and a dedicated `gnss_fix` MCP tool
  (the fix reaches MCP only through the event log); a warning when `bias_tee` is off (the UI only tells
  the user to turn it on); any off-air capture (§13).
- **Tests:** `code.rs`: `ca_prn1_first_ten_chips`, `ca_balance_and_autocorrelation`; `acquire.rs`:
  `finds_code_phase_and_doppler`, `rejects_absent_prn`; `track.rs`: `carrier_and_code_loops_lock`;
  `nav.rs`: `parity_is_over_source_bits`, `standard_bit_positions`, `frame_round_trip_both_polarities`,
  `mixed_issues_are_not_combined`; `pvt.rs`:
  `least_squares_recovers_a_hand_built_fix`; `glonass.rs`: `integration_matches_icd_example`,
  `hamming_corrects_one_error_and_refuses_two`, `strings_of_two_frames_are_not_combined`; `inav.rs`:
  `icd_annex_d2_example` (the ICD's own encoder/interleaver vector), `crc_polynomial_is_crc24q`,
  `pages_round_trip_to_ephemeris_and_time`, `a_wrong_crc_is_rejected`; `code.rs`: `e1_hex_is_msb_first`;
  `adapters/galileo`: `parses_fifty_codes_in_prn_order`, `extracts_the_table_from_compressed_streams`,
  `real_download` (ignored, live); `lib.rs`: `end_to_end_fix_from_ephemerides`,
  `glonass_fix_from_ephemerides`, `glonass_strings_decode_through_tracking`,
  `sbas_messages_decode_through_tracking`; `code.rs`: `sbas_codes_from_g2_delays`; `sbas.rs`:
  `real_messages_check_and_parse` (real MSAS messages from RTKLIB's test log),
  `symbols_decode_in_any_alignment_and_polarity`, `corrections_move_a_fix_toward_truth`,
  `grid_iono_interpolates_and_slants`, `mops_troposphere`. `tests/capture.rs`
  (ignored): runs the receiver and a deep 10 ms search on a recorded `.cu8` (`GNSS_CAPTURE`).
- **Deviations from this spec:** the decoder asks for >= 4 MS/s when the device offers it (Galileo E1 wants
  the whole lobe), not the §11 2.6 MS/s default. Code lives in a channel plugin, not `crates/sdr-gnss`.
- **`shortcut:` limits in the code:** `code.rs`: G2 tap table transcribed, guarded only by the PRN-1 chip
  check. `inav.rs`: word fields checked against the ICD tables and its own encoder, not yet a capture. `nav.rs`: layout and
  parity checked against IS-GPS-200, not yet against a capture; the full week assumes the era from week 2048. `glonass.rs`:
  Hamming mapping and string fields checked only against its own encoder; one capture covers seven FDMA
  channels at 4 MS/s.

---

## 0. Scope, phasing and legality

This is a **receive-only** feature that computes the **user's own position** from navigation
satellites. There is no transmit path of any kind: transmitting anywhere in the GNSS bands stays on
the "never allowed" list (KNOWLEDGE.md § Design decisions and history), and this feature does not change that. (It does supersede
the older "GNSS … out of scope" line in the parity table for *reception of own position*; the out-of-
scope items there — paging, identities, mobile-network traffic — remain out of scope.)

Build order, so the first version is small and testable:

| Phase | Signal | Status |
|---|---|---|
| 1 | **GPS L1 C/A** | **required first** — a working single-constellation fix |
| 2 | BeiDou B1I | optional — Keplerian, closest to GPS, easiest second |
| 3 | Galileo E1-B/C | optional — needs BOC + memory codes + FEC |
| 4 | GLONASS L1OF | optional — FDMA + non-Keplerian ephemeris (numerical integration) |

Everything in §1–§9 is GPS unless a constellation is named. §10 gives only what each other
constellation adds. Phases 2–4 reuse the same acquisition / tracking / PVT skeleton.

### App integration (house ports)

- **DSP crate:** `crates/sdr-gnss` — acquisition, tracking channels, nav decode, PVT. Built as
  the channel plugin `plugins/channels/gnss` instead.
- **Device:** tunes the SDR to the L1 centre (table in §1), streams I/Q through the existing
  `sdr_core::Device` path. Needs an **active L-band antenna with a bias tee**: set the existing
  `bias_tee` device setting on (see `docs/specs/rtlsdr.md` §10.3; ~~a `bias_tee` setting is being added
  separately~~ (it exists)). Without the active antenna the C/N0 is too low to acquire. Warn the user if `bias_tee`
  is off when GNSS is started.
- **CLI:** `rustsdr gnss` (acquire, track, print fix); **MCP:** a read-only `gnss_fix` tool.
  Neither exists yet; MCP sees the `gnss` events in its event log, with the fix rounded to ~1 km.
- **Views:** sky plot, map fix, clock/time panel (§12).

### Privacy (same rule as operator positions)

The computed fix is the user's own location. On any **MCP or CLI output** it is **coarsened/rounded
the same way operator positions are** (remote-ID rounds to about 1 km, `docs/specs/remoteid.md`):
round latitude/longitude to ~1 km by default, and expose the full-precision fix only inside the live
UI for the current session (never logged unless the user turns logging on, and then only rounded).
The sky plot and C/N0 bars carry no location and are not coarsened.

---

## 1. Signals at a glance

| Signal | Centre (MHz) | Chip rate (Mcps) | Code length | Code period | Data rate | Modulation |
|---|---|---|---|---|---|---|
| GPS L1 C/A | 1575.42 | 1.023 | 1023 | 1 ms | 50 bps | BPSK |
| GLONASS L1OF | 1602 + k·0.5625, k = −7…+6 | 0.511 | 511 | 1 ms | 50 bps + 100 Hz meander | BPSK/FDMA |
| Galileo E1-B/C | 1575.42 | 1.023 (×4 BOC) | 4092 | 4 ms | 125 sym/s (E1-B) | CBOC ≈ BOC(1,1) |
| BeiDou B1I | 1561.098 | 2.046 | 2046 | 1 ms | 50 bps (D1) / 500 bps (D2) | BPSK + NH code |

**Front end.** Tune to the centre above; a complex baseband stream at the SDR's sample rate `fs`
is the receiver input. For GPS L1 C/A the main lobe is ~2.046 MHz null-to-null, so `fs ≥ ~2.5 MS/s`
is wanted; 2.4 MS/s (RTL-SDR default) works but clips the lobe slightly, 2.6–3.2 MS/s is better.
Galileo E1 and BeiDou B1I need wider (≈4 MHz) front ends. If the stream is real-IF rather than
complex baseband, down-mix by the intermediate frequency first; the rest is identical.

RTL-SDR (R820T/R828D) tunes to ~1766 MHz, so 1575.42 and 1561.098 MHz are both in range.

---

## 2. GPS C/A code generation (Gold codes)

Each PRN's 1023-chip code is the XOR of two 10-bit maximal-length LFSRs, **G1** and **G2**.

- **G1** feedback polynomial `1 + x³ + x¹⁰` (feedback = XOR of stages 3 and 10). Output is stage 10.
- **G2** feedback polynomial `1 + x² + x³ + x⁶ + x⁸ + x⁹ + x¹⁰` (feedback = XOR of stages 2, 3, 6,
  8, 9, 10). The G2 **output for a PRN** is the XOR of two selected stage outputs (the "phase
  selector"); choosing a different stage pair is equivalent to delaying the same G2 sequence, which
  is what gives each PRN a different Gold code.
- Both registers are preloaded to **all ones** at the start of every 1 ms period and clocked 1023
  times at 1.023 MHz. Stage numbering is 1…10 (stage 1 = input, stage 10 = output end).
- Chip `c = G1_out ⊕ G2_out`, where `G2_out = stage[s1] ⊕ stage[s2]`.

**Per-PRN G2 phase-selector taps** (IS-GPS-200, the standard Gold-code assignment; also fixes the
initial-code-phase / first-10-chips octal used as a self-check):

| PRN | taps | PRN | taps | PRN | taps | PRN | taps |
|---|---|---|---|---|---|---|---|
| 1 | 2,6 | 9 | 3,10 | 17 | 1,4 | 25 | 5,7 |
| 2 | 3,7 | 10 | 2,3 | 18 | 2,5 | 26 | 6,8 |
| 3 | 4,8 | 11 | 3,4 | 19 | 3,6 | 27 | 7,9 |
| 4 | 5,9 | 12 | 5,6 | 20 | 4,7 | 28 | 8,10 |
| 5 | 1,9 | 13 | 6,7 | 21 | 5,8 | 29 | 1,6 |
| 6 | 2,10 | 14 | 7,8 | 22 | 6,9 | 30 | 2,7 |
| 7 | 1,8 | 15 | 8,9 | 23 | 1,3 | 31 | 3,8 |
| 8 | 2,9 | 16 | 9,10 | 24 | 4,6 | 32 | 4,9 |

Represent each chip as **±1** (0 → +1, 1 → −1) for correlation. **Self-check:** the first 10 chips of
each PRN match the published initial-code-phase values (e.g. PRN 1 begins `1100100000` as a chip
pattern); verify a couple against the standard before trusting the generator.

**Resampling.** For acquisition and tracking, resample the 1023-chip code to `fs` by nearest-chip
indexing: chip index `= floor(t · 1.023e6) mod 1023`, where `t` runs over the sample times. The code
NCO in tracking (§4) advances a fractional chip phase each sample so Doppler stretches the code.

---

## 3. Acquisition (parallel code-phase search)

Goal per PRN: find the **code phase** (0…1 ms, i.e. 0…`fs/1000` samples) and **Doppler** that
maximise correlation, plus a C/N0 estimate and a yes/no detection.

**Per PRN, per Doppler bin `f_d`:**

1. Take `N` = one code period of samples (`N = fs / 1000`, zero-pad to a power of two if using FFT).
2. Mix to baseband with the carrier replica: `x[n] · exp(−j·2π·f_d·n/fs)`.
3. `X = FFT(mixed)`.
4. `C = FFT(code replica resampled to N samples)`; precompute `conj(C)` once per PRN.
5. `R = IFFT(X · conj(C))` — correlation at **every** code phase at once (circular, which is correct
   because the code repeats each ms).
6. Power `P[n] = |R[n]|²`. Track the running max over all Doppler bins; remember its code phase.

**Doppler search.** ±5 kHz for a static/pedestrian receiver (±10 kHz if the oscillator ppm is
unknown or for high dynamics). Bin width `≈ 1/(2·T_coh)`; for 1 ms coherent integration use **500 Hz**
bins (≈ ±5 kHz ⇒ 21 bins). Add the SDR's nominal ppm offset to the search centre.

**Integration.** 1 ms coherent is enough at good C/N0. Weak signals: **non-coherent** sum of `K`
consecutive 1 ms power surfaces (data-bit sign flips at 20 ms boundaries break coherence beyond
~10 ms, so keep coherent ≤ 10 ms and non-coherently accumulate `P` across blocks).

**Detection metric.** `γ = P_max / P_secondpeak`, where `P_secondpeak` is the largest peak outside a
±1-chip exclusion window around the max. Declare acquired if `γ ≥ γ_th` (start at **2.5**; raise to
reduce false alarms). Alternative: `P_max / mean(P)` against a floor.

**C/N0 estimate** (from the acquisition surface, dB-Hz):
`C/N0 ≈ 10·log10( (P_max/P_noise − 1) / T_coh )`, with `P_noise = mean(P over non-peak bins)` and
`T_coh` the coherent integration time in seconds. A usable signal is ≥ ~35 dB-Hz; tracking holds to
~25–28 dB-Hz.

Hand off to tracking: PRN, code phase (sub-sample via parabolic interpolation around `P_max`), and
Doppler (parabolic interpolation across the three best Doppler bins).

---

## 4. Tracking (DLL + PLL/FLL)

One channel per acquired PRN. Each channel keeps a **carrier NCO** (phase + frequency) and a **code
NCO** (code phase + chipping rate), and three correlators per update.

**Correlators.** Per integration period `T` (start at 1 ms, extend to 20 ms once bit-synced):
generate **Early / Prompt / Late** code replicas spaced **±0.5 chip** around prompt, mix the input by
the carrier replica, and accumulate in-phase/quadrature sums `I_E,Q_E, I_P,Q_P, I_L,Q_L`.

**Code loop (DLL).** Non-coherent normalised early-minus-late power discriminator:

```
E = sqrt(I_E² + Q_E²),  L = sqrt(I_L² + Q_L²)
δ_code = 0.5 · (E − L) / (E + L)      [chips]   (the 0.5 is the ½-chip spacing normaliser)
```

Drive a **first-order** loop filter (DLL noise bandwidth `Bn_code ≈ 1–2 Hz`) that corrects the code
NCO chipping rate. Keep the code and carrier aided: add `carrier_doppler · (1.023e6 / 1575.42e6)` to
the nominal 1.023 MHz chipping rate so code Doppler follows carrier Doppler (carrier-aided DLL).

**Carrier loop.** Use **FLL first, then PLL** (FLL pulls in the frequency, PLL refines phase):

- **FLL discriminator** (uses prompt from two successive periods `k−1,k`):
  `cross = I_P[k−1]·Q_P[k] − I_P[k]·Q_P[k−1]`, `dot = I_P[k−1]·I_P[k] + Q_P[k−1]·Q_P[k]`,
  `δ_freq = atan2(cross, dot) / (2π·T)`  [Hz]. (atan2 form is data-bit insensitive.)
- **PLL discriminator** (Costas, data-bit insensitive): `δ_phase = atan2(Q_P, I_P)` [cycles after
  dividing by 2π]. Costas is right here because the 50 bps data bits flip the carrier phase by π.

Drive a **second-order** loop filter (PLL noise bandwidth `Bn_carr ≈ 15–18 Hz` after lock; use a
wider 25 Hz during pull-in, optionally an FLL-assisted-PLL that blends both discriminators).

**Loop-filter coefficients** (standard controlled-oscillator form, Kaplan & Hegarty; `ζ = 0.707`):

- 1st order (DLL): `ω0 = 4·Bn`; NCO rate update `+= ω0 · δ`.
- 2nd order (PLL): `ω0 = Bn / 0.53`; keep a running integrator `v`:
  `v += ω0² · δ · T`; `rate_correction = v + 1.414·ω0·δ`; add `rate_correction` to the carrier NCO
  frequency each update. (For 2nd order, `Bn = 0.53·ω0`, which inverts to `ω0 = Bn/0.53`.)

**Lock detectors.** Carrier lock `= (I_P² − Q_P²)/(I_P² + Q_P²)` (near +1 when locked); code lock from
the prompt SNR. Declare loss of lock and drop the channel (back to acquisition) when either falls
below threshold for a set time. Running C/N0 in tracking from the narrow-/wide-band power ratio of
prompt over `M` periods.

**Bit synchronisation.** The data bit is 20 C/A periods (20 ms). Find the bit edge by the
**histogram method**: over ~1–2 s, for each of the 20 possible phases count sign changes of `I_P`
between successive 1 ms prompts; the phase with the most transitions is the bit boundary. Once
synced, integrate prompt over the full 20 ms for 50 bps data bits and extend the PLL period to 20 ms.
A data bit is the sign of the summed `I_P` over its 20 ms.

---

## 5. GPS LNAV message structure

The 50 bps data stream carries the **LNAV** message.

- **Frame** = 1500 bits = **30 s**, made of **5 subframes** of **300 bits** (**6 s**) each.
- **Subframe** = **10 words** of **30 bits**. Each word = **24 data bits + 6 parity bits**.
- **Word 1 = TLM:** 8-bit **preamble `1000 1011` (0x8B)**, telemetry message, reserved. The preamble
  (and its inverse, because the whole subframe may be received bit-inverted) is how the decoder finds
  subframe boundaries in the bit stream.
- **Word 2 = HOW** (handover word): the **17-bit truncated TOW count** (`TOW = HOW_field · 6`
  seconds into the week — it is the time of the **start of the next** subframe), a 3-bit subframe ID
  (1…5), and two flags. HOW data bits: TOW count 1–17, alert 18, anti-spoof 19, subframe ID 20–22.
- Bits 23–24 of words 2 and 10 are chosen by the satellite so the word ends in D29 = D30 = 0. Every
  TLM therefore goes out upright, and a decoder can take D29* = D30* = 0 for word 1.
- The 5 subframes repeat; subframes 1–3 carry this SV's clock + ephemeris (constant over the frame),
  subframes 4 and 5 page through almanac / ionosphere / UTC over 25 frames (12.5 min).

**Decoder.** Buffer demodulated bits. Resolve polarity (normal vs inverted) from the preamble and
parity. On each good subframe, read the HOW for TOW and subframe ID, then extract that subframe's
fields (§6). A fix needs subframes 1, 2 and 3 from each satellite plus a TOW — about 30 s from a cold
channel, 6–18 s if subframe phase is already aligned.

### 5.1 Parity (the 6 parity bits per word)

Parity is the GPS extended-Hamming (32,26) code applied per word, using the last two bits of the
**previous** word (`D29*`, `D30*`). Steps per 30-bit word with raw bits `d1…d24` (data) and `d25…d30`
(parity):

1. If `D30* = 1`, invert `d1…d24` (bit polarity carried by the previous word).
2. Compute the 6 parity bits from fixed XOR masks over `{D29*, D30*, d1…d24}`:

```
p25 = D29* ⊕ d1 ⊕ d2 ⊕ d3 ⊕ d5 ⊕ d6 ⊕ d10 ⊕ d11 ⊕ d12 ⊕ d13 ⊕ d14 ⊕ d17 ⊕ d18 ⊕ d20 ⊕ d23
p26 = D30* ⊕ d2 ⊕ d3 ⊕ d4 ⊕ d6 ⊕ d7 ⊕ d11 ⊕ d12 ⊕ d13 ⊕ d14 ⊕ d15 ⊕ d18 ⊕ d19 ⊕ d21 ⊕ d24
p27 = D29* ⊕ d1 ⊕ d3 ⊕ d4 ⊕ d5 ⊕ d7 ⊕ d8 ⊕ d12 ⊕ d13 ⊕ d14 ⊕ d15 ⊕ d16 ⊕ d19 ⊕ d20 ⊕ d22
p28 = D30* ⊕ d2 ⊕ d4 ⊕ d5 ⊕ d6 ⊕ d8 ⊕ d9 ⊕ d13 ⊕ d14 ⊕ d15 ⊕ d16 ⊕ d17 ⊕ d20 ⊕ d21 ⊕ d23
p29 = D30* ⊕ d1 ⊕ d3 ⊕ d5 ⊕ d6 ⊕ d7 ⊕ d9 ⊕ d10 ⊕ d14 ⊕ d15 ⊕ d16 ⊕ d17 ⊕ d18 ⊕ d21 ⊕ d22 ⊕ d24
p30 = D29* ⊕ d3 ⊕ d5 ⊕ d6 ⊕ d8 ⊕ d9 ⊕ d10 ⊕ d11 ⊕ d13 ⊕ d15 ⊕ d19 ⊕ d22 ⊕ d23 ⊕ d24
```

   The masks act on the **source** bits `d1…d24` (after step 1), not on the received ones. The
   parity bits themselves are never inverted.
3. Accept the word if the computed `p25…p30` equal the received `d25…d30`. The masks above are the
   IS-GPS-200 parity algorithm (Table 20-XIV) transcribed; verify against a captured subframe.

---

## 6. Ephemeris and clock parameters

Fields needed for a fix, by subframe. Each is a signed (two's-complement) or unsigned integer times an
LSB scale factor; `π` means the angle is in **semicircles** (multiply by π for radians). Bit widths
and scale factors are from IS-GPS-200.

**Subframe 1 — clock & SV data**

| Param | Meaning | Bits | Scale (LSB) | Unit |
|---|---|---|---|---|
| WN | GPS week number (mod 1024) | 10 | 1 | weeks |
| URA | SV accuracy index | 4 | — | — |
| SV health | 6 | — | — |
| T_GD | group delay | 8 (s) | 2⁻³¹ | s |
| IODC | clock data issue | 10 | — | — |
| t_oc | clock reference time | 16 | 2⁴ | s |
| a_f2 | clock drift rate | 8 (s) | 2⁻⁵⁵ | s/s² |
| a_f1 | clock drift | 16 (s) | 2⁻⁴³ | s/s |
| a_f0 | clock bias | 22 (s) | 2⁻³¹ | s |

**Subframe 2 — ephemeris**

| Param | Meaning | Bits | Scale | Unit |
|---|---|---|---|---|
| IODE | ephemeris data issue | 8 | — | — |
| C_rs | sin harmonic, orbit radius | 16 (s) | 2⁻⁵ | m |
| Δn | mean-motion correction | 16 (s) | 2⁻⁴³ | π/s |
| M_0 | mean anomaly at t_oe | 32 (s) | 2⁻³¹ | π |
| C_uc | cos harmonic, arg. latitude | 16 (s) | 2⁻²⁹ | rad |
| e | eccentricity | 32 | 2⁻³³ | — |
| C_us | sin harmonic, arg. latitude | 16 (s) | 2⁻²⁹ | rad |
| √A | sqrt semi-major axis | 32 | 2⁻¹⁹ | √m |
| t_oe | ephemeris reference time | 16 | 2⁴ | s |

**Subframe 3 — ephemeris**

| Param | Meaning | Bits | Scale | Unit |
|---|---|---|---|---|
| C_ic | cos harmonic, inclination | 16 (s) | 2⁻²⁹ | rad |
| Ω_0 | longitude of asc. node at week start | 32 (s) | 2⁻³¹ | π |
| C_is | sin harmonic, inclination | 16 (s) | 2⁻²⁹ | rad |
| i_0 | inclination at t_oe | 32 (s) | 2⁻³¹ | π |
| C_rc | cos harmonic, orbit radius | 16 (s) | 2⁻⁵ | m |
| ω | argument of perigee | 32 (s) | 2⁻³¹ | π |
| Ω̇ (OMEGADOT) | rate of right ascension | 24 (s) | 2⁻⁴³ | π/s |
| IODE | (must match subframe 2) | 8 | — | — |
| IDOT | rate of inclination | 14 (s) | 2⁻⁴³ | π/s |

**Positions** (IS-GPS-200 Figure 20-1; word.bits, data bits 1–24 of the word; a 32-bit field is
"8 MSBs in bits 17–24, 24 LSBs in the whole next word"):

| Subframe 1 | | Subframe 2 | | Subframe 3 | |
|---|---|---|---|---|---|
| WN | 3.1–10 | IODE | 3.1–8 | C_ic | 3.1–16 |
| IODC (2 MSBs) | 3.23–24 | C_rs | 3.9–24 | Ω_0 | 3.17 – 4.24 |
| T_GD | 7.17–24 | Δn | 4.1–16 | C_is | 5.1–16 |
| IODC (8 LSBs) | 8.1–8 | M_0 | 4.17 – 5.24 | i_0 | 5.17 – 6.24 |
| t_oc | 8.9–24 | C_uc | 6.1–16 | C_rc | 7.1–16 |
| a_f2 | 9.1–8 | e | 6.17 – 7.24 | ω | 7.17 – 8.24 |
| a_f1 | 9.9–24 | C_us | 8.1–16 | Ω̇ | 9.1–24 |
| a_f0 | 10.1–22 | √A | 8.17 – 9.24 | IODE | 10.1–8 |
| | | t_oe | 10.1–16 | IDOT | 10.9–22 |

WN is the week modulo 1024; add the era (2048 for the current one) for the full week.

Keep an ephemeris valid for ~2 h either side of `t_oe`; re-decode when IODE/IODC change.

---

## 7. Satellite position and clock from ephemeris

Constants: `μ = 3.986005e14 m³/s²`, `Ω̇_e = 7.2921151467e-5 rad/s`, `c = 2.99792458e8 m/s`,
`F = −4.442807633e-10 s/√m`.

Given transmit time `t` (GPS seconds of week), compute ECEF (WGS-84) position:

```
A   = (√A)²
n0  = sqrt(μ / A³)
tk  = t − t_oe              # correct week rollover: if tk > 302400 subtract 604800; if < −302400 add 604800
n   = n0 + Δn
Mk  = M0 + n·tk
# Solve Kepler for eccentric anomaly Ek (Newton; 5–10 iterations or until |ΔEk| < 1e-12):
Ek  = Mk;  repeat: Ek = Mk + e·sin(Ek)
νk  = atan2( sqrt(1−e²)·sin(Ek), cos(Ek) − e )          # true anomaly
Φk  = νk + ω                                            # argument of latitude
# second-harmonic corrections
δu  = C_us·sin(2Φk) + C_uc·cos(2Φk)
δr  = C_rs·sin(2Φk) + C_rc·cos(2Φk)
δi  = C_is·sin(2Φk) + C_ic·cos(2Φk)
uk  = Φk + δu
rk  = A·(1 − e·cos(Ek)) + δr
ik  = i0 + δi + IDOT·tk
# position in orbital plane
xk' = rk·cos(uk)
yk' = rk·sin(uk)
# corrected longitude of ascending node
Ωk  = Ω0 + (Ω̇ − Ω̇_e)·tk − Ω̇_e·t_oe
# ECEF
X   = xk'·cos(Ωk) − yk'·cos(ik)·sin(Ωk)
Y   = xk'·sin(Ωk) + yk'·cos(ik)·cos(Ωk)
Z   = yk'·sin(ik)
```

(All angle params already converted from semicircles to radians.)

**SV clock correction** (subtract from measured transmit time):

```
Δtr  = F·e·√A·sin(Ek)                                   # relativistic
Δtsv = a_f0 + a_f1·(t − t_oc) + a_f2·(t − t_oc)² + Δtr − T_GD
```

Apply the same week-rollover correction to `(t − t_oc)`. `T_GD` is only for single-frequency L1 users
(this receiver).

---

## 8. Pseudorange formation

Each channel knows, from tracking + nav decode, the satellite's **transmit time** at the moment the
local sample was taken:

```
t_tx = TOW_of_subframe_start
     + (bits since that subframe boundary)·0.02
     + (C/A code periods in current bit)·0.001
     + (fractional code phase)·0.001        # code phase 0…1 within the current ms, from the code NCO
```

Use one **common receiver time** `t_rx` for all channels (snapshot all channels at the same sample
index). The **raw pseudorange** is `ρ_i = c·(t_rx − t_tx,i)`. `t_rx` is initially unknown to within
the receiver clock bias; set it from any one channel's `t_tx` plus a nominal ~70 ms transit time, or
let the PVT solve absorb the common bias into the clock-bias unknown (§9). Correct each `ρ_i` by the
SV clock term: `ρ_i ← ρ_i + c·Δtsv,i`.

**Atmosphere (basic).** Ionosphere: apply the broadcast **Klobuchar** model (α/β coefficients from
subframe 4) if decoded, else skip (metre-level error). Troposphere: a simple Saastamoinen/elevation
model `≈ 2.3 m / sin(elevation)` zenith-scaled, or skip for a first fix. Both are optional for phase 1.

---

## 9. PVT solution (least squares)

Unknowns: receiver position `(x, y, z)` ECEF and clock bias `b = c·δt_rx` (metres). Need **≥ 4**
satellites. Iterate from an initial guess (Earth centre `(0,0,0)` works, or last fix):

For each satellite `i` at current estimate:

```
# satellite position at transmit time, then rotate for Earth rotation during travel (Sagnac):
τ   = ρ_i / c                                   # signal travel time
θ   = Ω̇_e·τ
r_rot = Rz(θ)·r_sv,i                            # rotate SV ECEF by +θ about Z
d_i   = || r_rot − r_est ||                     # geometric range
ρ̂_i   = d_i + b                                 # predicted pseudorange
Δρ_i  = ρ_i − ρ̂_i                               # residual
# unit line-of-sight from receiver to satellite:
e_i   = (r_rot − r_est) / d_i
H row = [ −e_ix, −e_iy, −e_iz, 1 ]
```

Solve the linear system `H·Δ = Δρ` for `Δ = [δx, δy, δz, δb]` by least squares
`Δ = (HᵀH)⁻¹·Hᵀ·Δρ`, update `r_est += Δ[0..3]`, `b += Δ[3]`, and repeat until `|Δ| < ~1e-4 m`
(usually 4–6 iterations). Optionally weight rows by `1/σ²` using C/N0 and elevation (weighted LS).

**Outputs.** Convert `r_est` ECEF → geodetic lat/lon/height (WGS-84, Bowring's method or iterate).
Receiver clock bias `δt_rx = b/c`; its change per second is the clock drift. **DOP** from
`G = (HᵀH)⁻¹`: `GDOP = √trace(G)`, `PDOP = √(G₁₁+G₂₂+G₃₃)`, `HDOP`, `VDOP`, `TDOP` similarly (in a
local ENU frame for H/V). Reject the fix if PDOP is large (> ~6) or < 4 SVs.

**Kalman option (later).** A loosely-coupled position/velocity/clock Kalman filter (constant-velocity
or constant-acceleration state, pseudorange + Doppler/carrier-rate measurements) smooths the fix and
coasts through brief outages. Least squares per epoch is enough for phase 1; the Kalman filter is an
optional upgrade.

**Velocity (optional).** From carrier Doppler per SV: the same `H` maps range-rate residuals to
`[vx, vy, vz, clock_drift]`. Needed only if the app shows speed.

---

## 10. Other constellations (optional phases)

Only the deltas from GPS are listed; acquisition/tracking/PVT skeletons are reused.

### 10.1 BeiDou B1I (phase 2 — easiest second)

- Centre 1561.098 MHz, chip rate **2.046 Mcps**, **2046-chip** Gold code, 1 ms period. Two 11-stage
  LFSRs (G1 `1+x+x⁷+x⁸+x⁹+x¹⁰+x¹¹`, G2 `1+x+x²+x³+x⁴+x⁵+x⁸+x⁹+x¹¹`); per-PRN phase selected by two G2
  taps (ICD table). Wider front end (~4 MHz) needed.
- **NH code:** MEO/IGSO (D1 nav, 50 bps) modulate each nav bit by a 20-bit **Neumann-Hoffman** code
  `00000100110101001110` at 1 kHz — strip it before bit integration. GEO satellites use D2 (500 bps),
  no NH.
- Nav message is **Keplerian**, very close to GPS (same §7 math, BeiDou constants: `μ = 3.986004418e14`,
  `Ω̇_e = 7.2921150e-5`), so PVT reuses §7–§9 with BeiDou's own BCRS time and ephemeris scale factors
  from the B1I ICD. This is why BeiDou is the recommended second constellation.

### 10.2 Galileo E1-B/C (phase 3 — more work)

- Centre 1575.42 MHz (shares L1 with GPS). **E1-B** (data) + **E1-C** (pilot) in CBOC(6,1,1/11)
  modulation; a basic receiver may approximate as **BOC(1,1)** (a 1.023 MHz square subcarrier times
  the 1.023 Mcps code) — correlate with a BOC(1,1) local replica. Watch for BOC's extra
  autocorrelation side-peaks (false lock); a bump-jump or very-early/very-late check avoids them.
- Codes are **4092-chip memory codes** (not LFSR), attached to the OS SIS ICD PDF (`C7_E1B.txt`, one
  line per PRN, hex, first chip in the MSB). The ICD's terms let a user use and copy them but not pass
  that right on, so they are **not shipped**: the app downloads the ICD on request and keeps only the
  table, in the settings folder. E1-C adds a 25-chip secondary code.
- **I/NAV** on E1-B: one symbol per 4 ms code period. Each 1 s page part is the sync pattern
  `0101100000` (uncoded) and 240 symbols: a block interleaver of 30 columns × 8 rows (written by
  column, read by row) over a rate-½ K=7 convolutional code, G1 = 171₈ then G2 = 133₈ inverted. A part
  decodes to 120 bits: even/odd flag, page type, data (even part 112 bits; odd part 16 bits, then
  OSNMA 40, SAR 22, spare 2, CRC 24, SSP 8), six zero tail bits. The CRC-24Q (G = (1+X)·P(X)) covers
  both parts' flag, type and data plus OSNMA, SAR and spare. The 128-bit word: type 6 bits, then
  words 1-4 (IODnav 10 bits, Keplerian set, clock af0/af1/af2 at 2⁻³⁴/2⁻⁴⁶/2⁻⁵⁹, toe/toc ×60 s), word 5
  (BGD(E1,E5b) 2⁻³² s at bit 57, WN 12 bits at 73, TOW 20 bits at 85), word 0 (time valid when bits
  6-7 are `10`; WN at 96, TOW at 108), word 6 (TOW at 105). TOW is the time of the page's first
  symbol, so the page ends at TOW + 2 s. GST week = GPS week − 1024. Ephemeris is Keplerian (§7 math)
  with μ = 3.986004418·10¹⁴; a single-frequency E1 user subtracts BGD(E1,E5b) from the clock.

### 10.3 GLONASS L1OF (phase 4 — different in kind)

- **FDMA:** each satellite on its own frequency `1602 + k·0.5625 MHz`, channel `k = −7…+6`; the
  receiver must tune/scan per channel (or capture a band wide enough to cover several and down-mix).
  All satellites share **one** 511-chip m-sequence at 0.511 Mcps (9-stage LFSR `1+x⁵+x⁹`), so
  separation is by **frequency**, not by code.
- Data 50 bps with a **100 Hz meander (Manchester)** overlay — decode the meander first.
- **Ephemeris is not Keplerian:** PZ-90 position, velocity and luni-solar acceleration at a reference
  time; satellite position comes from **numerically integrating** the equations of motion (4th-order
  Runge-Kutta over the short interval to the transmit time), not from a closed form. Convert PZ-90 →
  WGS-84 (a small datum transform) before mixing with other constellations. The most different, hence
  last.

**Details for the implementer (GLONASS ICD, L1/L2 edition 5.1):**

- **Front end.** The channels span ~1598–1606 MHz, too far from 1575.42 MHz for one 2–4 MS/s
  capture, so GLONASS is its own band setting (centre 1602 MHz) and is not mixed with GPS in one
  fix. A capture of `fs` hears the channels whose main lobe fits: `|k·0.5625 MHz| + ~0.25 MHz < fs/2`
  (k = −3…+3 at 4 MS/s; all fourteen need ~8 MS/s). Mix each channel to baseband by `k·562.5 kHz`
  before acquisition; the carrier NCO keeps that offset apart from Doppler, and code-Doppler aiding
  uses that channel's own RF (`1602e6 + k·562.5e3`), not 1575.42 MHz.
- **Code.** 9-stage LFSR, feedback `1 + x⁵ + x⁹` (stage 5 ⊕ stage 9 into stage 1), preloaded to all
  ones, output taken from **stage 7**; the period starts with the group `111111100`.
- **String.** 2 s = 1.7 s of data + 0.3 s **time mark**. The data part is 85 bits at 50 bps; the time
  mark is 30 symbols of 10 ms: `111110001101110101000010010110`. Every data bit goes out as two 10 ms
  halves (the 100 Hz **meander**: bit, then its inverse), after **relative (differential) coding**
  `c_i = b_i ⊕ c_{i−1}`. Bits are numbered 85…1, sent 85 first; bit 85 is always 0 (idle), bits 84–81
  are the string number m, bits 8–1 the check bits. Decode: find the time mark in the 10 ms symbols
  (either polarity), take the 170 symbols before it, pair them, and undo the relative code
  (`b_i = c_i ⊕ c_{i+1}`), which also removes the 180° carrier ambiguity.
- **Hamming (85,77) check.** Data bits b9…b84 take the Hamming positions 3, 5, 6, 7, 9, … (the
  positive integers that are not powers of two); check bit βi (bit i, i = 1…7) is the XOR of the data
  bits whose position has binary digit i−1 set; β8 is the XOR of β1…β7 and all of b9…b84. Accept a
  string when all eight recompute (the ICD also allows single-error correction).
- **Frame.** 15 strings = 30 s; 5 frames = 2.5 min superframe. Strings 1–4 carry the transmitting
  satellite's own ephemeris ("immediate data"), 5–15 the almanac. String m ends (time mark done) at
  `t_k + 2·m` s on the satellite clock, which gives the transmit time like the GPS HOW does.
- **Strings 1–4** (bit ranges; `sm` = sign-magnitude, top bit is the sign, 1 = negative):

| String | Field | Bits | LSB / unit |
|---|---|---|---|
| 1 | t_k: hours, minutes, 30 s flag (frame start, Moscow day) | 76–72, 71–66, 65 | 1 h, 1 min, 30 s |
| 2 | t_b (ephemeris reference time, Moscow day) | 76–70 | 15 min |
| 1/2/3 | x′/y′/z′ velocity (sm) | 64–41 | 2⁻²⁰ km/s |
| 1/2/3 | x″/y″/z″ luni-solar acceleration (sm) | 40–36 | 2⁻³⁰ km/s² |
| 1/2/3 | x/y/z position, PZ-90 (sm) | 35–9 | 2⁻¹¹ km |
| 2 | B_n health | 80–78 | — |
| 3 | γ_n relative frequency offset (sm) | 79–69 | 2⁻⁴⁰ |
| 4 | τ_n clock offset (sm) | 80–59 | 2⁻³⁰ s |
| 4 | n, orbital slot number | 15–11 | 1 |

- **Satellite clock.** GLONASS time = satellite time + τ_n − γ_n·(t − t_b), so the correction added to
  the pseudorange is `c·(−τ_n + γ_n·(t − t_b))`. GLONASS time runs on Moscow time (UTC(SU) + 3 h);
  wrap `t − t_b` into ±43 200 s across midnight.
- **Orbit.** Integrate from t_b to t with 4th-order Runge-Kutta (steps ≤ 60 s; the ephemeris is
  meant for |t − t_b| ≤ 15 min) in the rotating PZ-90 frame, with the broadcast luni-solar
  accelerations held constant:

```
r = |(x,y,z)|,  μ = 398600.4418e9 m³/s²,  a_e = 6378136 m,  J₂ = 1082625.75e-9,  ω = 7.292115e-5 rad/s
ẍ = −μ/r³·x − 3/2·J₂·μ·a_e²/r⁵·x·(1 − 5z²/r²) + ω²·x + 2ω·ẏ + x″
ÿ = −μ/r³·y − 3/2·J₂·μ·a_e²/r⁵·y·(1 − 5z²/r²) + ω²·y − 2ω·ẋ + y″
z̈ = −μ/r³·z − 3/2·J₂·μ·a_e²/r⁵·z·(3 − 5z²/r²) + z″
```

  The ICD's worked example (t_b = 11 700 s, x/y/z = 7003.008789 / −12 206.626953 / 21 280.765625
  km, velocity 0.7835417 / 2.8042530 / 1.3525150 km/s, luni-solar 0 / 1.7e-9 / −5.41e-9 km/s²,
  integrated to 12 300 s) lands on 7523.174819 / −10 506.961965 / 21 999.239413 km; this method
  matches it to ~0.5 m.
- **PZ-90 → WGS-84.** PZ-90.02 → ITRF2000/WGS-84 is a shift only: ΔX = −0.36 m, ΔY = +0.08 m,
  ΔZ = +0.18 m. PZ-90.11 (broadcast since the 2013–14 switch-over) agrees with WGS-84 to a few
  centimetres, so the shift is sub-metre either way.
- **Tracking with the meander.** The sign flips every 10 ms, so bit sync is the §4 histogram over
  10 phases (not 20), and each symbol is 10 ms of prompt I. The FLL discriminator must be the
  two-quadrant form (fold `dot < 0` by negating cross and dot); the four-quadrant atan2 reads each
  flip as a half cycle and biases the loop by 50 Hz. Acquisition must sum at least two 1 ms periods
  non-coherently: a flip inside a single 1 ms period moves the peak to a bin 500 Hz off, which the
  Costas loop then holds as a false lock.

---

### 10.4 SBAS on L1 (EGNOS, WAAS, MSAS, GAGAN, …)

Geostationary satellites on 1575.42 MHz, so the L1 capture already holds them. Written from RTKLIB
`src/sbas.c` and `ionppp` in `src/rtkcmn.c` (BSD-2-Clause; ported, see `THIRD_PARTY.md`) and the
PocketSDR G2 delay table; not from the GPL receivers.

- **Codes:** the C/A construction with G2 delayed per PRN (IS-GPS-200 Table 3-IV delays, PRN
  120–158). The receiver numbers an SBAS satellite PRN − 100 internally (its RINEX number).
- **Search:** after each full pass over the GPS/Galileo PRNs, three SBAS PRNs; at most two SBAS
  satellites tracked. They do not range here and are kept out of the `svs` list and `n_tracked`.
- **Symbols:** 500 symbols/s, two code periods each; the transition histogram over the two
  phases finds the edge. Two Viterbi decoders (G1 171 first, G2 133, no inversion) take the two
  possible pairings; a block counts when its first byte is 0x53, 0x9A or 0xC6 (or all three
  inverted: the Costas 180° ambiguity inverts every bit through the odd-weight generators) and the
  CRC-24Q over the first 226 bits matches the last 24.
- **Messages kept** (bit positions from the start of the 250-bit block): MT1 mask (bits 14–223, IODP
  224); MT2–5 fast corrections (IODP 16, 13 × 12-bit PRC × 0.125 m from bit 18, 13 × 4-bit UDREI
  from 174; UDREI 14/15 drop the satellite); MT0 as MT2 when it carries data; MT24 (IODP 110, block
  112, six PRCs from 14, UDREIs from 86, long-term half at 120); MT25 two long-term halves at 14 and
  120 (velocity code 0: two satellites, 9-bit dx/dy/dz × 0.125 m and 10-bit δaf0 × 2⁻³¹ s; code 1:
  one satellite, 11-bit position, 8-bit velocity × 2⁻¹¹ m/s, 11-bit δaf0, 8-bit δaf1 × 2⁻³⁹ s/s and
  t0 × 16 s), each with its IODE, used only when it matches the LNAV ephemeris; MT18 grid-point masks
  per band (IODI 22) into latitude/longitude by RTKLIB's band tables; MT26 vertical delays (9 bits ×
  0.125 m, GIVEI 4 bits; GIVEI 15 or 0x1FF not used) for 15 points per block.
- **Ages:** fast 30 s and long-term 1800 s (RTKLIB's `MAXSBSAGEF`/`MAXSBSAGEL`); mask and grid 600 s
  (RTKLIB keeps them without an age; 600 s is a shortcut in the code).
- **Applied:** a GPS satellite gets position and clock corrections plus the fast PRC (added to the
  pseudorange) only when both are current; the slant ionosphere comes from the four grid points round
  the 350 km pierce point (bilinear, or a triangle of three), times the obliquity factor; the MOPS
  troposphere (pressure, temperature, water vapour and lapse rates by latitude and season) is taken
  out of every pseudorange, with or without SBAS. Elevations come from a first fix, then the fix is
  solved again. The fix says `"corrections": "SBAS"` with `sbas_prn` and `n_corrected` when at least
  one satellite was corrected, else `"autonomous"`.
- **Snapshot:** `sbas.sats[]` (PRN, provider from the PRN, C/N0, messages by type, satellites with
  current corrections, grid points) and `sbas.source`, the one feeding the fix. The clock panel shows
  one line, e.g. "SBAS: EGNOS PRN 123 · corrections on 7 satellites".
- **Unverified:** no off-air SBAS capture; the G1-first symbol order and the absence of an inverted
  generator follow the standard and are not checked against a real signal. The provider names follow
  the public PRN assignments, which change as GEOs are replaced.

## 11. Suggested parameters (phase-1 GPS defaults)

| Parameter | Default | Note |
|---|---|---|
| Sample rate `fs` | 2.6 MS/s | ≥ 2.5 MS/s; RTL-SDR 2.4 works, 3.2 better |
| Acquisition integration | 1 ms coherent, up to 10× non-coherent | raise for weak signals |
| Doppler search | ±5 kHz, 500 Hz bins | ±10 kHz if ppm unknown |
| Detection threshold γ | 2.5 (peak/second-peak) | tune for false-alarm rate |
| DLL noise bandwidth | 1.5 Hz, ½-chip E/L | carrier-aided |
| PLL noise bandwidth | 25 Hz pull-in → 15 Hz | FLL-assisted during pull-in |
| Correlator spacing | ±0.5 chip | |
| Min C/N0 to track | ~28 dB-Hz | ~35 to acquire |
| Min SVs for fix | 4 | PDOP < 6 |

---

## 12. Views the app shows (house UI: tabs, not pop-ups)

A GNSS tool tab in the main area (waterfall strip above, per the UI rule), with three panels:

1. **Sky plot** — polar plot, azimuth around the circle (0°/N at top), elevation as radius (90° at
   centre, 0° at rim). One marker per tracked SV, labelled with PRN and coloured by constellation.
   Beside or below it, a **C/N0 bar** per SV (dB-Hz), green when used in the fix, grey when tracked
   but not used. Az/el come from the SV ECEF and the current fix via the ENU transform.
2. **Map fix** — the computed position as a marker on the existing map view, with an accuracy circle
   from HDOP. **This is the only panel that shows a location**, and on MCP/CLI it is coarsened per §0.
3. **Clock / time panel** — GPS week + time of week, UTC (GPS time minus current leap seconds; the
   leap-second count `ΔUTC` is in subframe 4 page 18, else use a built-in default), number of SVs
   tracked / used, PDOP/HDOP/VDOP, receiver clock bias and drift, and fix status (no-fix / 2D / 3D).

A **scan / acquire** control lists PRNs with acquired / tracking / used state and their C/N0, matching
the per-decoder "scan" pattern used elsewhere.

---

## 13. Test vectors

Capture into `testdata/` once hardware is available:

- **Code generator** (no hardware): the full 1023-chip ±1 sequence for a few PRNs, checked against the
  published first-10-chip octal values — a pure unit test, include now. Done for PRN 1 only:
  `ca_prn1_first_ten_chips`. The other items below are covered only by synthetic tests, no capture.
- **Acquisition:** a short L1 I/Q capture (active antenna + bias tee) with the expected PRNs, their
  code phases and Dopplers, and the γ metric per PRN.
- **Ephemeris → SV position:** a decoded subframe 1/2/3 set plus a `t`, with the expected ECEF SV
  position and clock correction (cross-check against a published RINEX nav record and a reference
  almanac, which is public data, not GPL code).
- **End-to-end fix:** a ~60 s static capture at a surveyed point, expected lat/lon/height within a few
  metres, and expected DOP. Mark the capture's true position in the test only (not committed to logs).

---

## 14. Open questions / uncertain

1. **RTL-SDR bandwidth margin.** At 2.4 MS/s the C/A main lobe is slightly clipped; acquisition
   sensitivity on a bare RTL-SDR vs a cleaner front end should be measured before promising a fix at
   low C/N0. Flagged as a sensitivity risk, not a correctness one.
   Still open: the app asks for >= 4 MS/s where the device offers it; not measured on air.
2. **Galileo memory codes & BOC side-peaks.** Treating CBOC as BOC(1,1) and relying on memory-code
   tables is the main unknown for phase 3; false lock on the BOC side-peak needs a mitigation
   (bump-jump) that this spec only names.
   Still open: no side-peak check; the codes come from the user's download (the stand-in remains for
   the demo).
3. **GLONASS numerical ephemeris** (Runge-Kutta integration, PZ-90→WGS-84) is the least-certain math
   here. §10.3 now gives the equations, constants and the ICD worked example (matched to ~0.5 m; the
   rest is the size of the luni-solar term). The Hamming bit mapping and the string field positions
   in §10.3 were transcribed from the GLONASS ICD and are checked only against a self-made encoder;
   verify them on a live capture, as for the GPS tables in item 4.
   Still open: `integration_matches_icd_example` confirms the integration; the bit mapping is
   checked only by its own round trip (`string_round_trip_through_symbols_both_polarities`).
4. **Parity and ephemeris scale-factor tables** (§5.1, §6) were transcribed from IS-GPS-200 from
   memory of the standard; the implementer must verify every mask and LSB against the current
   IS-GPS-200 revision and a live capture before trusting a fix. Flagged as the highest-risk detail.
   The first implementation used its own field layout and computed parity over the received
   (inverted) bits, so no real subframe ever decoded. Both now follow IS-GPS-200 (§5, §6 positions).
   Still open: a check against an off-air capture.
5. **Leap seconds / UTC** default needs a source of truth; subframe-4 page 18 gives it but takes
   12.5 min to receive, so ship a built-in current value and update it when decoded.
   Still open: the built-in value (18 s, `ui/gnss.rs`) ships; it is not yet updated from
   subframe 4 page 18.
6. **Parity-table line.** Done: the old plan's protocol catalogue listed GNSS reception as built and
   transmit as never; the plan is now folded into TODO.md and KNOWLEDGE.md.

---

## 15. Sources read

Public standards and open algorithm descriptions only; **no GPL source code was copied**:

- **IS-GPS-200** (GPS L1 C/A signal, Gold-code tap table, LNAV frame/subframe/word layout, parity
  algorithm, ephemeris & clock parameter scale factors, SV position & clock equations) — the
  authoritative public GPS interface control document.
- **Galileo OS SIS ICD** (E1-B/C CBOC, primary/secondary codes, I/NAV, FEC, CRC-24).
- **GLONASS ICD, L1/L2 edition** (L1OF FDMA plan, 511-chip code, meander, PZ-90 ephemeris &
  integration).
- **BeiDou B1I Signal ICD** (B1I code, NH code, D1/D2 nav, Keplerian ephemeris).
- **RTKLIB** `src/sbas.c`, `src/rtkcmn.c` (BSD-2-Clause, ported for §10.4 only: SBAS message layouts,
  scale factors, IGP bands, correction ages, grid interpolation, pierce point, MOPS troposphere) and
  its test log `test/data/rcvraw/gw10_20110121.sbas` (real messages for the tests); PocketSDR
  `python/sdr_code.py` (BSD-2-Clause) for the SBAS G2 delays.
- Standard spread-spectrum and estimation theory: Kaplan & Hegarty, *Understanding GPS/GNSS
  Principles and Applications* (acquisition, DLL/PLL/FLL discriminators, loop-filter coefficients);
  Misra & Enge, *Global Positioning System: Signals, Measurements, and Performance* (pseudorange,
  least-squares PVT, DOP). General textbook material, in the author's own words.
- Algorithms also implemented in GNSS-SDR, GNSS-SDRLIB and RTKLIB (GPL) are described here **from the
  standards above and general knowledge only**; their source was not read or copied for this spec.
