# Spec: radio astronomy and noise figure

- **Sources:** textbook material only (KNOWLEDGE.md § Provenance): the radio velocity convention, the
  21 cm rest frequency, low-precision solar position and sidereal time, the standard solar motion, and
  the Y-factor method.

## Implementation status
- **Implemented in:** `crates/sdr-dsp/src/astro.rs` (integration, baseline, velocity, LSR),
  `crates/sdr-dsp/src/noisefig.rs` (Y factor, ENR table), `crates/sdr-app/src/ui/astro.rs` (the tab),
  presets in `plugins/channels/radio/src/presets.rs` (group *Radio astronomy*).
- **Done:** sections 1–4 below.
- **Not implemented:** in-band frequency
  switching (folding), a polynomial baseline fit, switching a noise source from the app.
- **Tests:** `astro.rs`: `finds_a_synthetic_line_in_noise`, `radio_velocity_of_a_shifted_line`,
  `zenith_and_north_horizon_to_radec`, `earth_spin_toward_the_east`, `earth_orbit_at_the_march_equinox`,
  `lsr_correction_is_bounded_and_odd`; `noisefig.rs`: `textbook_y_factor_values`,
  `enr_table_reads_and_interpolates`; `ui/astro.rs`: `switched_values_and_csv`; UI:
  `ui_render::radio_astronomy_tab`.
- **Deviations from this spec:** none known.
- **`shortcut:` limits in the code:** none.

## Behaviour

### 1. Input
Everything is fed from the spectrum frames the display already gets (about 25 a second, dB, DC in the
middle, the FFT size of Settings › Display › Resolution). Only the first FFT block of each frame
interval is used, so the duty cycle is low at high sample rates; a long average makes up for it. The
display's own short averaging is in dB; frames are summed in linear power.

### 2. Hydrogen-line spectrometer
- Rest frequency f₀ = 1420.405751768 MHz. *Tune to the hydrogen line* puts f₀ a quarter of the view
  width left of the centre, away from the centre spike.
- Average for a set time (5 s to 10 h). Baseline:
  - **Frequency switching:** every 5 s the radio steps by the offset (default one view width, so the
    off band holds no hydrogen) and back; 0.5 s after each retune is dropped. Result per IF bin:
    on/off − 1. The receiver's passband ripple and the centre spike are in both and cancel.
  - **Reference spectrum:** a spectrum recorded on empty sky or a 50 Ω load at the same rate and
    resolution. Result: signal/reference − 1.
  - **None:** mean power in dB.
- Radial velocity, radio convention: v = c·(f₀ − f)/f₀, positive receding. The plot can show velocity
  (increasing to the right) or frequency, with a running-mean smoothing in bins.
- The strongest line: maximum of the smoothed relative spectrum, outer tenth of each band edge left
  out, reported as velocity and height above the baseline.
- LSR correction (optional, needs the user's location from the Map, and the antenna's azimuth and
  elevation): at the middle of the average, add the projection on the line of sight of
  - the Earth's spin, 465.1 m/s × cos(latitude), eastward;
  - the Earth's orbital velocity, a Kepler orbit (e = 0.016709, 29.7847 km/s mean) placed by the
    low-precision solar longitude and mean anomaly, rotated from the ecliptic by ε = 23.4393°;
  - the solar motion, 20 km/s towards RA 18h03m50.29s, Dec +30°00′16.8″ (the B1900 apex in J2000).
  Az/el to RA/Dec uses the mean sidereal time of date; precession since J2000 is ignored. Expected
  accuracy about 0.2 km/s.
- CSV: `frequency_hz,radial_velocity_km_s,lsr_velocity_km_s,above_baseline_fraction` (or `power_db`
  without a baseline), one row per bin, unsmoothed; the LSR column is empty when the correction is off.

### 3. Long spectrogram (Radio JOVE, VLF)
The selected receiver's passband (USB: f…f+bw, LSB: f−bw…f, others centred; the whole view without a
receiver) is averaged into one row every 0.1–5 s; 360 rows are kept (36 s to 30 min), newest at the
top, coloured from a slowly following median floor (−3 dB … +20 dB). Below it, the band's mean power per
row as a strip chart. Presets: Radio JOVE 20.1 MHz AM 10 kHz (1 s rows), VLF 0.3 kHz USB 11 kHz
(0.1 s rows), hydrogen line 1420.405751 MHz.

VLF hardware: a radio that tunes down to a few kHz (for example an SDRplay through SoapySDR), or an
up-converter whose input reaches VLF, chosen under converters. An RTL-SDR in direct-sampling mode stops
near 500 kHz. A sound card through `soundiq://NAME` also reaches VLF (one channel gives a spectrum
mirrored around 0 Hz).

### 4. Noise figure (Y factor)
The user measures the same tuning twice (1–120 s each): source off, source on. The inner 80 % of the
band (without ±2 bins around the centre) is split into 16 points; per point Y = P_on/P_off, the ENR is
interpolated linearly from the user's table (`MHz dB` per line, end values held outside it), and
NF = ENR(dB) − 10·log10(Y − 1), Te = 290 K × (F − 1). Y ≤ 1 shows *no rise*. The source's off state is
taken as 290 K (no cold-temperature correction). The gain must stay fixed between the two.

## Test vectors
- ENR 15 dB, Y 10 dB → NF 5.458 dB; ENR 5 dB, Y 3 dB → NF 5.021 dB; NF 3.0103 dB ↔ 290 K.
- A synthetic 10 % line at +20 km/s, 20 kHz wide, in exponential noise under a ±30 % rippled passband,
  2000 frames switched against a line-free spectrum (2048 bins over 2.4 MS/s): found within 1.5 km/s.

## Open questions
- None.
