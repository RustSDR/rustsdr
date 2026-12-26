# Spec: DRM (Digital Radio Mondiale) — HF/MW digital broadcast receiver

> **Not DMR.** DRM is the HF/MW/LF digital *broadcast* standard (COFDM, one transmitter →
> many listeners). DMR is a two-way land-mobile voice protocol with AMBE. This spec is DRM.

- **Spec author:** a spec author, from the public ETSI standard and public descriptions
  only. Because every source is a published specification or encyclopaedic description (no receiver
  source code was read), the same author may implement it. **No GPL receiver source was consulted**
  (Dream, dream/drm, drm-mono-toolkit, gr-drm, csdr, welle.io, SDRangel/`drmdemod`, … — none read).
- **Sources:**
  - ETSI ES 201 980 V4.1.2 (2017-04), *Digital Radio Mondiale (DRM); System Specification* — the
    normative source. Clauses used: §5 (source coding / audio super frame), §6 (FAC, SDC, MSC
    multiplex, text message), §7 (channel coding: MLC, convolutional component code, puncturing,
    interleaving, QAM mapping), §8 (OFDM: robustness modes, spectrum occupancy, carrier tables,
    pilot cells). Facts (constants, polynomials, tables) extracted; nothing copied as code.
  - Wikipedia "Digital Radio Mondiale" — cross-check of the robustness-mode and spectrum-occupancy
    tables and the codec history (xHE-AAC replacing CELP/HVXC). Background only.
  - faad2 2.11.4 public API (`neaacdec.h`) — how DRM AAC audio units are handed to a decoder
    (already in the tree for DAB+, see `docs/specs/dab.md`).
  - xHE-AAC: ETSI ES 201 980 V4.3.1 §5.3.1 (audio super frame, audio frame, transport
    with delayed frame borders) and §5.3.2 (xHEAACStaticConfig, Tables 4–8C); the UsacConfig()
    syntax as libxaac (Apache-2.0, vendored in `adapters/aac/libxaac`) parses it
    (`ixheaacd_init_config.c`); the super frame parser follows SDRangel `drmaudioframing.cpp`.
- **Front end:** DRM30 is below 30 MHz (LF/MW/HF). An RTL-SDR reaches it only through the
  **direct-sampling** setting (Q-branch, or the Blog V4's built-in upconverter) or an external
  upconverter — the same path added for the HF digimodes. See `docs/specs/rtlsdr.md` §direct
  sampling. DRM+ (mode E, 100 kHz, VHF bands I–III) uses the normal tuner but is **out of scope
  here** (noted where parameters differ). Receiver works on a 12 kHz (or 48 kHz → ÷4) IQ baseband.

## Implementation status
- **Implemented in:** `plugins/channels/drm` (`modes.rs`, `ofdm.rs`, `fec.rs`, `frame.rs`, `lib.rs`); AAC/HE-AAC through `adapters/aac` (faad2), xHE-AAC through `adapters/aac` (libxaac). Input from 12 kHz up to 2.4 MS/s, resampled to 12 kHz.
- **Shared code:** the SDC CRC-16 is `crates/sdr-dsp/src/crc.rs`. The rate-1/6 Viterbi stays DRM's own in `fec.rs`; the K = 7 r = 1/2 decoder in `crates/sdr-dsp/src/viterbi.rs` is not used.
- **Done:** modes A–D with the exact Tu/Tg/Ns of Table 2.1 (§2) and every spectrum occupancy 0–5; the ES 201 980 cell tables (frequency, time and gain references, FAC cell positions, SDC and MSC cells, MSC capacity Tables 41–45); strong steady tones notched before the guard correlation; guard-correlation timing, mode detection and fractional frequency offset, integer offset from the frequency references, frame start from the time references (§2.4); timing and frequency tracking; channel estimate from the gain references (§3.2); the standard 4/16/64-QAM mapping (§3.3); multilevel coding with iterated decoding, Tables 13/14 puncturing, bit interleaving, 400 ms and 2 s cell interleaving, energy dispersal (§4); FAC with CRC-8, SDC entities 0, 1, 9 and 12 with CRC-16, equal and unequal MSC protection (§5); AAC super frame (frame borders, CRC bytes, higher-protected part) → faad2 in DRM mode (§6.1); the text message application (`frame::TextMessage`: segments after the 0xFF marker, header flags, CRC-16, up to 8 segments, toggle and clear command) in the `drm_station` `text` field (§6.5); xHE-AAC: the SDC static config rewritten as an AudioSpecificConfig with a UsacConfig (`frame::xhe_asc`), the super frame split into audio frames with their CRC-16, borders running on into the next super frame and delayed borders 0xFFE/0xFFF (`frame::XheFramer`), libxaac decoding (§6.1, §6.2); MER/SNR and lock states in `drm_status` (§7).
- **Ported code:** the cell tables and coding layouts follow SDRangel `modemdrm` (GPL-3.0-or-later, see THIRD_PARTY.md); the synthetic transmitter uses the same tables, so the round-trip tests check the real layout.
- **Not implemented:** hierarchical 64-QAM (MSC modes 1 and 2), AFS, CA, reconfiguration, xHE-AAC loudness metadata, CELP/HVXC, Journaline, mode E.
- **Tests:** `tests.rs`: `fac_crc8_round_trip`, `sdc_crc16_round_trip`, `super_frame_round_trip`, `viterbi_decodes_punctured_blocks`, `fac_fills_its_cells`, `grid_matches_capacity_tables`, `mlc_round_trip`, `interleaver_is_a_permutation`, `ofdm_sync_mode_b`, `ofdm_all_modes`, `ofdm_with_offset_and_noise`, `ofdm_with_strong_tone`, `xhe_aac_config_from_sdc`, `xhe_super_frames_split_into_audio_frames`, `text_message_segments`, `plugin_decodes_resampled` (with a two-segment text message), `conformance`; `real_drm_recording` (ignored) runs a recording from `RUSTSDR_DRM_FILE`, `real_xhe_aac_recording` (ignored) the FM Gold recording of §8 from `RUSTSDR_DRM_XHE_FILE`; `adapters/aac`: `libxaac_accepts_a_drm_configuration`.
- **Shared code:** the SDC CRC-16 is `crates/sdr-dsp/src/crc.rs`. The rate-1/6 Viterbi stays DRM's own in `fec.rs`; the K = 7 r = 1/2 decoder in `crates/sdr-dsp/src/viterbi.rs` is not used.
- **`shortcut:` limits in the code:**
  - `lib.rs`: CELP/HVXC not implemented.
  - `frame.rs`: the xHE-AAC loudness extension (UsacConfigExtensionDrm) is dropped from the AudioSpecificConfig.
  - `ofdm.rs`: the channel estimate interpolates linearly in time, then in frequency (no 2-D Wiener filter); hierarchical 64-QAM not decoded.

---

## 1. Signal chain overview

```
IQ (HF, direct-sampling) → resample/mix to 12 kHz complex baseband
  → time sync (guard-interval correlation) → coarse/fine freq sync (pilots)
  → remove guard, FFT per symbol → cell demap (pilots vs data)
  → channel estimation + equalisation (scattered/continual pilots)
  → QAM soft-demap (metrics) → de-interleave → MLC/Viterbi decode
  → FAC (params) + SDC (config/labels/AFS) + MSC (service streams)
  → audio super frame → xHE-AAC/AAC decoder → PCM 48 kHz
```

The decoder must first lock FAC (self-describing: it names the robustness mode is already known
from sync, plus spectrum occupancy, interleaver depth, MSC/SDC modes, number of services). FAC
then unlocks SDC decoding, which unlocks the MSC multiplex layout.

---

## 2. OFDM signal and robustness modes (§8)

Elementary time period **T = 83⅓ µs = 1/12000 s** (base sample rate 12 kHz). All symbol times are
multiples of T. A symbol = useful part (Tu, FFT window) + guard interval (Tg, cyclic prefix of Tu's
tail). Carrier spacing = 1/Tu. Transmission frame Tf = **400 ms**; a **transmission super frame = 3
frames = 1200 ms** (the first OFDM symbols of each super frame carry the SDC).

### Table 2.1 — OFDM symbol parameters (ES 201 980 Tables 2 / 47)

| Mode | Tu (ms) | FFT size (Tu/T) | Tg (ms) | Tg size | Ts = Tu+Tg (ms) | Carrier spacing 1/Tu | Symbols/frame Ns | Typical channel |
|---|---|---|---|---|---|---|---|---|
| A | 24    | 288 | 2.66 | 32 | 26.66 | 41 2/3 Hz  | 15 | ground wave, little multipath/Doppler (local/MW) |
| B | 21.33 | 256 | 5.33 | 64 | 26.66 | 46 7/8 Hz  | 15 | sky wave, time/freq dispersive (the common HF mode) |
| C | 14.66 | 176 | 5.33 | 64 | 20.00 | 68 2/11 Hz | 20 | long-distance sky wave, higher Doppler |
| D | 9.33  | 112 | 7.33 | 88 | 16.66 | 107 1/7 Hz | 24 | adverse long-distance (large delay + Doppler); lowest bit rate |
| *(E = DRM+)* | 2.25 | 27 | 0.25 | 3 | 2.5 | 444 4/9 Hz | 40 | VHF 100 kHz — out of scope |

FFT size = number of time-domain samples in the useful part at 12 kHz; use a complex FFT of that
exact length (288/256/176/112). Guard length = Tg·12000. Each mode's Ns symbols × Ts ≈ 400 ms.

### Table 2.2 — Spectrum occupancy (SO) → nominal bandwidth (ES 201 980 Table 48, RM flag 0)

| SO code | 0 | 1 | 2 | 3 | 4 | 5 |
|---|---|---|---|---|---|---|
| Bandwidth | 4.5 kHz | 5 kHz | 9 kHz | 10 kHz | 18 kHz | 20 kHz |

The FAC carrier group always sits **to the right (higher f)** of the reference frequency fR (an
integer multiple of 1 kHz). SO is read from the FAC (§4).

### Table 2.3 — Active carrier range Kmin…Kmax per mode and SO (ES 201 980 Table 49)

| Mode | SO0 | SO1 | SO2 | SO3 | SO4 | SO5 |
|---|---|---|---|---|---|---|
| A | 2…102 | 2…114 | −102…102 | −114…114 | −98…314 | −110…350 |
| B | 1…91  | 1…103 | −91…91  | −103…103 | −87…279 | −99…311 |
| C | — | — | — | −69…69 | — | −67…213 |
| D | — | — | — | −44…44 | — | −43…135 |

k=0 is DC (reference frequency). Unused carriers (ES 201 980 Table 50): mode A removes
k ∈ {−1,0,1}; modes B and C remove k ∈ {0}; mode D removes k ∈ {0}. Carriers outside Kmin…Kmax
are not transmitted. Number of active carriers K ≈ Kmax−Kmin (minus unused).

### 2.4 Time/frequency synchronisation

1. **Symbol timing — guard correlation.** The guard interval is a copy of the useful part's tail,
   so the complex correlation r(n) = Σ_{m=0..Tg−1} x(n+m)·conj(x(n+m+Tu)) peaks once per symbol
   (window length Ts). The peak position gives the FFT window start; |r| gives a metric, arg(r)
   gives a fractional-carrier frequency estimate (Δf = −arg(r)/(2π·Tu)). This also identifies the
   robustness mode: try all four (Tu,Tg) hypotheses, the correct one gives a stable periodic peak.
   A steady tone (an AM carrier, a spur) correlates at every lag and hides that peak, so the
   receiver first finds tones in an averaged power spectrum (a bin 15 dB above the median on both
   sides of it) and removes each with a one-pole complex notch filter.
2. **Coarse frequency** from the guard-correlation phase (±½ carrier spacing) and from locating the
   known frequency-pilot carriers in the FFT (their indices are mode/SO-dependent; large captures
   are shifted until pilots land on expected bins).
3. **Fine frequency / sample-clock** tracked continuously from the continual pilots' phase slope
   across symbols; residual sampling-rate error shows as a phase ramp vs carrier index.

Reference (frequency) pilots are known cells at fixed positions used for the initial acquisition;
the gain reference (scattered) pilots are used for channel estimation (§3).

---

## 3. Channel estimation, equalisation and cell demap (§8.4, §7)

### 3.1 Pilots
- **Gain reference (scattered) pilots:** cells of known amplitude (boosted) and phase, placed on a
  diagonal time/frequency lattice so that over a few symbols every carrier is sampled. Pattern:
  within a symbol they repeat every `x` carriers and shift by `y` carriers each symbol (mode-
  dependent: carrier k = k0 + x·(s mod y) + x·y·p, with (x, y, k0) = A (4, 5, 2), B (2, 3, 1),
  C (2, 2, 1), D (1, 3, 1); the outermost gain cells are boosted to amplitude 2. These give the raw channel samples
  H(k,s) = received/known.
- **Frequency reference pilots:** three fixed carriers (near 750/2250/3000 Hz offsets) with known
  phase; for AFC/acquisition, not for equalisation.
- **Time reference cells & boosted-MSC cells:** fixed cells in the first symbol of a frame used for
  frame synchronisation and to resolve the super-frame/AFS boundary.

### 3.2 Channel estimation / equalisation
From the scattered-pilot samples, interpolate H(k,s) over the full time-frequency grid:
Wiener/linear interpolation in frequency then in time (or 2-D). Equalise each data cell:
Ĉ(k,s) = Y(k,s) / Ĥ(k,s). Also estimate the noise/interference variance σ²(k,s) per cell — needed
to weight the soft metrics (DRM channels are frequency-selective, so per-cell SNR matters).

### 3.3 QAM cell demapping and metrics
Data cells carry **4-QAM, 16-QAM or 64-QAM** (Gray-mapped; see ES 201 980 §7.5 constellation
tables). For soft-decision decoding produce, per coded bit, a log-likelihood metric. With the MLC
scheme (§4) the bits of one cell belong to different protection levels, so the demapper outputs
soft bits **per level**, each scaled by Ĥ and σ² (approximate max-log LLR = distance to nearest
0-subset minus nearest 1-subset, divided by σ²). Hierarchical modulation (HMsym/HMmix) splits the
constellation into a very-strongly-protected (VSPP) part plus the standard part — only needed if
the station uses it; most do not (flag **optional**, §9).

---

## 4. Channel coding — MLC, convolutional code, interleaving (§7)

### 4.1 Multilevel coding (MLC)
DRM protects the MSC (and SDC) with **multilevel coding**: the QAM constellation is partitioned into
levels, and each level is protected by its own punctured convolutional component code, then the
levels are recombined by the QAM mapper. 16-QAM uses 2 levels, 64-QAM uses 3 levels (SM, standard
mapping). "Protection classes" / unequal error protection (UEP) select the per-level code rates so
a higher-protected and a lower-protected part can coexist in one stream. The receiver mirrors this:
soft-demap per level → per-level Viterbi → reassemble the information bits.

### 4.2 Convolutional component code (ES 201 980 §7.3.2) — **verbatim-safe facts**
- Mother code **rate 1/6**, **constraint length 7** (6-bit shift register, memory 6).
- From input bit a_i the 6 output bits are (⊕ = XOR):
  - b0 = a_i ⊕ a_{i−2} ⊕ a_{i−3} ⊕ a_{i−5} ⊕ a_{i−6}
  - b1 = a_i ⊕ a_{i−1} ⊕ a_{i−2} ⊕ a_{i−3} ⊕ a_{i−6}
  - b2 = a_i ⊕ a_{i−1} ⊕ a_{i−4} ⊕ a_{i−6}
  - b3 = a_i ⊕ a_{i−2} ⊕ a_{i−3} ⊕ a_{i−5} ⊕ a_{i−6}
  - b4 = a_i ⊕ a_{i−1} ⊕ a_{i−2} ⊕ a_{i−3} ⊕ a_{i−6}
  - b5 = a_i ⊕ a_{i−1} ⊕ a_{i−4} ⊕ a_{i−6}
- Octal generator polynomials: **133, 171, 145, 133, 171, 145** (b0…b5). (b0=b3, b1=b4, b2=b5 — the
  six taps are three distinct polynomials used twice; a Viterbi decoder treats all six as outputs.)
- Encoder starts and ends in the all-zero state; the final 6 input positions are the known zero tail.
- **Decoding:** soft-input Viterbi, 64 states, 6 output bits/branch, with the branch metric built
  from the per-level LLRs. Account for puncturing by inserting zero-confidence (erasure) metrics at
  punctured positions before the trellis.

### 4.3 Puncturing (§7.3)
Higher rates come from puncturing the rate-1/6 mother code (ES 201 980 Table 13 puncturing
patterns; tail bits use the separate Table 14 patterns). The FAC punctures
all bits with a fixed pattern; MSC/SDC puncture the information part per the chosen protection level
and puncture the 36 tail bits per Table 14. The receiver must insert erasures at exactly these
positions — the pattern is selected by the code-rate index read from the FAC/SDC (MSC) and SDC
mode (SDC), so decode FAC first.

### 4.4 Interleaving
- **Bit interleaving** within each coded block spreads burst errors before the trellis.
- **Cell (time) interleaving** across OFDM symbols: depth is signalled by the FAC **interleaver
  depth flag** — `0` = **2 s (long interleaving)**, `1` = **400 ms (short interleaving)**. Long
  interleaving costs tune-in latency but survives deep fades; the receiver needs a matching
  de-interleaver buffer (2 s of MSC cells). Use ES 201 980 §7.6 for the exact permutation.

---

## 5. FAC, SDC, MSC (§6)

### 5.1 FAC — Fast Access Channel (§6.3)
Always **4-QAM**, highest protection, decodable without any prior config. Carries, per block
(channel parameters + service parameters + CRC): Base/Enhancement flag (1b), Identity (2b, marks
first/intermediate/last FAC block of the super frame and whether the SDC AFS index is valid),
RM flag (1b: 0 = modes A–D, 1 = mode E), **Spectrum occupancy (3b)**, Audio/Data **Interleaver
depth flag (1b)**, **MSC mode**, **SDC mode**, **Number of services (4b)**, reconfiguration index,
Toggle flag, plus per-service: service id, short id, audio/data flag, CA flag. Protected by an
**8-bit CRC** over the channel+service parameters (ES 201 980 §6.3). The receiver validates the CRC
to confirm lock; on success all layout parameters for SDC and MSC are known.

### 5.2 SDC — Service Description Channel (§6.4)
**4-QAM or 16-QAM** (SDC mode from FAC). Carried in the first OFDM symbols of each transmission
super frame (so it refreshes every 1.2 s). Protected by a **16-bit CRC**, generator
**G16(x) = x¹⁶ + x¹² + x⁵ + 1**. Body is a sequence of **data entities** (type in a 4-bit tag):

| Type | Content |
|---|---|
| 0 | Multiplex description — stream lengths and protection levels (MSC layout) |
| 1 | Label — service name text (UTF-8/Latin) |
| 2 | Conditional-access parameters |
| 3,4,7,11,13 | Alternative Frequency Signalling (AFS): other frequencies/networks/schedules/regions carrying the same or linked services |
| 5 | Application information (e.g. Journaline, data apps) |
| 6 | Announcement support/switching |
| 8 | Time and date |
| 9 | Audio information — codec config per audio service |
| 10 | FAC channel parameters |
| 12 | Language and country |
| 14 | Packet-stream FEC parameters |
| 15 | Extension (ext 0 = service linking) |

The receiver needs at minimum type 0 (MSC multiplex layout), type 9 (audio config), type 1 (label).
AFS (types 3/4/7/11/13), time (8), language/country (12) feed the station-info panel.

### 5.3 MSC — Main Service Channel (§6.2)
Carries the service streams (audio + data). **16-QAM or 64-QAM** (MSC mode from FAC), SM or
hierarchical. The MSC is a sequence of **multiplex frames** (one logical frame per stream per 400 ms
frame, higher- and lower-protected parts concatenated per the Table-0 protection description); with
hierarchical modulation a parallel sequence of **hierarchical frames** carries the VSPP stream.
After de-interleave + MLC/Viterbi, split the decoded multiplex frame into the streams named by SDC
type 0; each audio service's stream is the audio super frame (§6).

---

## 6. Audio — super frame and codecs (§5)

### 6.1 Audio super frame framing
Audio is carried as **audio super frames of constant length, one per 400 ms DRM logical frame**
(modes A–D). "Constant length" is what lets the receiver find frames without extra sync — it reads
the super-frame header, then the per-frame boundaries from it.
- **xHE-AAC (USAC):** the super frame has a fixed byte size but a *variable* number of audio frames,
  and audio frames may span super frames; a slightly adjusted header (vs AAC) records this. The
  xHE-AAC bit-rate granularity is 20 bit/s (modes A–D). UEP is **not** used with xHE-AAC.
- **AAC (legacy):** **5 or 10 audio frames per super frame** (transform length 960 → 80 ms or 40 ms
  per frame at 12 kHz or 24 kHz core rate → 5×80 = 10×40 = 400 ms). A super-frame header gives each
  frame's length and the higher/lower-protected split for UEP. SBR (and PS) may add high-band /
  stereo on top; MPS (MPEG Surround) optionally adds multichannel.

Pipeline: parse the super-frame header → slice out each audio frame (access unit) → hand each access
unit, plus the decoder config from **SDC type 9** (sampling rate, SBR/PS flags, mono/stereo), to the
audio decoder → receive 48 kHz PCM. On a corrupt frame (CRC/Viterbi failure) invoke the codec's
error-concealment / frame-loss path rather than stalling.

### 6.2 Codecs to support
- **xHE-AAC** — the current DRM audio codec (MPEG-D USAC subset). **Required** for modern DRM. This
  is the hard part (§9): faad2 decodes AAC/HE-AAC but **not** full xHE-AAC/USAC; a USAC-capable
  decoder is needed (e.g. a libxHE-AAC / USAC build, or an FDK-family decoder with USAC).
- **AAC / HE-AAC (AAC+SBR+PS)** — legacy but still broadcast; decodable with **faad2**, already in
  the tree for DAB+ (`docs/specs/dab.md`). **Support this.**
- **CELP, HVXC** (speech-only) — deprecated and removed when xHE-AAC was adopted; effectively absent
  on air. **Optional / skip** unless a decoder is handed historical recordings.

### 6.3 Codec note
> xHE-AAC (MPEG-D USAC), AAC, HE-AAC and SBR are decoded in software, as for the AMBE voice codecs
> (`docs/specs/ambe.md` §14) and for DAB+ AAC via faad2 (`docs/specs/dab.md`). The decoder is used for
> reception only (see `PURPOSE.md`), never for transmission.

---

## 7. Views the app shows

- **Station-info / text panel:** service label (SDC type 1), country/language (type 12), service
  list and type (audio/data, from FAC + SDC type 0/9), AFS alternative frequencies (types
  3/4/7/11/13), the **text message** application (running-text, ES 201 980 §6.5), and **Journaline**
  (SDC type 5 application) **if time allows** — flag optional.
- **Constellation / MER / SNR readout:** scatter plot of equalised data cells per QAM order; MER
  (modulation error ratio) = 10·log10(Σ|ideal|² / Σ|error|²) over the cells; SNR from the pilot-
  based σ² estimate (§3.2). Show FAC-lock / SDC-lock / audio-lock state and the detected robustness
  mode + spectrum occupancy.
- **Audio out:** 48 kHz PCM to the existing audio sink. Follows the UI convention
  (`ui-tabs-not-popups`): a DRM tab in the main area with the waterfall strip.

---

## 8. Test vectors
Real recordings: Dream's on-air samples (SourceForge project "drm", `samples/DRM sample
recordings`), 48 kHz real audio IF with DRM centred on 12 kHz. Their license is not stated, so they
are not in the repository; `real_drm_recording` reads one from `RUSTSDR_DRM_FILE` (a WAV; convert
the FLAC first). Results:

| Recording | Mode, SO, MSC | Station | FAC / SDC / MSC frames | AAC frames |
|---|---|---|---|---|
| RTL_ModeB_10kHz (40.8 s) | B, 3, 64-QAM | RTL DRM | 100 / 33 / 92 | 920 |
| Deutschlandradio_ModeA_10kHz (36.6 s) | A, 2, 64-QAM UEP | DeutschlandRadio | 90 / 30 / 86 | 855 |
| DW_ModeB_10kHz (44.1 s) | B, 3, 64-QAM UEP | DW DRM | 108 / 36 / 101 | 1010 |
| VoiceOfRussia_ModeB_10kHz (62.2 s) | B, 3, 64-QAM | Voice of Russia | 153 / 51 / 146 | 1460 |
| BouquetFlevoNL_ModeB_10kHz_14kbps (39.5 s) | B, 3, 16-QAM, 400 ms | Bouquet Flevo NL | 97 / 32 / 96 | 960 |
| RNWB_ModeC_10kHz (57.2 s) | C, 3, 16-QAM | RNWB | 141 / 47 / 134 | 670 |
| ProjectQoSAM_ModeC_10kHz (54.3 s) | C, 3, 16-QAM | Project QoSAM | 134 / 44 / 128 | 640 |
| FMGold_xHE_ModeB_9khz (64.7 s) | A, 2, 16-QAM | FM Gold (xHE-AAC 32 kHz stereo, 4:1 SBR, MPS212) | 152 / 51 / 143 | 446 xHE-AAC frames (libxaac) |
| RTLwithSlideshow_ModeB_10kHz (170 s) | B, 3, 64-QAM UEP | RTL DRM + RTL Data | 423 / 140 / 419 | 2697 |
| DWwithJournaline_ModeB_10kHz (114 s) | B, 3, 64-QAM UEP | DW DRM | 283 / 94 / 278 | 2730 |
| cvc_bws (434 s) | A, 3 | CVC + DRM Service B | 1062 / 331 / 1038 | 2759 (weak, MER 9 dB) |
| R_Nigeria_Mode_C_10kHz_flipped_spectrum (64 s), IF −8650 | C, 3, 16-QAM | Voice Of Nigeria | 155 / 46 / 142 | 702 |
| DreamWebcamApp_ModeA_10kHz (54 s) | A, 3, 64-QAM UEP | Dream WebCam App (data only) | 133 / 44 / 128 | — |
| vtc_mot (127 s) | A, 3, 16-QAM | VTC Sea Trial (data only) | 309 / 103 / 295 | — |
| BBCWS648 (60 s) | no DRM in it | — | 0 / 0 / 0 | 0 |
| Dream_crash (747 s) | no DRM in it | — | 0 / 0 / 0 | 0 |

The receiver now notches strong steady tones before the guard correlation, so a carrier no longer
correlates at every lag (before, any mode scored 0.9 on these two and the pick changed from part to
part). With the carriers notched, neither recording shows a guard-correlation peak in any mode, and
the spectrograms show why: BBCWS648 is an AM speech broadcast (mirrored sidebands round a carrier at
the centre), Dream_crash an AM music signal whose carrier sits at the top of a 5 kHz passband. No
DRM signal was found in either. No mode D recording was tried.

## 9. Open questions / flagged uncertain or optional
1. **xHE-AAC decoder** (hardest): faad2 does not cover USAC. Need to pick/port a USAC-capable
   software decoder and wire the DRM audio-super-frame header + SDC type-9 config to it. Error
   concealment paths (FD/TCX vs ACELP) add work. **Highest risk.**
   **Resolved:** libxaac (Apache-2.0, C, built like faad2) decodes xHE-AAC; the SDC static config
   becomes an AudioSpecificConfig and the super frame is parsed per §5.3.1. FM Gold plays from
   start to end (`real_xhe_aac_recording`). Lost frames are silence, not libxaac's concealment.
2. **Exact pilot lattices and QAM/puncturing tables** (ES 201 980 §7.5/§7.6/§8.4): transcribed as
   described here but the full per-mode numeric tables must be copied from the standard before
   implementation; this spec gives structure, not every table cell.
   **Resolved:** `modes.rs` and `fec.rs` hold the real tables, checked on the recordings in §8.
3. **Hierarchical modulation (HMsym/HMmix, VSPP)** — rarely used on air. **Optional**; ship SM first.
   Still open: only SM is implemented (`ofdm.rs` `shortcut:`).
4. **Journaline, EPG, Slideshow (MOT), and other data applications** — **optional**, after audio +
   station text work. Still open: none implemented.
5. **CELP/HVXC legacy speech codecs** — **optional/skip** (deprecated, effectively off-air).
   **Resolved:** skipped; SDC codecs are AAC, HE-AAC and xHE-AAC only (`frame.rs` `Codec`), noted in
   the `lib.rs` `shortcut:`.
6. **DRM+ (mode E, VHF 100 kHz)** — out of scope; parameters noted but not implemented.
   **Resolved:** `modes.rs` `Mode` has A–D only.
