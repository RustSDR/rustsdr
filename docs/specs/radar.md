# Passive radar and coherent receivers: notes

Clean room: written from public documentation, papers and textbooks only. No source code of blah2,
RTL-Passive-Radar, krakensdr_pr, heimdall_daq_fw, Multi-RTL or GNU Radio modules was read.

Credit: sync-then-retune approach as described for Multi-RTL by Piotr Krysik.

## Implementation status
- **Implemented in:** `plugins/devices/coherent/src/` (`lib.rs`, `align.rs`, `synth.rs`); `crates/sdr-radar/src/`
  (`eca.rs`, `caf.rs`, `cfar.rs`, `track.rs`, `geometry.rs`, `pipeline.rs`, `recording.rs`, `render.rs`, `iq.rs`);
  CLI `crates/sdr-server/src/radar.rs`; app view `crates/sdr-app/src/ui/radar.rs`.
- **Done:** coherent and synchronised modes, alignment, resync after a stall; ECA, NLMS, batch CAF, CA-CFAR,
  α-β tracker, bistatic geometry and ADS-B truth; I/Q balance of both channels (`iq::balance`) before clutter removal; cf32 recording with JSON sidecar; Doppler-only mode;
  one-receiver FM mode (`regenerate_fm`: the reference is the surveillance scaled to unit magnitude), used by
  the app view.
- **Not implemented:** DAB/DVB-T reference regeneration (the CLI says so and uses the raw reference).
- **Tests:** `eca.rs`: `eca_removes_direct_path_and_clutter`, `nlms_cancels_direct_path`; `caf.rs`:
  `caf_peak_at_injected_delay_and_doppler`; `cfar.rs`: `cfar_finds_exactly_the_target`; `track.rs`:
  `follows_a_moving_target`; `geometry.rs`: `aircraft_overhead_the_receiver`; `pipeline.rs`:
  `one_receiver_sees_an_echo_with_a_regenerated_reference`, `doppler_only_finds_a_close_mover`;
  `recording.rs`: `round_trip`; coherent device: `noise_source_alignment_recovers_offset_and_phase`,
  `synchronised_mode_syncs_then_retunes`, `drift_statistics`.
- **Deviations from this spec:** none known.
- **`shortcut:` limits in the code:** `geometry.rs`: barometric altitude is taken as ellipsoid height.
  `eca.rs`: no Doppler-shifted taps or batching (ECA-B/ECA-S). `coherent/src/lib.rs`: the noise-source GPIO is
  assumed on CH0 (serial 1000); a stall is the only overflow sign, so dropped USB packets without one go
  unnoticed.

## Coherent device (`plugins/devices/coherent`)

- **Port:** `sdr_core::MultiDevice` (channels, rate, frequency, `set_frequency` with recalibration,
  `read(&mut [&mut [Complex32]])` giving aligned blocks, `calibration()` as JSON). `Device` is unchanged.
- **Modes:**
  - *coherent*: every channel on one frequency; integer delay removed by dropping samples, phase
    rotated to channel 0's.
  - *synchronised*: align on a common sync signal, then every channel retunes to its own
    frequency and gain. Integer delays survive a retune (the ADC sample clock is shared and keeps
    running); phases do not (tuner PLLs relock), so none is applied.
- **Alignment:** cross-correlate a capture of each channel with channel 0 through a zero-padded FFT
  (linear correlation, lags within ±n); the peak gives the integer delay, its phase the phase offset,
  a parabola through the peak and its neighbours the fractional delay (the linear phase slope across
  frequency, reported but not corrected), and |peak| / √(E₀·E_c) a coherence figure 0..1.
- **Sync signal:** the KrakenSDR noise source when there is one; otherwise a strong signal with a
  sharp autocorrelation peak (DVB-T, DAB, GSM downlink, UMTS; FM only as a last resort because its
  correlation depends on programme content), via `--sync-freq`.
- **When:** at open, after every retune, on request, and after a read stall long enough (0.15 s at
  2.4 MS/s) to overflow the 16 × 64 KiB USB queue.
- **Stale samples:** after retuning or switching the noise source, ~220 ms of queued samples
  (16 × 64 KiB of 8-bit I/Q) plus 50 ms are read past before capturing.
- **Expect** a residual, roughly linear phase drift between dongles even with a shared clock;
  `rustsdr test --coherent` measures residual delay, phase spread, drift per minute and minimum
  coherence so the resync interval can be chosen from data.

### KrakenSDR facts used

| Fact | Source |
|---|---|
| Five RTL-SDR channels on a shared clock; a built-in noise source is switched on so each channel can be correlated against channel 0 (CH0 is the master reference) | KrakenSDR docs wiki (github.com/krakenrf/krakensdr_docs/wiki), Crowd Supply campaign page |
| "GPIO 0 is for the noise source. GPIO's 1,2,3,4,5 are for the bias tees" (via `rtl_biast -g`) | KrakenSDR docs wiki, *13. Appendix* |
| Tuner serial numbers 1000–1004; serial 1000 is CH0 | KrakenSDR docs wiki, *07. KrakenSDR Troubleshooting*, and KrakenRF forum posts |

GPIO 0 is the same pin the RTL driver uses for the bias tee (docs/specs/rtlsdr.md §10.3), so the
noise source is switched through the existing `bias_tee` device setting.

**Open (shortcut in code):** the docs do not say *which* of the five RTL2832Us carries the GPIO that
drives the noise source. We assume CH0 (serial 1000); `--noise <serial>` overrides it. Calibration
coherence < 0.5 on a KrakenSDR points at the wrong choice.

## Radar processing (`crates/sdr-radar`)

- **ECA** (Colone, Cardinali, Lombardo, *A multistage processing algorithm for disturbance removal
  and target detection in passive bistatic radar*, IEEE TAES 2009): least-squares projection of the
  surveillance channel onto K zero-Doppler delayed copies of the reference; normal equations with the
  Toeplitz autocorrelation approximation, solved by Gaussian elimination with light diagonal loading.
- **NLMS** (Haykin, *Adaptive Filter Theory*): K-tap normalised LMS, step µ, as the adaptive option.
- **Cross-ambiguity function, batch method** (Moscardini et al., *Batches algorithm for passive radar:
  a theoretical analysis*, IEEE TAES 2015): per batch of L samples one FFT cross-correlation gives all
  delays; an FFT across the B batches (Hann window) gives Doppler. Span ±fs/(2L), resolution fs/(LB).
  `rustsdr radar` picks L from the largest expected Doppler (350 m/s at the carrier).
- **CA-CFAR** (Richards, *Fundamentals of Radar Signal Processing*, ch. 6): 2-D training ring around
  a guard window, summed-area table, plus a local-maximum test so each peak gives one detection.
- **α-β tracker** (Kalata 1984; Brookner, *Tracking and Kalman Filtering Made Easy*): bistatic range
  and range rate, nearest-neighbour association within a gate, confirm after 3 hits, drop after 3 misses.
- **Geometry** (Willis, *Bistatic Radar*): bistatic range R_tx + R_rx − L; Doppler
  −(1/λ)·d/dt(R_tx + R_rx); WGS-84 geodetic → ECEF; ADS-B speed/track/vertical rate → ENU → ECEF.
- **Illuminators** (range resolution c/fs, 125 m at 2.4 MS/s): FM uses the raw reference.
  DAB/DVB-T reference regeneration is not implemented yet (raw reference used, pilot ghosts remain).
  One-receiver FM: the reference can be regenerated from the surveillance channel itself by scaling each
  sample to unit magnitude (FM is constant-envelope); this keeps about half of each echo's power.
  GSM with two receivers (`gmsk`): when the reference channel's frequency is in a GSM downlink band
  (850, 900, 1800, 1900), its carrier is low-passed (120 kHz), its bits demodulated (frequency
  discriminator, carrier offset from the mean phase step, symbol timing from the largest one-symbol
  phase steps at 1/16-symbol resolution) and modulated again as GMSK (BT 0.3, h 0.5, Gaussian
  frequency pulse with erfc by Abramowitz and Stegun 7.1.26), following the received carrier's phase
  every 256 samples. On a synthetic reference with an echo 20 dB down, a neighbour carrier and noise,
  under 2 % of the rebuilt reference is not the transmitted carrier (12 % when scaled to unit
  magnitude); a close echo only 10 dB down costs bits (8 %). Needs two samples a symbol (≥ 550 kHz),
  so the one-radio path (200 kHz) keeps unit scaling. The app, `rustsdr radar` and the MCP radar tool
  all do it.
- **Background:** rtl-sdr.com, *Passive radar with two RTL-SDRs* (2013): FM 105.1 MHz, two Yagis,
  aircraft visible.

## File format (`rustsdr record --coherent`)

Interleaved little-endian cf32: per sample instant, one I/Q pair of f32 per channel in channel order.
Sidecar `<file>.json`: `format` ("cf32-interleaved"), `sample_rate`, `frequencies` (per channel),
`channels`, `mode`, `start_unix_s`, `calibration` (the device's per-channel skipped samples, check
estimate, applied phase, resync count). SigMF-like fields, not the SigMF schema.

ADS-B logs for `rustsdr radar --adsb` are `rustsdr listen --decode adsb` output, whose JSON lines now
carry `t` (Unix seconds). The ADS-B decoder's local CPR decode uses only the aircraft's own
last fix, never the receiver position; with none, the even/odd global pair decides. So an aircraft's
first position in the log can come later than its first message, but it is not a wrong position one
latitude zone away.

## Lessons from Feng, Cherniak, Friedt and Sato (URSI paper, two clock-shared R820T2 sticks)

- **Dither off:** the R820T's sigma-delta dither makes the phase between clock-shared sticks wander
  hundreds of degrees over hours; with it off the phase holds within tens of degrees. The coherent
  device sets the rtlsdr `dither` setting to false (R0x12 bit 4).
- **Temperature:** a thermal link (a copper bar) between the two front ends reduces phase drift.
- **Stream start:** the offset between the two streams is random at each start (within ±500 µs,
  ±1000 samples at 2 MS/s) and constant afterwards, with no sample loss at or below 2.048 MS/s. Any
  interruption needs a new calibration, which the device already does after a stall.
- **Pilots:** ISDB-T's ambiguity function has ±210 Hz Doppler sidelobes on every range; DVB-T has
  the same kind of pilot lines. Expect them in the map, and do not take them for targets.
- **Numbers that worked:** 2 MHz bandwidth gives about 75 m bistatic range resolution. 125 ms CPIs
  (8 Hz Doppler bins) suit landing aircraft; 0.5 s CPIs suit cars and ships. Clutter removal used
  128 delays over 2.5·10⁵ samples. Aircraft were seen at about 8 km bistatic range with an
  18-element Yagi, at 500 MHz with 3 kW transmitters.
- **Close range, Doppler only:** with τ = 0 the ambiguity function becomes the spectrum of
  ref · meas*. A Doppler-versus-time waterfall then shows passing vehicles even where 75 m range
  bins are too coarse. Built as the zero-delay row of the batch CAF after clutter cancellation
  (meas · ref*, so the sign matches the map), CA-CFAR along Doppler for peaks; app view and
  `rustsdr radar --doppler-only`.

## Needs real hardware

- KrakenSDR: which tuner's GPIO 0 switches the noise source; coherence with the noise source on.
- Two clock-shared sticks: sync on DVB-T/DAB/GSM, residual delay and phase drift per minute
  (`rustsdr test --coherent --seconds 600`), resync interval; USB hub limits with 5 × 2.4 MS/s.
- FM/DAB recordings with Yagis checked against ADS-B.
