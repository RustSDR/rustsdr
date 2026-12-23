# 📉 Antenna analyser (NanoVNA)

Tools › **📉 Antenna analyser** measures an antenna, a cable or a filter with a NanoVNA: a small vector network
analyser on USB. It shows the SWR, the return loss, the impedance (R and X), a Smith chart and the cable in time
domain, with markers, a kept reference trace and Touchstone and CSV files. It opens as a tab under the spectrum strip,
like the other tools. The 📐 Antenna calculator's *Measure it with an analyser* opens it on the range you designed for.

**The analyser sends a weak test signal into the antenna** (a few microwatts) while it sweeps. RustSDR sweeps only
when you click *Sweep once* or *Sweep continuously*. A continuous sweep stops, and the analyser is let go, when the tab
closes. Nothing here is offered to MCP or the API.

## Analysers

- **NanoVNA-H and NanoVNA-H4** with their stock firmware, and **NanoVNA-X** (https://github.com/momentics/NanoVNA-X).
  They are found by their USB ids (0483:5740, a USB serial port).
- **Desktop:** the found ports are listed as *Connect /dev/…* (or *Connect COM3*). On Linux your user needs access to
  the port (the `dialout` group on most distributions).
- **Browser (Chrome or Edge):** *Connect a NanoVNA…* opens the browser's serial port chooser (WebSerial).
- **Demo:** *Try the demo analyser* is a simulated NanoVNA with four things to put on its port: a dipole for 20 m on
  10 m of coax, an open, a short and a 50 Ω load. It answers like the firmware, so the whole tab works without
  hardware.

Firmware with `scan_bin` (NanoVNA-X) is read in binary; firmware with `scan` as text lines; older firmware through
`sweep`, `frequencies` and `data`. A sweep of more than 101 points is measured as several sweeps of up to 101 points
and joined. When the analyser stops sending in the middle of an answer, the sweep ends with a message after a
timeout, an empty line gets the analyser's prompt back, and the next sweep works again.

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
