# Spec: drone-link classifier and FPV channel table

- **Spec author:** the implementer too (every input below is a public document or general
  textbook knowledge, so no separate spec author was needed). No source code of any drone-detection
  or FPV project was read (fpv-sdr, fpv-viewer-rs, RF-Drone-Detection, ExpressLRS firmware,
  gnuradio modules).
- **Sources:**
  - Oscar Liang, "5.8GHz FPV Channels & Frequency Chart (Analogue & Digital)",
    https://oscarliang.com/fpv-channels/: bands A, B, E, F, R, L and channel
    widths (analog ~30 MHz, DJI/Avatar 20/40 MHz, HDZero 27 MHz).
  - Oscar Liang, "Guide: 1.2GHz–1.3GHz FPV Video System", https://oscarliang.com/1-2ghz-fpv-guide/: the 13 1.2/1.3 GHz channels.
  - ExpressLRS docs, "Signal Health" (https://www.expresslrs.org/info/signal-health/): packet
    rates (25–1000 Hz), LoRa / FLRC / FSK modes on 900 MHz and 2.4 GHz.
  - Semtech SX127x and SX128x datasheets (public): LoRa bandwidths 125/250/500 kHz and
    203.125/406.25/812.5/1625 kHz, spreading factors 5–12, symbol time 2^SF / BW.
  - IEEE 802.11 OFDM PHY (as summarised in public tutorials / Wikipedia "IEEE 802.11a-1999"):
    20 MHz channel, 64-point FFT, 3.2 µs useful symbol, 0.8 µs guard interval.
  - ITU-R BT.1700 / Wikipedia "PAL", "NTSC": line period 64 µs (15.625 kHz) and 63.556 µs
    (15.734 kHz).
  - Cyclostationary / cyclic-prefix OFDM detection: the autocorrelation peak at the useful symbol
    time (e.g. Nguyen et al. 2018, drone detection with OFDM cyclostationarity at 2.4 GHz, as
    summarised in KNOWLEDGE.md § Design decisions and history, Round 7).

## Implementation status
- **Implemented in:** `crates/sdr-session/src/classify.rs` (labels, dwell mode, snippet, hop
  pattern across sweeps in `Links`), `crates/sdr-session/src/fpv.rs` (FPV channel table and band
  scan); used by the activity monitor (`crates/sdr-session/src/activity.rs`,
  `crates/sdr-server/src/activity.rs`) and the room sweep. Demo links in `plugins/devices/demo`.
- **Done:** all of Behaviour: the five labels in the stated order, dwell mode with its
  refinements (+0.2 / −0.15 / +0.1), the snippet, and the full FPV table (bands R, A, B, E, F, L
  and the 13 1.2/1.3 GHz channels).
- **Not implemented:** 802.11 short-training-field detection (see open questions).
- **Tests:** `lora_chirps`, `analog_fpv_video_pal_and_ntsc`, `ofdm_video_link`, `wifi_20_mhz`,
  `fhss_bursts_on_several_channels`, `dwell_times_hops_and_packets`,
  `noise_and_a_steady_carrier_are_unknown`, `hop_pattern_counts_distinct_neighbours`
  (`classify.rs`); `table_has_every_band_and_known_channels` (`fpv.rs`); `drone_links_are_labelled`,
  `dwell_times_the_demo_control_links`, `fpv_scan_finds_the_demo_carriers`
  (`plugins/devices/demo/src/tests.rs`).
- **Deviations from this spec:** none known.
- **`shortcut:` limits in the code:** none.
- **Related, not part of this spec:** the "LoRa control link" label only says a chirp was seen;
  it decodes nothing. LoRa frames are decoded by `plugins/channels/lora` (Meshtastic, MeshCore).
  That plugin decrypts only with keys the user entered (no built-in default keys are tried),
  labels nodes per session, rounds positions to 1 km, and shows only the length of a
  Meshtastic/MeshCore frame, never its raw payload hex.

## Behaviour

### Labels (hints with a confidence, never verdicts)
| Label | Evidence |
|---|---|
| LoRa control link (ELRS/Crossfire-like) | dechirping with a standard BW/SF turns the snippet into a tone, and the mirror (conjugate) dechirp does not |
| analog FPV video | FM-demodulated signal correlates one TV line apart (64 or 63.556 µs) more than half a line either side |
| Wi-Fi | cyclic-prefix peak at 3.2 µs (±0.3 µs), signal ≥ 1 MHz wide |
| OFDM video/data link (DJI/Wi-Fi-like) | cyclic-prefix peak at any other lag, signal ≥ 1 MHz wide; or 8–45 MHz wide and flat when the sample rate is too low to see the prefix |
| FHSS control link (ELRS/FrSky-like) | narrow (< 2 MHz) and either bursts on two or more frequencies inside the snippet, or ≥ 4 other narrow signals of about the same width within 40 MHz during the last 10 s with a duty cycle below 60 % |
| unknown | none of the above |

Order of the checks: LoRa, analog video, OFDM/Wi-Fi, FHSS, unknown.

### Dwell mode (optional, 100–500 ms)
After labelling a signal narrower than 2 MHz, stay on its centre and time the bursts (20 µs blocks
6 dB above the snippet's noise floor, runs of two blocks or more, centre frequency from the mean
phase step): packets/s = bursts per second; hops/s = bursts on another frequency (≥ 150 kHz away)
than the burst before, per second; channels = distinct burst frequencies. Only the radio's span is
seen, so a wide hopper's rates are the share that lands in it. Refinement: ≥ 3 channels and
≥ 20 hops/s make an unknown or FHSS hint FHSS (+0.2); an FHSS hint with no hop loses 0.15; a LoRa
hint at 4–1000 packets/s on one frequency gains 0.1 (ExpressLRS packet rates are 25–1000 Hz).

### Snippet
About 25 ms of IQ at the radio's rate (a power of two, 16 Ki–512 Ki samples) taken at the signal's
centre after 10 ms of settling. Bursts are measured over the whole span; chirp, line and
cyclic-prefix tests only inside ±0.6 × the swept width (brick-wall FFT mask).

### FPV channel table (MHz)
| Band | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 |
|---|---|---|---|---|---|---|---|---|
| R | 5658 | 5695 | 5732 | 5769 | 5806 | 5843 | 5880 | 5917 |
| A | 5865 | 5845 | 5825 | 5805 | 5785 | 5765 | 5745 | 5725 |
| B | 5733 | 5752 | 5771 | 5790 | 5809 | 5828 | 5847 | 5866 |
| E | 5705 | 5685 | 5665 | 5645 | 5885 | 5905 | 5925 | 5945 |
| F | 5740 | 5760 | 5780 | 5800 | 5820 | 5840 | 5860 | 5880 |
| L | 5333 | 5373 | 5413 | 5453 | 5493 | 5533 | 5573 | 5613 |

1.2/1.3 GHz: 1010, 1040, 1080, 1100, 1120, 1140, 1160, 1200, 1240, 1258, 1280, 1320, 1360. The
chart notes that only some are legal (US: 1258/1280 with a licence) and many are illegal in many
countries; RustSDR only receives.

## Test vectors
Synthetic only (unit tests in `crates/sdr-session/src/classify.rs`, demo-radio tests in
`plugins/devices/demo/src/tests.rs`). Not yet checked against off-air recordings of real links.

## Open questions
- 802.11 short-training-field (0.8 µs) detection is not built; Wi-Fi is recognised by its 3.2 µs
  cyclic prefix only, which needs ≥ ~10 MS/s.
- Thresholds are tuned on synthetic signals and the demo radio; they need real HackRF recordings.
