# 📉 Antenna analyser

Tools › **📉 Antenna analyser** measures an antenna, a cable or a filter with a NanoVNA: a small vector network
analyser on USB. Without a NanoVNA, *Use the radio* makes your own SDR the analyser, with a noise source and a
bridge ([below](#use-the-radio-noise-source-and-bridge)). It shows the SWR, the return loss, the impedance (R and X), a Smith chart and the cable in time
domain, with markers, a kept reference trace and Touchstone and CSV files. It opens as a tab under the spectrum strip,
like the other tools. The 📐 Antenna calculator's *Measure it with an analyser* opens it on the range you designed for.

**The analyser sends a weak test signal into the antenna** (a few microwatts) while it sweeps. RustSDR sweeps only
when you click *Sweep once* or *Sweep continuously*. A continuous sweep stops, and the analyser is let go, when the tab
closes. Nothing here is offered to MCP or the API.

## Analysers

- **NanoVNA-H and NanoVNA-H4** with their stock firmware, and **NanoVNA-X** (https://github.com/momentics/NanoVNA-X).
  They are found by their USB ids (0483:5740, a USB serial port).
- **Desktop:** click *Connect the NanoVNA* (with two analysers plugged in, each button names its port, /dev/… or COM3). If the cable comes out mid-sweep the app says so and offers *Connect* again. On Linux your user needs access to
  the port (the `dialout` group on most distributions).
- **Browser (Chrome or Edge):** *Connect a NanoVNA…* opens the browser's serial port chooser (WebSerial).
- **Demo:** *Try the demo analyser* is a simulated NanoVNA with four things to put on its port: a dipole for 20 m on
  10 m of coax, an open, a short and a 50 Ω load. It answers like the firmware, so the whole tab works without
  hardware.

Firmware with `scan_bin` (NanoVNA-X) is read in binary; firmware with `scan` as text lines; older firmware through
`sweep`, `frequencies` and `data`. A sweep of more than 101 points is measured as several sweeps of up to 101 points
and joined. When the analyser stops sending in the middle of an answer, the sweep ends with a message after a
timeout, an empty line gets the analyser's prompt back, and the next sweep works again.

## Analyse antenna

What is this antenna for? Put the antenna on port 1 (CH0), connect, and click **🔍 Analyse antenna**.
The analyser measures everything it covers (50 kHz to 1.5 GHz on a -H4 or NanoVNA-X, to 900 MHz on a
-H) in three sweeps, a few seconds in all, and the tab says in plain words:

- where the antenna is tuned, how well (SWR, and how much of the power goes into it), and the range
  where it is good and where it is still usable;
- which common bands that covers (amateur bands, FM and DAB radio, airband, marine, 433 and 868 MHz
  devices, PMR446, digital TV, mobile, ADS-B, …);
- what kind of antenna the pattern suggests: single-band, a plain wire or whip (tuned near multiples
  of one frequency), multi-band, wideband, or not tuned in the range at all (made for higher
  frequencies, an active antenna, or a broken cable);
- the length of a quarter-wave whip and a half-wave dipole for the main band, to compare with the
  antenna;
- when the SWR drifts low all the way to the top, that this is the cable's loss, not a tuned range.

The analyser's own calibration is used, so calibrate it on its screen over its whole range first for
the best readings. The same from the command line, `rustsdr antenna` (or `--json`), and for AI assistants the MCP
tool `analyse_antenna`; both need the analyser free, so disconnect it in the app first.

## Sweeping

Pick a band (the amateur bands of the band plan chosen in Settings › Display, IARU Region 1 if none), or type the
start and stop frequency and the number of points (11–1001). *S21 too* also measures port 2 (for a filter or a cable
between the two ports).

## Results

- **Summary:** the lowest SWR and where, the resonance (where the reactance X crosses zero going up, the crossing
  nearest the lowest SWR), and the frequencies between which the SWR stays at 2:1 and 1.5:1 or better.
- **Charts:** SWR, return loss, R and X, the Smith chart (constant-resistance circles and reactance arcs, labelled in
  ohms), and *Cable (TDR)*. Click a chart to put the chosen marker there; *min* marks the lowest SWR.
- **Markers:** for the lowest SWR and up to three markers: SWR, return loss, the reflection (size and phase), the
  impedance R ± jX, the series inductance or capacitance with its Q, and the cable loss if the far end is open (half
  the return loss).
- **Cable (TDR):** the reflection along the cable, from the sweep turned into time (a Hann-windowed inverse
  transform), in metres with the velocity factor you set (0.66 for solid PE coax such as RG-58 and RG-213, about 0.8
  for foam). The strongest reflection is the far end (or the antenna); faults such as a crushed or wet spot show
  as reflections before it. *Show up to* sets how far along the cable it looks (50 m at first). The resolution is
  about c·VF/(2·span), so sweep wide for a cable (1 MHz to the analyser's top); distances repeat after c·VF/(2·step),
  so more points see further. The tab warns when the span is too narrow to see along the cable.
- **Reference:** *Keep as reference* keeps the sweep (grey) to compare the antenna before and after a change. It is
  kept in the settings folder (the browser's storage on the web).
- **Files:** Touchstone `.s1p`, `.s2p` (S11 and S21; S12 and S22 are not measured and are written as 0) and CSV.

## Calibration

By default the analyser's own calibration is used: calibrate it on its screen for the band you measure. *Made here
(short, open, load)* adds a one-port calibration at the end of your cable: put the short where the antenna goes and
click *Measure the short*, then the open and the 50 Ω load. The three sweeps give the error terms at every point (the
textbook three-term model), and the calibration is kept in the settings folder for that span (start, stop and number
of points) and used whenever you sweep that span again. It corrects S11 only.

## Hardware check

`cargo test --release -p sdr-vna -- --ignored --nocapture live_nanovna` with a NanoVNA plugged in: it finds the port,
connects and sweeps 1–30 MHz in 251 points with S21.

## Use the radio (noise source and bridge)

No NanoVNA? Pick *Use the radio (noise source and bridge)* at the top of the tab. The open radio (an RTL-SDR, the
Mini SDR, any radio RustSDR opens) listens to a wideband noise source reflected by the antenna. **RustSDR does not
transmit for this**: the noise source is a separate part that you switch on and off yourself.

### Parts

- **A wideband noise source**: the common 1 MHz–3.5 GHz noise generator board (USB-powered or 12 V).
- **A return-loss bridge or a directional coupler** for the band: the common 1–1000 MHz (or 0.1–3000 MHz) RF bridge
  boards have IN, DUT and REF ports.
- **An attenuator** of 10–20 dB between the bridge's REF port and the radio, so the noise does not overload it.
- **SMA cables** (short ones, and adapters to your antenna's connector).
- **Open, short and load standards**: an SMA short and a 50 Ω SMA load (the "OSL" calibration kit sold for the
  NanoVNA works); the open is the port with nothing on it.

### Wiring

Noise source → bridge **IN**; the antenna (or a standard) on the bridge's **DUT** port; the bridge's **REF** port
→ attenuator → the radio. The tab draws it.

### Calibration and sweeping

The calibration is made here, for each span and each radio, and kept in the settings folder (the browser's
storage on the web):

1. Put nothing (the OPEN) or the SHORT on the DUT port and click *Measure OPEN or SHORT*: everything comes back.
2. Put the 50 Ω LOAD on it and click *Measure LOAD (50 Ω)*: what the bridge leaks by itself (its directivity).
3. Optionally switch the noise source off and click *Measure with the noise source off*: the radio's own noise,
   which is then taken off every reading (in linear power).

The tab shows the **margin**: how far the LOAD reads below the OPEN. That is the deepest return loss the setup can
tell apart; below 10 dB it cannot tell a 2:1 SWR from a match, so the sweep is refused until it is calibrated
again (is the noise source on, is the radio on the REF port, is the load really 50 Ω?). A reading is never shown
below the LOAD's floor.

Then put the antenna on the DUT port and click *Sweep once* (or *Sweep continuously*). The radio is borrowed for the
sweep, like a band scan: it steps across the span in steps it can tune, averages the power spectrum of many FFT
frames at each step (Welch), leaves out the outer quarter of each step where the radio's filter rolls off, and joins
the steps. A span the radio cannot tune is refused with what it can.

**Keep the gain fixed**: set a fixed gain in the Radio settings (auto gain off) and keep it the same for the
calibration and the sweeps. The tab warns when the radio's gain follows the signal, and when the gain differs from
the one the calibration was made at; a standard measured at another gain starts the calibration over.

### What it shows

The size of the reflection, |Γ|, and from it the SWR, the return loss, the lowest SWR, the 2:1 and 1.5:1 bandwidth,
markers, the reference trace, and Touchstone (`.s1p` with the phase written as 0, said in the file's header) and CSV
files. One radio measures power only, not the phase, so R and X, the Smith chart and the cable (TDR) are greyed out,
and the resonance is given as where the SWR is lowest.

### With two coherent receivers (vector, desktop)

*Two coherent receivers (vector)* adds the phase: the bridge's forward port (or a second coupler's incident port) on
the first receiver, its reflected port on the second, both on one clock. At each step the cross-spectrum of the two
over the first's power spectrum, per FFT bin, gives the bridge's raw reflection; a short, open and load calibration
made here (the same as for the NanoVNA) turns it into Γ, so the impedance, the Smith chart and the cable (TDR) work
too. The receivers' phase is set at each step by their own noise source, so this needs a KrakenSDR (type `kraken`);
two plain clock-shared RTL-SDRs lose the phase between them at every retune. Use a fixed gain.

### Demo

On the demo radio the tab offers a **noise bridge scene**: the demo radio as if on a bridge's REF port, with the
noise source on (or off) and the demo analyser's dipole for 20 m on 10 m of coax, an open, a short or a 50 Ω load on
the bridge. Calibrate with the open and the load, put the dipole on and sweep: the lowest SWR lands at its resonance
near 14.2 MHz.
