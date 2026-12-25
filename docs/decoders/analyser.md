# Signal analyser (automatic modulation analysis)

The analyser finds every transmission in a recording, says what kind of modulation each one uses,
shows the evidence for that, reads its bits where it can, and groups transmissions that look like
the same sender. It never transmits.

## What it is

Three steps, each usable on its own:

1. **Find the emissions.** The whole recording becomes a spectrogram. Each frequency bin's noise
   floor is its median over time, so a busy band does not raise it. Cells well above the floor
   start a region; the region grows through weaker neighbouring cells (hysteresis). Pieces of one
   transmission across a short gap are joined; a region is split where it hops to another
   channel. A bin that is on nearly all the time (a carrier, a broadcast, the DC spike of a
   direct-conversion radio) is listed once as *continuous*, not as hundreds of bursts.
2. **Analyse each emission.** It is cut out of the recording, mixed to 0 Hz and measured (below).
3. **Group them.** Emissions with the same centre (within a fifth of their width), class, symbol
   rate (2 %) and bandwidth are put together. A group that repeats at a steady interval (every gap
   within 5 % of the median) gets a period, and one whose members all carry the same bits is
   marked *same bits*: a fixed beacon or ID.

## The features

Each is a textbook measurement; every decision adds one plain sentence to the evidence list.

- **SNR and bandwidth.** The averaged spectrum's noise floor is the lowest flat stretch of bin
  levels; the 99 % occupied bandwidth and the −26 dB bandwidth are measured above it, and the SNR
  is the power in the occupied band over the noise in the same band (while it transmits, for
  bursts).
- **Envelope.** Its variance beyond what the noise explains, and the normalised amplitude
  kurtosis. Near zero: the information is in frequency or phase. Two levels with the lower at the
  noise: on-off keying.
- **Instantaneous frequency.** Sampled at the symbol centres, its levels are found by k-means:
  two or four well-separated levels make FSK. The distance between them is the **shift**, the
  shift over the symbol rate is the **modulation index**. An index of 0.5 is **MSK** (GMSK when
  Gaussian-filtered). How far the frequency still is from the middle just before a change tells
  square steps (2-FSK) from Gaussian filtering (**GFSK**).
- **Spectral lines of xⁿ.** A line in x itself is a carrier. Raising x to the power n multiplies
  its phase by n, so M-PSK turns into a carrier when M divides n: the lowest n of 2, 4 and 8 that
  is coherent from symbol to symbol gives the order, its line the carrier offset.
- **Constellation.** After timing recovery (a root-raised-cosine matched filter, the symbol clock
  from the spectral line of the signal's squared change, which also gives its phase) and carrier
  recovery (from the xⁿ line), the symbols are compared with QPSK and 16QAM: the one with the
  lower **EVM** wins.
- **Cyclic prefix.** OFDM repeats the end of each symbol at its start, so the autocorrelation has
  a peak at the useful symbol length: the carrier spacing is its inverse, and the period of that
  correlation over time gives the guard interval.
- **Chirp.** The frequency sweeps at a steady slope most of the time.
- **Analog.** A carrier line with a varying envelope, symmetric about it, is **AM**; a constant
  envelope whose frequency wanders without levels or a symbol rate is **FM**; no carrier, a
  varying envelope and a lopsided spectrum is **SSB** (upper or lower sideband from which edge
  holds the most power, as speech does).
- **Symbol rate.** Every method runs and is listed: fast autocorrelation (FAC), the nonlinear
  (squared-change) line, the cyclostationary cycle frequency, the line of the frequency's
  transitions, the line of the envelope's edges, and for pulses the pulse widths. The agreed value
  is refined by a fine search around the class's own line.
- **Bits.** Demodulated with the class's own demodulator (frequency levels, constellation points
  or pulse widths), then the preamble (the alternating run), the 16-bit sync word after it, and
  the line coding: Manchester when nearly every pair is 01 or 10; PWM or PPM from the pulse-width
  clusters (as the Workbench's burst table finds them).

## What each class means

| Class | What it is | Typical users |
|---|---|---|
| OOK | a carrier switched on and off | 433/868 MHz remotes, weather sensors |
| ASK | a carrier switched between two levels | some sensors, RFID |
| 2-FSK | two frequencies, square steps | meters, older sensors |
| 4-FSK | four frequencies, two bits a symbol | DMR, dPMR, FLEX pagers |
| GFSK | two frequencies, Gaussian-filtered | Bluetooth, many sensors and meters |
| MSK | two frequencies half the symbol rate apart (GMSK when filtered) | GSM, AIS |
| BPSK, QPSK, 8PSK | two, four or eight carrier phases | satellites, TETRA, data links |
| 16QAM | 16 points of phase and amplitude | microwave links, cable |
| OFDM | many narrow carriers with a cyclic prefix | DAB, DVB-T, Wi-Fi, LTE |
| chirp | a sweep across the band | LoRa, radar |
| AM, FM, SSB | analog speech or audio | broadcast, airband, amateur radio |
| CW carrier | an unmodulated carrier | beacons, spurs, test signals |
| noise-like | flat, symmetric, no lines or prefix | spread spectrum, wideband noise |
| unknown | nothing fits well, or it is too short or weak | |

The confidence is how well the best class fits against the next one, lowered for weak signals;
the alternatives list the classes that also fit. Below about 6 dB SNR nothing is classified.

## How to use it

In the app, the 🔧 Workbench opens on its **Analyse** page. *Open a recording…* (WAV, SigMF,
.sdriq or raw), pick one from *Recent*, *Capture from receiver*, or *Try a demo signal*. Every
emission is boxed on a zoomable overview and listed, with its groups. Pick one to see its card:
the class and how sure, the numbers, why, the bits, and the decoders, services and Signal ID
entries that fit, with the modulation views under it. *Export report*, *Export emission* (SigMF),
*Send bits to Protocol*, *Analyse all* and *Measure by hand* (the manual tools) are on the page.
See the [guide](../guide.md) under 🔧 Workbench for every button.

From the command line:

```
rustsdr analyse capture_868000000Hz_2048000sps.wav
rustsdr analyse band.cs8 --rate 4M --freq 868M --json
```

It prints one line per emission (start, duration, frequency, bandwidth, SNR, class, confidence,
symbol rate, shift, the first bits with the sync word and coding), then the groups. `--json`
prints everything, including the plots: the spectrum, envelope, instantaneous frequency and
phase, constellation, eye, frequency and amplitude histograms, the xⁿ spectra, the
cyclostationary spectrum and the autocorrelation.

## Legal and privacy

The analyser only reads recordings you made; it does not decrypt anything. Bits of encrypted
transmissions stay opaque. This is not legal advice.
