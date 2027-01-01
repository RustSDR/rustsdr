# RustSDR guide

Everything RustSDR does, feature by feature. Install and quick start are in the [README](../README.md).

- [The desktop app](#the-desktop-app): first start, radios, tuning, calibration, converters, channels, tools (Workbench, Packet BBS, Transmit, Flowgraph)
- [Watching bands](#watching-bands): Survey (band monitor, overnight watch, room sweep), drone links, passive radar, Bluetooth and Wi-Fi
- [Decoders](#decoders): digital voice, trunking, DECT, radiosondes, GSM, DRM, GNSS, TETRA, STD-C, ADS-B, Remote ID
- [Satellites and passes](#satellites-and-passes): tracking, Satellite Doppler
- [Identifying signals](#identifying-signals): the Identify tab, licence registers, space weather, Aircraft Doppler
- [Your own position](#your-own-position--position): the 🎯 Position tab and `rustsdr position`
- [Command line](#command-line)
- [Listening from anywhere](#listening-from-anywhere-rustsdr-serve)
- [Radios on Raspberry Pis](#radios-on-raspberry-pis-rustsdr-node)
- [AI assistants (MCP)](#ai-assistants-mcp)
- [The browser build and WebUSB](#the-browser-build-and-webusb)

## The desktop app

### Finding your way

The rail on the left picks the one job you are doing, and that job fills the screen:

- **📻 Listen**: the spectrum and waterfall, with the only side panel: 📻 Tune (mode, filter width,
  step), 🔊 Sound (volume, squelch, clean up) and 📰 Station (broadcast FM), plus 🎧 Receivers in
  Advanced mode. The source button in the top bar opens the Radio page: Sources, Radio settings
  and Share.
- **🔍 Decode**: the decoders, with the search on top, Popular first and topics that fold. A decoder's page says what it is, with its band and Start; once it runs, the same page shows what it has so far next to its name and Stop, and tabs for what it received (Table), where (Map), the signal itself (Signal), sending (Send) and its Settings, where they apply. Starting a second decoder asks first.
- **🔬 Identify**: what a signal is (measure it, likely matches, ask the AI) and the signal database.
- **🛡 Survey**: what is around you (🔎 Room, 📌 Places, 📶 Band monitor, 💻 This computer).
- **🗺 Map**: where things are (aircraft, ships, stations, balloons, drones, your GPS fix) and the satellites.
  *Where heard* adds, for each decoded fixed station (GSM and TETRA cells, repeaters the digital-voice
  survey heard in two passes or more, VOR beacons, weather sensors, meters), the place you heard it
  strongest: your GNSS fix, else the location set on the Map, with the level. Only those kinds are kept,
  never phones, trackers, tyre sensors, remotes or anything that moves with a person; up to 500, in
  the settings; *Clear* forgets them.
- **🛠 Tools**: a home of cards grouped by task: passive radar, transcripts, the level meter, the packet BBS, 📶 Transmit, the antenna calculator and analyser, the sky map, the 3D spectrogram, the SID chart, the schedule, the flowgraph, the 🔧 Workbench, 🎯 Position and decryption keys, always listed under the five areas. **⚙ Settings** sits at the bottom of the rail. Drag the rail's right edge to make it wider.

Every page opens with its title, one line on what it is for and its main button; its parts are tabs,
and each heading is a bar you can click to fold. A page opened from a job (a tool, a decoder) has a
⬅ row back to it. Jobs that use the radio show a strip of the spectrum on top (drag its lower edge to
resize it). What uses the radio is named in the top bar with ■ Stop, and switching jobs does not stop
it. In Advanced mode, ⬈ *Open in a window* puts a page in
its own window. Calibrating the radio (FM stations, a known signal, a phone mast, GPS or by hand) is
Tools › 🎯 *Calibrate* (also Radio settings › *Calibrate…*).

### First start

On the first start the app asks you to accept a short notice: receiving some signals may be forbidden or need a
licence where you are. It asks once; each answer is added to `disclaimer.log` in the settings folder.

Frequency tables (decoder bands, Monitor bands, room-sweep bands, drone bands, converters, satellites) are JSON in
`config/`, built in. A file of the same name in your settings folder overrides entries by key; the transmit band
plan is built in only. See [config.md](config.md).

To run a second instance with its own settings (another radio, another JS8 or rig setup, as JS8Call's
`--rig-name`), start it with `sdr-app --instance NAME` (letters, digits, `-` and `_`): it keeps its settings in
`rustsdr-NAME` next to the usual `rustsdr` folder and shows NAME in its title. Give each instance its own network
ports (JS8Call API, MCP, rigctld) in its settings.

Files the app keeps (settings, secrets, the JS8 inbox, a place's normal) are written to a temporary file and then
renamed, so a crash never leaves half a file. A damaged settings or inbox file is kept as `.bad` and defaults are
used.

### Radios

Supported hardware: RTL-SDR (RTL2832U + R820T/R828D, or FC2580 / FC0013 / E4000 / FC0012 on older DVB-T sticks; E4000 and FC0012 are untested on hardware), HackRF One, Airspy R2 and Mini,
Airspy HF+ (Dual port and Discovery), and MSi2500 "mini SDR" dongles (MSI.SDR / SDRplay RSP1 clones). Several can run at
once: each gets its own tab.

The Airspy R2 and Mini offer the rates their firmware lists (10 and 2.5 MS/s, or 6 and 3 MS/s on a Mini). *Gain* steps
through libairspy's 22 linearity steps (LNA, mixer and IF together; the numbers are steps, not measured dB); with no
number the tuner's own LNA and mixer AGC run. *Bias tee* puts 4.5 V on the antenna. On the desktop the samples come
packed (12 bits), a quarter less USB traffic. The Airspy HF+ tunes 9 kHz–31 MHz and 60–260 MHz; *Gain* is its
attenuator as a negative gain (0 to −48 dB), with no number its own AGC; *Preamp: HF LNA* switches the shortwave
preamp. It reads its calibration from its flash as libairspyhf does; *IQ balance* in Corrections removes the mirror
image at the zero-IF rates.

Other radios (SDRplay RSP1A/RSP2/RSPdx, PlutoSDR, LimeSDR, bladeRF, …) work through [SoapySDR](https://github.com/pothosware/SoapySDR)
when it and the module for the radio are installed (`brew install soapysdr soapyplutosdr`, or `apt install libsoapysdr0.8
soapysdr0.8-module-plutosdr`). RustSDR loads libSoapySDR when it starts and lists each radio it finds; without it, nothing changes.
Gain is the radio's overall gain (or its AGC); the baseband filter and the antenna input can be set
where the module reports them (see Input corrections); RTL-SDR, HackRF and Airspy keep their native drivers (with SoapyAirspy
installed an Airspy is listed twice: pick the native one).

Raw IQ from another program works as a radio too (desktop; start page › *More ways to connect* › *Raw IQ stream or sound card*, or
`--device` on the command line). Type where it comes from; nothing connects or listens until you do:
`iqtcp://HOST:PORT` connects to a program that sends IQ over TCP, `iqudp://HOST:PORT` listens for
IQ datagrams on that address only (127.0.0.1 accepts them from this computer only), and
`soundiq://NAME` takes a sound input as IQ, left = I and right = Q (no name: the default input).
A transceiver's audio output works this way too, as JS8Call's sound card input:
`soundiq://NAME?freq=7078000` with `freq` the rig's dial, then start JS8 on that band (the stream
cannot retune, so the rig picks the band).
Add `?fmt=cu8|cs8|cs16|cf32` (default cu8), `&rate=` the stream's sample rate (needed for TCP and
UDP) and `&freq=` its centre frequency, e.g. `iqtcp://192.168.1.5:5000?fmt=cs16&rate=2048000&freq=100e6`.
`loopback://NAME` opens a receiver's IQ that this window sends as a loopback (📡 Radio › *Selected
receiver's IQ to › Loopback*), to run more decoders on just that receiver in a tab of its own.

Radios other computers share (desktop; start page › *More ways to connect* › *rtl_tcp, rsp_tcp, KiwiSDR or SDR++ Server*, or `--device`):
`host:port` is an rtl_tcp server; `rsptcp://host:port` an SDRplay RSP shared with `rsp_tcp -E`
(its extended mode: 16-bit samples, the RSP's own AGC and bias tee); `kiwi://host[:port]` one
channel of a KiwiSDR (port 8073) as about 12 kHz of IQ, tunable up to 30 MHz (a Kiwi behind a
converter says its frequency offset, and RustSDR tunes in real frequencies with it; public Kiwis need no
password, one that does takes it in the *KiwiSDR password* field under the address, kept with the
secrets for that address; please keep sessions short, a Kiwi has few channels); `sdrpp://host[:port]` an SDR++
started with `--server` (port 5259), whose radio, rate and gain are set on that computer (its
*Compressed samples* setting, under the radio settings, has the server pack them with zstd for a slow link).

#### ATS-Mini pocket receiver

The ATS-Mini (an ESP32-S3 with a Skyworks SI4732, 150 kHz–30 MHz and 64–108 MHz) gives sound only, no IQ.
Wire its headphone jack to a sound card's input (line or microphone in; recent Macs have no line in, so use a
USB sound card) and its USB-C port to the computer (it shows as Espressif USB serial, 303a:1001). On the start
page pick it under *Or an ATS-Mini receiver*, with its serial port and that sound input (desktop only; the
*Demo (no radio)* port plays the demo radio, in real time, through a simulated ATS-Mini on firmware 2.51).

- **What you see:** the sound becomes IQ around the radio's dial (a Hilbert transform at the sound card's rate,
  then raised to at least 250 kS/s for the receivers; the view opens zoomed on the 3 kHz). In
  USB, audio at f Hz shows at dial + f; in LSB at dial − f. In AM and FM the sound is already demodulated and
  shows above the dial. So the view is the radio's passband, about 3 kHz, not a wide spectrum. Decoders (FT8, JS8,
  RTTY, CW, NAVTEX, weather fax, SSTV, PSK) run on it as on any radio.
- **The radio demodulates, not RustSDR:** the source says so, and a receiver on it plays the sound as one
  sideband whatever its mode. An AM or FM demodulator would otherwise run on sound that is no longer AM or FM
  and garble it (an AM receiver hears a steady level, an FM one silence). The receiver's mode still matters: it
  sets the radio's mode.
- **Modes in step:** the selected receiver's mode is the radio's: LSB is LSB, AM is AM, NFM and WFM are FM, the
  rest (USB, CW, the data modes) USB. FM works only on the VHF band, so below 64 MHz NFM and WFM put the radio in
  AM. A mode turned on the radio itself switches the receiver to it. With no receiver, a tune takes the band's
  usual mode: LSB below 10 MHz and USB above on the amateur bands, AM elsewhere, FM on VHF.
- **The remote:** RustSDR reads the radio's status log over USB serial: dial, band, mode, signal (RSSI, and
  SNR from firmware 2.20). Turn the knob and the view follows. Every tune from RustSDR (typing a frequency, a
  click outside the 3 kHz, a bookmark, a scan, the API, or the Radio page's *Frequencies* list, which also starts
  the right decoder) sends the radio's own keys in one go: the band (an amateur band that holds the frequency,
  else a broadcast band from 11M to 90M, else ALL or VHF), then the receiver's mode, then `F<Hz>` on firmware
  2.34 and newer, or encoder steps (with step changes) on older firmware. The
  step can leave the dial a little off (Radio settings says by how much); the view shows the real dial. Stepping
  takes some seconds (it waits for the radio after each round of keys) and stops with a message after 500 turns. Nothing is written to the radio beyond what
  its own knob and buttons change.
- **Scans:** it hears only its few kHz, so scans step its dial and wait until it says it is there
  (at most 20 s), then let the audio settle half a second. Slow: about 1–2 s per step with `F` (firmware
  2.34+), longer when the band or mode changes, and longer still by encoder steps on older firmware.
  A decoder card's *Scan bands* tunes each band's own dial in the band's mode (USB, or LSB where the band
  says) and listens there; bands outside 150 kHz–30 MHz and 64–108 MHz are listed as skipped, and a scan that
  reaches none ends with why. The FM station list steps 87.5–108 MHz 100 kHz at a time and lists the stations
  from the radio's own meter (level and SNR, no names). The Band monitor steps the range at 3 kHz (fewer,
  wider steps beyond 200) and reads the meter at each step. Scans that need a wide view (DAB, DVB-T, cells,
  FPV, the digital voice survey, the room sweep, the FM calibration, the antenna analyser on the radio) are off
  for it, and say so. Scans need the remote answering; with the dial typed by hand they say so.
- **The status log toggles** (`t`): RustSDR listens for a second first and only sends `t` when no log runs, and
  sends it again on closing only if it switched the log on.
- **Firmware:** 2.34 and newer ship with the remote off: on the radio set *Settings › USB Port › Ad hoc*.
  Older firmware (2.11, say) always listens. If no status comes within about 2 s Radio settings says what to check
  and the source runs with the dial typed by hand (*Dial* and *Mode* there).
- **Reset safety:** the serial port is opened with DTR and RTS left as the system sets them (both together);
  RustSDR never drives either, so the ESP32 is never reset or put in its bootloader, and nothing is flashed.
- **Another way:** firmware with *Settings › USB Port › CAT TS-2000* speaks Kenwood CAT; Hamlib's rigctld
  (model 2014) can then drive it (*Settings › Transmit › Radio control*). RustSDR's own link uses the Ad hoc
  protocol.

Radio not listed or not working? `rustsdr diagnose --out radio-report.md`, or *Radio not listed or not working? Diagnose…*
on the start page, makes a Markdown report (USB descriptors, and for RTL2832U sticks the chips on the tuner's I2C bus;
no serial numbers) to send to the developers or give to an AI assistant so a driver can be written. TV sticks whose
chips only deliver decoded TV (e.g. the Elgato EyeTV Hybrid) cannot work as an SDR; the report says so.

### Tuning and the waterfall

Click or drag on the spectrum/waterfall to tune the selected channel. Drag a receiver's coloured
band to the left or right edge of the view to keep scrolling onto frequencies that are off-screen.
Hold Space and drag the spectrum to pan; hold Space and drag the frequency ruler to tune the
selected receiver so it follows the pointer. Right-click the spectrum or waterfall for a menu on
that frequency: *Tune here*, *Add a memory…* (tunes there and opens the preset editor), *What is
this signal?* (tunes there and measures it in Identify), *Copy the frequency* (in hertz), *Set a
marker here* (or remove the one under the pointer), and *Stations here*: channels from your lists
at that frequency (click one to tune it) and, on the desktop, broadcasts the downloaded EiBi
schedule has on air there now. With two or more receivers on one radio, *Fit all receivers*
(under *➕ Add receiver*; marked ⚠ when the centre is bad for them) moves the radio's centre so each
receiver is at least 20 kHz from the centre spike and no receiver's mirror image (an RTL-SDR
rejects it by only 25–40 dB) falls within 25 kHz of another; the receivers stay where they are.
Starting an audio/data decoder (digital voice, DAB,
video, …) mutes that receiver's raw analog audio for as long as the decoder runs, and the top bar
shows *Decoding* in place of the analog mode.

⚙ Settings › Display › Spectrum and Waterfall set how they look: the FFT window, overlap, frame
rate and whether each frame is the newest, mean or highest of the FFTs in it; the line as a line,
filled, or a histogram of where it has been lately; min hold and how fast peaks fall; levels in
dBFS, dBm or dBV (with a calibration offset) on a dB or linear scale; the line's own level range
(or scroll over the level labels); grid brightness, peak labels, receiver-band measurements
(channel power, SNR, 99 % bandwidth, adjacent channels) and a status line with the RBW; stored
traces, and the line saved as CSV or as a PNG picture of the part in view. *Distortion* shows the strongest tone's THD (its 2nd to 5th harmonics,
when they are in view), SINAD and SFDR. *Mask test* makes a limit line from the line as it is now plus a
margin and checks every frame against it: the status line says pass or how far it is over, and how many
frames failed. *Band plan* draws a region's or country's bands along the bottom of the spectrum (IARU Region
1, 2 or 3, Denmark, and the 22 country, worldwide and QO-100 plans from SDR++ such as Germany, the UK and the
US: amateur bands in green, broadcast in blue, aviation in orange, marine in teal, military in red,
satellite in purple, mobile in pink, the rest grey; `config/band-plans.json`, and your own
`band-plans.json` in the settings folder adds or replaces plans); pointing at one names it. *Saved channels*
draws your own presets at their frequencies, with their tags in their colours. For the waterfall: colour maps, hide it or put it on top, UTC times down
its side, one row per frame or the highest/average over a time step, clearing and saving it as a
PNG; scroll over its left edge to zoom in time. −, + and Full at the top right of the spectrum zoom
the view.

The Listen tab also has: soft, normal or sharp filter edges and a shift for an asymmetric cut (and
an SSB filter bank of width and low cut together), RIT, AFC that follows a drifting carrier, a
second (smooth) noise blanker, noise reduction for NFM and WFM, an RNNoise speech denoiser, a
squelch gate and an NFM delta squelch that opens on quieting rather than level, removing the CTCSS
tone from the sound, an audio high-pass, an AM boxcar filter, binaural sound and left/right swap,
OIRT stereo and blending to mono for weak WFM stations, clickable RDS alternative frequencies and
*Follow when it fades* (off by default: after 3 s below the level you set it tries the station's
strongest other frequency, stays only if that is 6 dB better after 2 s and otherwise comes back;
*Back to …* returns to where it started), RDS characters the font lacks shown as close ones (‖ as ¦,
arrows as ⬅ ⬆ ➡ ⬇), RDS enhanced radio text, the programme's start time (PIN) and North
American call signs,
receive profiles (settings saved under a name), and *Show the sound*: the audio's spectrum,
waterfall and scope with its level, strongest tone and SINAD. Each receiver can be switched off in
the Receivers tab. Settings › Tuning › *No limits* lets any frequency through to the radio. The sound
output follows the radio's (or a recording's) clock: it speeds up or slows down by at most 0.5% to
keep about 50 ms of sound queued, so the sound card's own clock no longer causes a click or a gap every
few minutes.

Pointing at the spectrum shows the frequency, the level, how far it is above the noise (SNR) and how
far from the selected receiver. *N dropped frames* in the status bar means the screen fell behind the
radio and some waterfall lines are missing. On the desktop, Settings › Network › *DX cluster* connects
to a telnet DX cluster you type in (host:port and your callsign; none is built in) and draws its spots
in view along the top of the spectrum.

Settings › Sound › *Notification sounds* plays a short tone with chosen notices: satellite pass
alarms, device and watch alerts, JS8 messages for you, errors. All are off by default. *Play them
through* gives them a sound card of their own (JS8Call's notification audio device), e.g. the
computer's speaker while the radio's sound goes to headphones.

🔊 Sound › Volume › *Selected receiver plays through* gives a receiver a sound output of its own
(as SDR++ does per VFO), e.g. one station in the headphones and another on the speakers. *Main
output* (the default) mixes it with the other receivers on the output chosen under 🎧. A receiver on
its own output is not in *Sound (what you hear)* recordings or the network audio streams, which
carry the main mix. The choice lasts until the receiver is removed or RustSDR closes. Desktop only.

Settings › Window has a light and a night (red) theme next to the dark one, a scale for everything on
screen, the receiver colours, the mouse wheel tuning instead of zooming, and every key (gqrx's by
default: F11 full screen, F type a frequency, Z zero offset, R record, Delete clear the waterfall, A/N/W/S
and Shift+S/Shift+C for the modes; click one to change it). Named configurations keep all settings
under a name to switch between set-ups (assistants can list, save, load and delete them too). Panel sizes are kept, and the side panel's tabs can be dragged
into another order.

RustSDR asks GitHub for the newest release when it starts and then once a day while it stays open (the
browser version on page load and every 6 hours). It is a plain request that sends nothing about you; if
a newer version is out, a line at the top says so with a *Download* link for your system (in the browser
*Reload* loads the new build). *Dismiss* hides it until a later version comes out. Switch the check off
with *Check for new versions* in Settings › Window; *Check now* there asks at once. Without a network
the automatic check stays quiet.

**Jog dial** (desktop): a Contour ShuttleXpress or ShuttlePRO tunes too. Switch it on in
⚙ Settings → Tuning → *Use the jog dial*. The jog wheel moves the selected receiver one tuning step
per click; the shuttle ring tunes continuously at 1 to 64 steps a second, doubling with each
position. Buttons 1–5 can each mute, pause the display, zoom in or out, or start and stop the
radio. The dial is read over USB as its raw input reports. Linux may need a udev rule giving your
user access to it (vendor 0b33). macOS and Windows often keep HID devices for themselves; then the
setting shows why it cannot read the dial and nothing else changes.

**LimeRFE front end** (desktop): ☰ → *LimeRFE front end…* drives Lime Microsystems' LimeRFE board
over its USB serial port (9600 baud). Pick the port (every USB serial port is listed; type it if it
is missing, for example `COM3`), *Connect*, then choose the RX channel (wideband, amateur bands or
cellular band 38), the connector (J3, or J5 for the channels up to 440 MHz), 0–14 dB attenuation,
the AM/FM notch and *Off* or *Receive*. *Follow the radio's frequency* picks the matching channel
on every retune (pick it by hand when a converter sits in front of the LimeRFE). With an external
coupler on J18/J17, *Read* shows forward power and SWR, uncalibrated. It is receive only: TX and
TX+RX are never offered, because the board's power amplifiers sit outside the transmit gate. The
board is switched off when you disconnect, close the panel or quit. Errors show in the panel and
change nothing else.

### Calibration in the app

Tools › 🎯 *Calibrate* (or 📡 Radio → Correction → *Calibrate…*) is a wizard in three steps.
Step 1 chooses the reference: FM stations across 88–108 MHz (automatic, recommended), a steady
signal whose frequency you know (the receiver's station, a time-signal carrier from the list, or a
frequency typed in; an FM station to about ±2 ppm), a GSM/LTE mast, GPS L1, or by hand (tune a
station you know and nudge the correction until it sits on its frequency). Step 2 measures, and
step 3 shows the clock error, its uncertainty and the new correction, with *Save for this dongle*,
*Measure again* and *Back*. The correction is kept for that one dongle (by driver and serial) and
applied every time it is opened. `sdr-app rtlsdr[:ID]` opens a dongle at start.

*Saved corrections* lists every dongle's correction: give it a name, change the ppm, forget it, or
*Apply to the open radio* (for a dongle whose serial changed). *Export…* saves them all as a JSON
file and *Import…* adds a file's corrections: an entry replaces the one kept only for the same
dongle, and the message says how many were added and replaced.

### Converters and LNBs

`--set converter_hz=9750e6` (or 📡 Radio › Converter in the app) tells
RustSDR an LNB or converter shifts the signal by that much, so you tune and read real frequencies:
`-f 10489.75M` on QO-100 tunes the radio to 739.75 MHz. Use a negative value for an up-converter
(`converter_hz=-125e6` for a 125 MHz shortwave up-converter). A satellite LNB needs 13–18 V from
a separate bias-T injector; the radio's own bias tee (about 4.5 V on an RTL-SDR) is too weak for it.

Each radio knows where it can tune (📡 Radio › Tunes; an RTL-SDR 26.3–1766 MHz, or 0.5–28.8 MHz in
direct sampling; a converter shifts the range with it). A frequency outside it is refused with a
message saying the range, and the radio is not retuned, so a mistyped frequency cannot stop the stream.

### Input corrections

📡 Radio › Corrections work on every radio and are kept per kind of radio (`--set` on the command
line): *Swap I/Q* (`swap_iq`) mirrors the spectrum, for a sound card or stream wired the other way
round; *Remove DC* (`dc_block`) takes out the spike at the centre; *IQ balance* (`iq_balance`)
learns the gain and phase mismatch between I and Q and removes the mirror image strong signals
leave on the other side of the centre. *Decimation* (`decimation=2…64`) narrows the view by that
factor at the same radio rate. *Fine correction* (`fine_ppm`) is a fractional clock correction in
ppm on top of the radio's own, for any radio; it corrects the tuning and the sample rate (the
rate shown is the real one, a few hertz off the round number). *Offset tuning* (`offset_hz`)
tunes the radio that far above the centre and shifts the samples back, so the radio's own spike
moves away from a signal you watch at the centre; up to a quarter of the radio's rate.
*Filter* (`bandwidth_hz`, RTL-SDR, HackRF and SoapySDR radios that report a settable filter) sets
the radio's own filter before its converter; automatic follows the sample rate. *Antenna*
(`antenna`) picks the input on SoapySDR radios that report more than one, by the driver's names.

### Presets

📻 Presets lists the built-in channels and yours. **⭐ Save as preset** stores the selected
receiver (frequency, mode, filter, squelch and its running decoder); right-click a channel to
edit or delete it. A preset picked while there is no receiver adds one and is applied to it. Your
own presets can carry tags and a colour (`"tags":["club"],"colour":"#ff8800"`); the spectrum draws them.
**Import** adds a `.jsonl` list, **Export** saves the channels shown. Your lists
are `<config>/channels/*.jsonl` (in the browser build: its local storage), one JSON object per line:

```jsonl
{"group":"Airband","name":"Copenhagen Tower","mhz":118.105,"mode":"AM","bandwidth_hz":8000,"note":"EKCH"}
{"group":"Scan","name":"Airband","mhz":118.0,"to_mhz":137.0,"step_khz":25,"mode":"AM"}
{"group":"Mine","name":"Pager","mhz":466.075,"squelch_db":-50,"decoder":"pager"}
{"group":"PMR446","name":"PMR ch 1","mhz":446.00625,"hide":true}
```

*📡 Scan these channels* steps the selected receiver through the channels shown. The first pass
learns each channel's own noise, so a channel that is noisy from the start does not stop the scan;
after that it stops where a signal is *stop above noise* dB over that channel's noise, stays while
it lasts and *stay after* seconds more, then moves on. With *Follow the noise* off, one level you
drag stops the scan on every channel and stays there. *Export heard list CSV…* saves every stop
(time, frequency, channel, peak level, seconds).

### Recording, presets and the other tools

- **⏺ Record** (status bar): the sound, or raw IQ as WAV, SigMF or `.sdriq`, to `~/RustSDR/Recordings`
  or a folder chosen in Settings › Sound. A file never overwrites another: a name that exists gets
  `-2`, `-3`… The IQ file stops on retune, and a WAV at 4 GB. Settings › Sound › Recording also has one
  sound file per receiver, leaving out silence or squelched stretches, 6 dB of headroom and a daily
  recording time; the button shows the level while it records. *Play a sound file…* plays a WAV
  through the speakers.
  *This receiver's IQ (SigMF)* records only the selected receiver's band, at its own
  rate and centred on it, as `.sigmf-meta` and `.sigmf-data` (32-bit float; the browser downloads
  both when it stops); moving the receiver or retuning ends it.
- **IQ over UDP** (📡 Radio, desktop): sends the radio's raw IQ (cu8, cs16 or cf32, I first) as
  datagrams of up to 1400 bytes to the address typed, 127.0.0.1:7356 unless you type another,
  while the radio keeps running here.
- **Audio over the network** (Settings › Network › Other programs, desktop): the sound you hear as
  16-bit little-endian PCM at 48 kHz, also while it plays here. *Send audio to* sends UDP packets to an
  address (127.0.0.1:7355, gqrx's default); *Serve audio on TCP port* streams it to every program that
  connects (port 7355, this computer only unless *Let other computers connect*), as SDR++'s network
  sink does; a program that falls behind loses audio. *Stereo* sends left and right interleaved
  (WFM stereo stays stereo); off, one mono channel.
- **Selected receiver's IQ** (📡 Radio, desktop): sends one receiver's own band, at its rate, to
  rtl_tcp programs on a port (they must be set to that rate; their commands are ignored), or as a
  loopback another tab opens (`loopback://NAME`). The receiver can be recorded at the same time.
  The browser build has neither: a web page cannot open UDP or TCP sockets. `rustsdr serve` sends
  receivers' IQ over a WebSocket instead (`/api/iq`, below).
- **💬 Transcript:** local speech-to-text per receiver (Whisper), with search, saved days and export
  to `.csv` or `.txt`. In the CSV, a cell that starts with `=`, `+`, `-` or `@` is neutralised so a
  spreadsheet does not run it. Cleaning up old transcripts only deletes day folders that hold a
  `transcript.jsonl`.
- **🕑 Schedule:** run a decoder on one of its bands every day between two times, or during every
  pass of a satellite above a chosen elevation. The *Weather satellite pictures* card lists the next
  passes of the Meteor-M satellites (with your location set and their orbits downloaded) and its
  *Decode every pass by itself* switch adds a job per satellite: the LRPT decoder starts as one rises
  20° or higher and stops after it sets. The tuning is put back afterwards; a job never
  interrupts a decoder you started. Jobs survive deleting other jobs and switching tabs, and a daily
  job fires once per local day, also across daylight-saving changes.
- **📊 Level meter:** the selected receiver's level, large, with the highest level held (*Reset
  peak*) and an optional tone whose pitch rises with the level, for finding a transmitter with a
  directional antenna (a fox hunt). Below the meter: the spectrum ±25 kHz around the receiver, and
  the azimuth and elevation of the Inmarsat-C satellites (with a button that tunes each carrier) and
  of any other geostationary satellite by its longitude, from your location, for pointing a dish or
  patch by the level; the STD-C page's *🎯 Pointing aid* opens it. Its *Bug detector* tab steps the radio through the bands hidden
  transmitters use (433 and 868 MHz ISM, the LTE 800, GSM 900 and GSM 1800 uplinks, 2.4 GHz; bands
  the radio does not reach are skipped), shows each band's strongest signal above the noise now and
  in the last round, and beeps when one is above that band's level. Receivers hear other
  frequencies while it steps; the tuning comes back on *Stop*.
- **🗻 3D spectrogram:** the last 64 waterfall rows as a surface, frequency across, time going back and
  level up, in the waterfall's colours; drag to turn and tilt it. Rows come at the waterfall's pace.
- **📐 Antenna:** pick the antenna and type a frequency range. A dipole, ground plane, V-dipole or
  J-pole gets cut lengths, choke and a drawing, with an SWR and bandwidth estimate on the chosen coax;
  a Yagi (3–6 elements), a discone, a QFH for 137 MHz satellites or a dish (gain, beam width, focus)
  gets its dimensions, all from textbook formulas. *Measure it with an analyser* opens the Antenna analyser on that range.
  The *Helix* is Kraus's axial-mode helix for satellites (L- and S-band, GPS, a QO-100 2.4 GHz uplink feed) and
  Wi-Fi: give the turns or the wanted gain and, if you like, the pitch (12–14°), and it draws the coil with its
  diameter, spacing, length and wire, the reflector, the gain (Kraus's figure, several dB optimistic), beam width,
  axial ratio, the band it covers (3/4 to 4/3 of a wavelength around), and the quarter-wave strip that matches its
  140 Ω to 50 Ω, with a build spec to copy. Wound like a screw thread it is right-hand circular; a dish reverses
  that, so a dish feed is wound the other way.
- **📉 Antenna analyser:** sweeps an antenna or cable with a NanoVNA (NanoVNA-H, -H4 or NanoVNA-X on USB; WebSerial
  in Chrome or Edge) or the demo analyser. *🔍 Analyse antenna* measures everything the NanoVNA covers in one click
  and says in plain words what the antenna is tuned for (also `rustsdr antenna`, and the MCP tool `analyse_antenna`);
  the sweep and its charts are on the *Sweep* tab, the calibration on *Calibrate*.
  It also works with no analyser at all: *Use the radio* sweeps your own SDR on a
  return-loss bridge fed by a noise source (SWR and return loss, calibrated with an open or short and a 50 Ω load;
  the demo radio has a noise bridge scene), and two coherent receivers on the bridge add the phase. It shows
  SWR, return loss, R and X, a Smith chart, the cable length and faults in
  time domain, markers with the impedance and the series L or C, the resonance and the 2:1 and 1.5:1 bandwidth, a
  kept reference trace, the analyser's own calibration or a short/open/load calibration made here and kept per span,
  and Touchstone and CSV files. The analyser sends a weak test signal into the antenna, so it sweeps only when you
  click. Details in [vna.md](vna.md).
- **🔭 Sky:** a sky map from your location and the time: the Sun, the Moon, bright stars, strong radio
  sources (Cassiopeia A, Cygnus A, the Crab…) and the satellite picked in the Map. Click one to make
  it the target. *Control a rotator* (off by default, desktop, under *More rotator settings* in Simple mode) turns an antenna rotator through
  Hamlib's rotctld, or a Yaesu GS-232 or SPID Rot2Prog controller on a serial-to-network bridge, at
  the address you type: *Go to target*, *Track the target*, a typed azimuth and elevation, and
  *Stop*. A controller on a USB serial port is reached through rotctld.
- **📈 SID chart:** logs the selected receiver's level once a minute over the day, with daylight at
  your location shaded and yesterday behind it, to catch the sudden jumps a solar flare gives on a
  VLF transmitter (GQD, DHO38, NAA…). Saves as CSV.
- **🔧 Workbench:** work out what a signal is. Its *Analyse* page does it in three steps:
  1. *Open a recording* (WAV, SigMF, .sdriq or raw; read in pieces, never whole), pick one from
     *Recent* in the recordings folder (desktop), or *Capture from receiver* (a level trigger keeps a few
     seconds of the selected receiver's channel each time a burst starts). *Try a demo signal*
     makes a short 868 MHz recording in memory to try the page without a radio.
  2. *Pick a signal.* Every emission is found and boxed in the overview (wheel zooms time, Ctrl +
     wheel frequency, drag pans, double-click zooms to a box, F or *Fit* shows it all) and listed
     in a sortable table. Emissions that look like one emitter are grouped ("868.30 MHz · 2-FSK ·
     38.4 kBd · 12× every 60.0 s"), and a group whose members carry the same bits is marked.
  3. *Read the card:* the class and how sure, the alternatives, the centre, 99 % and -26 dB
     bandwidths, SNR, symbol rate, shift or deviation, levels, PSK order and EVM, coding, preamble
     and sync word; why; the bits and hex with preamble and sync marked; and what may use it: the
     decoders for the band run on the emission (and the 433/868 MHz identifier), the services and
     band plan at that frequency, how often the Monitor heard it, and Signal ID wiki matches (desktop)
     (*Download Signal ID wiki* when it is not there yet).

  Under the card, the modulation views of the analysis: spectrum with the occupied bandwidth,
  envelope, frequency or phase over time with the symbol clock, constellation, eye, histograms,
  power spectra (x², x⁴, x⁸), cyclostationary spectrum and autocorrelation. The arrows move
  between emissions, Enter analyses again. *Export report* (Markdown and JSON) and *Export
  emission* (SigMF with the report as its annotation) save into the recordings folder's
  `Analysis` folder (the browser downloads them); *Send bits to Protocol* hands the bits on; *Analyse all* runs in the
  background. When the automatic analysis is wrong, *Measure by hand* has the manual tools: a
  channel dragged over the signal with its amplitude, frequency, phase and I/Q traces and a
  slicer, cursors over N symbols for the symbol rate, demodulation in 2 or 4 levels or as BPSK,
  QPSK or 8PSK, exports of the span, and *Re-analyse with these settings* for your own centre,
  width, class or rate.

  The *Protocol* page lines up the messages of one device: 433/868 MHz transmissions no decoder
  reads (*Open in the workbench* on a *Not decoded yet* group), a Flipper Zero `.sub` RAW file, a
  URH bit export, or bits from the Analyse page. The demodulation (NRZ, PWM or PPM) is found from
  the newest burst and can be changed; a decoding chain (NRZ-I, Manchester, invert, LSB first,
  repetition, cuts, substitution, CC1101 PN9 or your own LFSR whitening) runs on every message;
  the messages line up on their sync word with the changing bits in yellow; *Find fields* marks
  preamble, sync, length, address, counter, checksum and data; the checksum finder tries common
  CRCs, sums and XOR, then every CRC-8/16 polynomial. On the ISM bands a capture says what the
  433/868 MHz identifier makes of it and, pressing a remote's button twice, whether its code is
  fixed or rolling; the bits of a rolling code are never shown or kept. Nothing here makes a
  signal to send.

  The *Aircraft Doppler* page (desktop) works out where an audio recording was made from the
  propeller aircraft and helicopters it caught; see [Aircraft Doppler](#aircraft-doppler-where-a-recording-was-made).
- **🔑 Decryption keys:** wM-Bus and Z-Wave devices you own can be decrypted with a key you enter
  per device. In a decoder's device list, every encrypted row has a **Key** button: it opens a key
  field under the row (a meter's key, a Z-Wave or Thread network key, a Bluetooth sensor's bindkey,
  a tado° system's network key), says where to find that key, and once saved shows *Key saved* and
  whether it decrypted or is the wrong key. Rows show "device #N", not addresses, so a Bluetooth or
  tado° key is kept by the device's stable ID (a hash of its address under this install's own salt)
  and listed under Decryption keys by protocol, "device #N" and the ID's first digits. LoRa Meshtastic/MeshCore channels decrypt only with keys you add to the decoder's
  settings (`meshtastic_keys`, `meshcore_keys`); there are no built-in keys. Mesh nodes show as
  *Node #N* (MeshCore path hops as *Repeater #N*), positions are rounded to about 1 km, and mesh
  frames carry no raw payload hex. The keys list keeps the 2000 devices heard most recently.
- **Transmit (JS8 and FT8/FT4):** through your own transceiver (rigctld, which RustSDR can start
  with your rig's serial settings and PTT on CAT, DTR or RTS; a PTT command; or VOX with a sound
  card), inside the bands your licence allows (`config/transmit-bands.json`, built in). With CAT,
  split (Rig or Fake It) keeps the audio at 1500–2000 Hz. A message goes out only when you click
  *Send*; Enter does not send. While a JS8 message goes out you can keep typing at the end of the
  box: each frame is built just before its slot, so the added text joins the message until its last
  frame (JS8Call's typeahead); a command with a checksum (`MSG`, relays, `QUERY`) locks the box until
  it has gone out. Without CAT you first tick, once per session, that your rig's dial is
  on the frequency shown. *Test PTT* keys the rig for one second without audio. See
  [TRANSMISSION.md](../TRANSMISSION.md).
- **Panadapter for your rig:** Settings › Transmit › Radio control › *Follow the rig's dial*
  (desktop) reads the rig's frequency from rigctld four times a second; whenever the dial moves,
  the radio tunes there with the selected receiver in the middle. It only reads the rig.
- **Callsign lookup:** right-click a callsign in the FT8, JS8, WSPR, APRS, CW, PSK or RTTY decodes,
  or in the JS8 call activity, and pick *Look up* to open its callbook page in your browser (QRZ.com
  by default; HamQTH, HamCall, your own page address or off in Settings › Network › Ham networks).
  Nothing is sent until you click.
- **Spot reporting (PSK Reporter, WSPRnet, JS8NET, APRS-IS):** Settings › Network › *Report what
  you hear* (each off by default, desktop) uploads the stations your FT8, FT4 and JS8 decoders hear
  to PSK Reporter (one UDP report every five minutes, each callsign once an hour), your WSPR decodes
  to WSPRnet, your JS8 decodes to JS8Call's JS8NET (once a minute), and the locators stations send
  to `@APRSIS` to APRS-IS as positions, under the callsign and locator you type there (the same as
  for Transmit). Two more JS8Call relays are there, each off by default: the APRS messages stations
  send to `@APRSIS CMD` (`:ADDRESSEE:text`, only well-formed ones, each once per 10 minutes) go to
  APRS-IS; and APRS-IS messages for a station your JS8 decoder heard in the last hour show in the
  JS8 inbox as a relay (`@APRSIS MSG TO:CALL text DE SENDER`), sent by radio only when you click
  *Send* (no acknowledgement is sent for the station). Nothing else is sent by radio.
- **Home Assistant (MQTT):** Settings › Network › *Send detected devices* (off by default) sends
  the devices the decoders read to your MQTT broker; Home Assistant finds them by itself (MQTT
  discovery), remotes and buttons as device triggers. That includes 433/868 MHz sensors and tyre
  sensors, meters you hold the key for, ORION water meters, MAX!, Homematic, KNX RF and PCA 301
  devices (Homematic buttons as device triggers), ANT+ sports sensors, MySensors nodes and
  Bluetooth devices, heard by the SDR or by this computer's own Bluetooth: sensors, scales and heart-rate straps with their readings (body readings too),
  and tags, trackers, phones and watches with their signal level (`rssi_db`), so Home Assistant sees
  when they are near. Phones change their Bluetooth address every few minutes, so each change turns
  up as a new device; RustSDR does not try to follow them, and they go unavailable after an hour:
  deny or forget them. *Also send aircraft, drones and balloons* (off by default, as a busy sky is hundreds of
  devices) sends every 10 s each aircraft, Remote ID drone and radiosonde heard in the last minute as a
  `device_tracker` on Home Assistant's map (`source_type: gps`, position, altitude, speed, heading,
  callsign, squawk or UAS ID as attributes on `…/attributes`) with altitude and speed sensors, by
  its ICAO address or UAS ID; a drone operator's position goes along when sent, rounded to about
  1 km unless *Show operator positions* is on. New devices are announced only for 30 minutes after
  switching on or after *Announce new devices*; later ones wait in the list for *Allow*, *Deny* or,
  after a battery change, *Same as* the old one. *Forget* removes a device from Home Assistant.
  Bluetooth, ANT, nRF24 and home automation devices go by a salted hash, never their address, and
  need their decoder (or this computer's Bluetooth) started after sending is on. The presence
  counter is not sent. The password is kept with the other secrets. Text readings whose values the
  decoder lists (a thermostat's mode, a window open or closed) are `enum` sensors with their
  options; other text stays plain text. *Use TLS* encrypts the connection (port 8883 unless you
  give one) and checks the broker against the system's certificates, or against the CA file you
  give for a self-signed broker.
  *Also send raw 433/868 MHz signals* (off by default) publishes OOK bursts no decoder recognised
  (optionally all) to `<prefix>/rf/raw` in Home Assistant's `radio_frequency` form: `timings` in
  signed µs (gaps negative), `frequency`, `modulation: "OOK"`. Home Assistant's own radio_frequency
  receivers come from ESPHome or Broadlink adapters, so this topic is for automations or a future
  MQTT receiver; RustSDR does not pose as an ESPHome device.
  A weather balloon's burst goes once per balloon to `<prefix>/sonde/burst` (not retained, no
  discovery: an event, not a device): `kind: "sonde_burst"`, `name`, `model`, `serial`, `alt_m`,
  `lat`, `lon` and the sonde's own `time_utc` where it sent them.
- **🏠 IoT devices** (☰ menu, desktop): switch your own MQTT devices and read sensors over the
  broker above. A switch is a name, a command topic and its ON and OFF payloads (`ON`/`OFF` by
  default, which suits Tasmota, Shelly, Zigbee2MQTT and Home Assistant MQTT switches), with an
  optional state topic whose last message shows live. A sensor is a state topic and a unit; its last
  value shows with the time it arrived. Topics are exact (no `+` or `#`). A command is published
  only when you click *On* or *Off*: nothing is sent by itself, there are no rules and no schedules.
  While MQTT is off or not connected the tab says so and the buttons are disabled. The devices are
  kept in the settings.
- **Pager rules** (Settings › Network › *Watch list on decodes*, rule type *Pager*): match POCSAG
  and FLEX messages by capcode (numbers and ranges, `1234, 2000-2099`; empty for any) and/or text
  the message contains (`*` for any run, case ignored). Each rule sends its matches where you tick:
  a notice, the computer's speech reading the capcode and message, a JSON message (`capcode`,
  `protocol`, `function`, `text`, `freq_hz`, the rule) on an MQTT topic of its own, and the phone
  push set up below the rules. Like every watch rule it reports at most once per quiet time.
- **Digital-voice rules** (same list, rule types *Talkgroup*, *Radio ID*, *Talkgroup tag*,
  *Emergency call*, *Words said*): a DMR, P25, NXDN or dPMR talkgroup or radio (IDs and ranges,
  `238, 9000-9099`), a talkgroup whose Directory tag or category matches (case ignored), any call or
  control message with the emergency flag, or words and phrases (comma-separated) in a transcribed
  receiver's speech (💬 on the receiver). Each rule plays its own sound (beep, double beep, rising,
  siren or none) and reports like the others: a notice with the protocol, talkgroup and caller and
  their names, an MQTT `watch_hit`, the phone push, and the *Webhook* below the rules if you typed
  one (JSON `text`, `rule`, `line`, `freq_hz`, posted for every rule's report).
- **🔌 Bench instruments (SCPI)** (☰ menu, desktop): talks to a signal generator, spectrum
  analyser or power meter on the network over SCPI (LXI raw socket, TCP port 5025; type `host` or
  `host:port`). Type a command and press Enter or *Send*: a command with `?` waits up to 3 s for its
  reply, which shows in the log. Two helpers: *Signal generator to …* sends `FREQ` (the selected
  receiver's frequency) and `POW` (the level set beside it), leaving the generator's RF output as it
  is; *Read the spectrum analyser's marker* asks `CALC:MARK:X?` and `CALC:MARK:Y?`. Each click opens
  a connection and closes it afterwards; nothing connects until you click.
- **🔢 Big frequency display** (☰ menu): the selected receiver's frequency in big digits as a
  tab, readable across the room, with its mode and filter. On the desktop, *Speak the frequency
  when it settles* says it aloud (e.g. "145.5 megahertz") once it has stayed put for a second, with
  the computer's own speech: `say` on macOS, System.Speech on Windows, `spd-say` or `espeak` on
  Linux if installed. It keeps speaking while the tab is closed.
- **📊 Packet error rate test** (☰ menu): measures a link with packets from another transmitter
  or from the HackRF. Start the decoder for them (APRS, an ISM sensor, pagers…), type a pattern
  every test packet carries (a callsign, a comment, a sensor id), how many packets are sent and how
  often, and click *Start* as the first one goes out. The tab counts the decoded frames containing
  the pattern against the packets sent so far and shows the PER. A transmitter that repeats each
  packet (many ISM sensors send two or three copies) counts every copy that decodes. On the desktop,
  **📶 Send test packets…** fills the Transmit tab with those packets as APRS or POCSAG (a
  `repeat:` signal; the interval grows to fit a packet longer than it) and opens it; the count
  starts when it goes on air. Nothing is sent from this tab: the packets go out only after Enable
  transmit and Send there, through the same gate, so a test longer than the timeout (60 s unless
  raised, at most 600 s) or the segment's duty cycle is refused.
- **🌐 Connections** (☰ menu, desktop): one tab listing every network server and client RustSDR
  can open, with its state and address: the rigctl server, UDP and TCP audio, the assistants (MCP)
  endpoint, GSMTAP to Wireshark, the transmit rig's rigctld, MAVLink telemetry and RTP video, the
  bench instrument, and radios over the network (rtl_tcp, rustsdr-node) in any source tab. It only
  shows what the features themselves have open; each is switched on where it lives. One-off
  downloads (space weather, Signal ID, licence registers) are not listed.
- **Stations:** the list of stations a decoder heard belongs to that decoder: starting another clears
  it, and it keeps the 2000 heard most recently.
- **When something breaks:** a decoder that crashes is removed with an error, and the radio carries
  on. Commands sent while a sweep has the radio are queued and applied when it comes back (only the
  newest tune, sample rate and device settings); if opening a radio fails meanwhile, the sweep keeps
  it. Switching source removes the old source's receivers and decoders. An RTL-SDR's bias tee is
  switched off when it opens and when it closes.

### 📟 Packet BBS (a radio BBS gateway)

Tools › 📟 Packet BBS lets packet radio stations call a BBS over the air: they connect (AX.25,
1200 baud AFSK or 9600 baud G3RUH on FM) to your callsign-SSID, and RustSDR opens a telnet connection for each caller
to a BBS on your computer or network. Other packet programs can use RustSDR as a KISS TNC on
127.0.0.1:8001. It transmits only through your own rig, and only while you have armed it.

1. **The BBS.** Any telnet BBS works; [OxideBBS](https://github.com/sphildreth/oxidebbs) is a Rust
   one. Set it up with `oxidebbs-server setup`, keep `[telnet] enabled = true` and
   `bind = "127.0.0.1:2323"` in its config, start it with `oxidebbs-server serve`, and check it with
   `telnet localhost 2323`. Radio is slow: when a caller is asked for a terminal, the C64 / 40-column
   or a plain profile keeps screens short. RustSDR's *Plain text* setting (on by default) also strips
   ANSI colours and turns CP437 box drawing into ASCII.
2. **The rig.** Settings › Transmit: your callsign, *Radio amateur* licence, and the rig: Hamlib
   `rigctld` (RustSDR sets the dial and FM and keys PTT) or VOX (you set the dial and FM yourself and
   tick that it is on the frequency). Wire the rig's data port to a sound card; set the audio level
   low and raise it until the deviation is right (about 3 kHz).
3. **The channel.** Pick a packet channel from your national band plan's packet segment. 144.800 MHz
   (and 144.390 in North America) is APRS: never use it for the BBS, and RustSDR refuses it. The whole
   12.5 kHz channel must lie in an amateur band your licence allows. For **9600 baud**, wire the rig's
   9600 data port (not the microphone and speaker) to a 48 kHz sound card; the whole 25 kHz channel
   must lie in a band on 2 m or higher.
4. **Receive** from an SDR receiver in NFM on that channel (select it before starting) or from the
   rig's sound card.
5. **Start the station**, then tick *Radio BBS gateway: answer callers automatically*. A bar across
   the top shows that it is armed (red while transmitting); its **Stop** releases PTT at once and
   ends every session. The arm switch is never saved.

Callers get a line with your station's callsign first, then the BBS. A caller's CR becomes the
telnet line end and the BBS's lines end in CR on the air; telnet options are refused. When the BBS
closes, the caller is disconnected, and the other way round; a session with no traffic for the idle
timeout (10 min) ends. At most 2 callers at once by default; an allow list and a deny list take
callsigns without SSID. The transmitter is never keyed longer than 10 s at a time nor more than 50 %
of any 10 minutes (adjustable), never while another station is sending, and is locked out after
3 failed rig operations in a row. Every transmission is listed with time, frequency, length and
destination. *Dry run* writes the audio to `packet-bbs-dry-run.wav` in the settings folder instead
of keying. See [TRANSMISSION.md](../TRANSMISSION.md).

Three more settings, all off by default, all transmitting only while armed and under the same limits:
*Modulo 128* accepts AX.25 2.2 extended links (SABME, then XID to agree the window, info length,
T1 and retries), which help at 9600 baud; callers that do not ask for it get the usual link.
*Digipeater* repeats frames whose next hop is your gateway's callsign-SSID, marking that hop done.
*ID beacon* sends a short UI frame to `ID` with your callsign-SSID and a text, never more often than
every 10 minutes.

### 📶 Transmit (HackRF, for learning)

Tools › 📶 Transmit sends test signals from a HackRF, through the same gate as `rustsdr transmit-sdr`
(see [TRANSMISSION.md](../TRANSMISSION.md)). Tick **Enable transmit** first: it is for this session
only, never saved. Pick the mode: *conducted* (a dummy load, a cable with at least 40 dB attenuation
or a shielded box; gain at most 20 dB, amplifier off), *SRD* (the licence-free segments, with your
antenna's gain in dBi; the gain is capped and the duty cycle counted) or *amateur* (your callsign
from Settings › Transmit; put a filter for the band on the HackRF). The tab takes three steps: how it
is sent, what to send, then Enable and Send. Set the frequency, power (the gain; the cap for this plan
shows beside it) and length; the sample rate, timeout and dry run are under *More transmit settings*
in Simple mode. Set the signal: pick one from the
list (the test signals, voice from a WAV file or from the microphone, CW, RTTY, PSK31, FT8, FT4, JS8, WSPR, SSTV, APRS,
POCSAG, a message repeated N times with GAP_S seconds of silence after each as
`repeat:N,GAP_S,SIGNAL`, which the Packet error rate tab's 📶 Send test packets… fills in, one of
your own recordings, or a flowgraph saved with a Radio sink as `flow:FILE`, which the Flowgraph
tab's 📶 Send graph… fills in) or type it as for `--signal`. `am:mic`, `nfm:mic[,DEV]`, `wfm:mic` (mono),
`usb:mic` and `lsb:mic` send your default sound input live, with the same filters as from a file, until
Stop or the length (the tab only, not `transmit-sdr`); loud sound is clipped. A message sends for its own
length, shown in the tab, with a warning when it is longer than the timeout (long SSTV modes need a
higher one). FT8, FT4, JS8 and WSPR start when you click, not at the next slot: click on a slot
boundary. The gate's verdict shows as you change anything: the segment it lies in, or why it is
refused. Aviation, marine, 406 MHz, GNSS and mobile-network bands are refused in every mode.

**Send** is a click only; assistants cannot send. While it sends, a red **ON AIR** bar runs across
the app; its **Stop** (or Esc) turns the transmitter off at once. A receiver on the same HackRF lets
go of it and takes it back after; other radios keep receiving. Every transmission is listed with
its time, frequency, width, mode, gain and length. **Dry run** writes the exact cs8 IQ to a file
instead (`transmit-dry-run.cs8` in the settings folder unless you name one); a dry run does not
count against the duty cycle. The demo radio can stand in for the HackRF: it takes the samples and
sends nothing. The browser build cannot transmit yet.

### 🔀 Flowgraph

Build your own receiver from blocks, the way GNU Radio does, and run it on a receiver (🔀 Flowgraph in the rail).

**How the Flow tab works.** A graph is a chain of blocks that each do one job to the signal: pick
out a channel, demodulate it, find the bits, show or play the result.

1. **Blocks:** click a name in the palette on the left to add it; hover a name first to read what
   it does. Most graphs start with Receiver IQ (the radio's signal) and end in Audio out, Text out,
   a decoder or a probe that draws what it sees.
2. **Dots:** the dots on a block's left side are its inputs, those on the right its outputs. Their
   colour says what flows: complex IQ (the radio signal), real samples (audio or a level), bits, or
   packets (whole frames). Only dots of one colour connect. Hover a dot to read what it carries.
3. **Dragging:** drag from an output dot to another block's input dot to connect them; click an
   input dot to disconnect it. Drag a block to move it, the background to pan. If a block's input
   is left empty, the line under the toolbar names it and says how to fix it.
4. **Parameters:** click a block to see, on the right, what it does, what it takes and gives, and
   its settings; hover a setting's name (the small ?) for what it changes and a typical value.
5. **Variables (x=):** ➕ Variable adds a named value with a slider, a choice or a box. Press
   **x=** next to a number to type a variable's name or arithmetic such as `rate / 4` instead;
   moving the slider then changes every block that uses it, live. **123** turns it back into a
   plain number.
6. **Run on receiver:** ▶ Run on receiver runs the graph on the selected receiver's signal, as its
   decoder; drag the receiver to retune. Changes take effect while it runs.

- **Blocks:** pick one in the palette on the left: Receiver IQ, a signal or noise source to try a
  graph without a signal, and File source (a SigMF, WAV or raw recording); filters (low-, high- and
  band-pass, band-reject, frequency-translating and interpolating FIR, IIR, FFT low-pass, RRC, IQ
  balance, Hilbert and more); AM, FM, PSK and FSK demodulators, AGC (real and complex), squelch,
  AFSK tones; sync blocks (FLL band-edge, Symbol sync with Gardner or Mueller-Müller, Costas loop
  for BPSK, QPSK and 8PSK); math and stream tools (add, multiply, FFT, Goertzel, delay, head, keep 1
  in N, interleave, selector and more); clock recovery, binary and PSK slicers, NRZI, HDLC, access
  code, descrambler, differential decode, pack and unpack; Viterbi, Reed-Solomon and CRC check;
  Audio out, Text out; and the Scope, Spectrum, Constellation, Eye, Histogram, Bit raster and Number
  probes. Also a PLL, CTCSS squelch, a feed-forward AGC, a CPM demodulator for GMSK, MSK and
  M-level CPFSK, polyphase clock sync, a constellation decoder (BPSK, QPSK, 8PSK, 16QAM, hard and
  soft bits), repack bits, symbol maps, a header/payload splitter, a baud estimator and x², x⁴, x⁸,
  and SigDigger's inspectors: the cyclostationary product (its spectrum shows lines at the symbol
  rate), the drift inspector (the carrier's offset over time) and the power inspector (dBFS over time),
  a CMA equaliser and a symbol recorder (records symbols, shows them as a raster and saves them as text).
  For wide inputs: a frequency-translating FFT filter and a polyphase channelizer (N channels at once).
  A coherent CPM demodulator (a trellis, better than the discriminator in noise) and a header/payload
  demux on samples, steered by stream tags.
- **Decoders as blocks:** the Decoders group lists every decoder; one is a block that takes IQ, so
  a filter, AGC or shift can go in front of it and one receiver can feed several. What it decodes
  shows in its usual view (the APRS list, the ships, the pagers …), its sound comes out of its
  output. Give it at least the rate it needs (Receiver IQ's rate). The group also has the protocol
  halves of the simple decoders: APRS and AIS from frames, POCSAG from bits, RTTY from levels,
  ADS-B from magnitude, NOAA APT from the envelope, ISM devices from on/off levels and MDC1200,
  FleetSync and end-of-train bursts from FFSK soft bits.
- **Open as flowgraph:** the 🔀 Open as flowgraph button on the APRS, ISM, pager, RTTY, AIS,
  DTMF & selective call (FFSK) and weather-satellite cards (and Examples ⏷ › Decoders as flowgraphs, also with NFM, AM, SSB and
  ADS-B) shows the decoder's signal processing as blocks, ending in its protocol block. It decodes
  what the decoder decodes; probes show each step. The ISM graph has a slider for the pulse level.
- **FEC on your own code:** a trellis decoder (Viterbi, or BCJR with soft bits out) on a trellis
  you type in (next state and output per state and input), an LDPC decoder on your parity checks,
  and the 5G polar decoder.
- **Script blocks:** Script (samples) and Script (bits) run a small function you write in
  [Rhai](https://rhai.rs) on each run's input: `x` is the samples (or bits), `rate` their rate,
  `state` a map kept between runs, and the last value is the output (`x.map(|v| v * v)`). Scripts
  cannot reach files or the network; a run that takes longer than its time limit or builds
  something too large is stopped, and the block says why in Text out. They run in the browser too.
- **File sinks and the time probe:** File sink writes complex or real samples to a raw or WAV file
  (desktop only). The time probe shows up to 4 traces held still by a trigger: a level crossed
  rising or falling, or a stream tag.
- **Impairments, OFDM and wavelets:** the Impairments group spoils a clean test signal on purpose
  (Add noise at a set level, Frequency offset with drift, Sample-rate offset in ppm, IQ imbalance
  with DC offset, Multipath echoes), so you can see how much a receiver graph copes with. The OFDM
  receiver reads a many-carrier signal given its FFT size, cyclic prefix, carriers and pilots, and
  Wavelet denoise (Haar or Daubechies) cleans a noisy level while keeping its edges.
- **Socket sinks:** UDP sink and TCP sink send samples, bits or frames to another program, such as
  GNU Radio, as 32-bit floats or raw bytes (desktop only). Nothing connects until the graph runs.
- **Filter designer:** give the type, edges, transition width, ripple and attenuation; it designs
  a windowed (Kaiser, Hamming, Hann, Blackman) or equiripple filter with the fewest taps that meet
  them, and shows the taps and the response under its parameters while the graph runs.
- **Wiring:** drag from an output dot to an input dot. Dots are coloured by what flows: complex IQ,
  real samples, bits, or frames; only the same kind connects. Click an input dot to disconnect it.
  Drag a block to move it; Delete or 🗑 removes the selected one.
- **Parameters:** click a block to change its parameters on the right. **x=** turns a number into
  an expression of the graph's variables (such as `rate / 4`).
- **Variables:** ➕ Variable on the right adds one, with a slider, a choice or an entry; moving it
  while the graph runs retunes the blocks that use it.
- **Sub-graphs:** put Pad in and Pad out blocks in a graph and save it; 📂 Graph as block… adds it
  to another graph as one block, its variables as its parameters.
- **Bursts and tags:** Squelch marks where a burst starts and ends; Wpcr finds the bit rate of each
  burst by itself, Burst to PDU cuts it into a frame, and IL2P reads IL2P packet radio.
- **📂 Import .grc…** opens a GNU Radio Companion flowgraph. Blocks with no match here become
  placeholders, listed on the right; the graph runs once they are replaced or deleted.
- **Examples ⏷:** an NFM receiver that plays its audio, AFSK1200 packet radio that lists AX.25
  and APRS frames as text, and "QPSK by hand", which demodulates an unknown QPSK signal step by step
  (AGC, FLL, RRC, symbol sync, Costas) into a constellation, a histogram and a bit raster: set the
  baud in the FLL, RRC and Symbol sync blocks to the signal's. **Open** and **Save** keep a graph as a JSON file.
- **▶ Run on receiver:** the graph runs on the selected receiver's signal, as its decoder: another
  decoder on that radio stops, the receiver's own sound is muted, and dragging the receiver retunes
  the graph. While it runs, changes take effect at once. Probes draw inside their boxes, Text out
  lines appear on the right.
- **▶ Run on marked signal:** mark a signal in the waterfall (Option or Alt + drag, with Settings ›
  Keep the last minute of radio on) and pick *Run the flowgraph*: the graph runs over the marked
  IQ, centred on the box, as fast as it goes, without holding up the app (on its own thread, or in
  the browser's radio worker). After a change, *Run on marked signal* runs it again.
- **Inspect in flowgraph:** in Identify, after a signal is measured, 🔀 Inspect in flowgraph opens a
  graph that takes it apart step by step: PSK (AGC, RRC, symbol sync, CMA equaliser, Costas,
  constellation), FSK or on/off (demodulator, clock, slicer), each ending in a symbol recorder,
  and runs it on the captured signal.
- **Probes inside decoders:** the 🔬 Probes inside box on the DMR and digital voice, AIS, DVB-T and
  DAB cards shows what the decoder sees: the eye of DMR's four levels and of AIS, the constellation
  of DVB-T's cells and of DAB's symbols before deinterleaving, drawn as the flowgraph's probes. Off,
  they cost nothing.
- **Transmit blocks:** the Transmit group has Transmit signal (anything the Transmit tab sends:
  test signals, voice from a WAV file, CW, RTTY, PSK31, FT8, FT4, JS8, WSPR, SSTV, APRS, POCSAG),
  AM and FM modulators and Radio sink. Run on a receiver, a graph never transmits: Radio sink says
  so in Text out. **📶 Send graph…** (desktop) opens the graph in the Transmit tab as `flow:`, and
  only that tab sends it: the same gate, Enable transmit, a click on Send, the ON AIR bar with Stop,
  the timeout and the log. Wire Transmit signal straight into Radio sink, at the transmit sample
  rate, so the gate checks the signal's own width; any other graph counts the whole sample rate as
  its width (so it only fits conducted mode or wide segments) and sends for the tab's Length. The socket sinks send data to
  other programs, never to the radio.

The same graph runs without the app: add a `flow` channel with the graph as its settings over REST
or MCP. The design is in [specs/flowgraph.md](specs/flowgraph.md).

## Watching bands

### 🛡 Survey › 📶 Band monitor

A page of the 🛡 Survey tab, one Start. *Listen with* picks the radio (a frequency band), this
computer's Bluetooth or Wi-Fi. A band that fits in what the radio sees at once is watched live and
the spectrum keeps running. A wider band, or *Drone links*, is swept: the spectrum and waterfall
then show the swept band, one line per sweep, receivers pause, clicks in that view do nothing, and
on Stop the radio comes back tuned to the band's centre. The tab shows a bar per channel, a level
chart, a frequency × time strip, the overnight watch and a signal log (the newest 5000): *By frequency*
(one row per channel: times heard, airtime, strongest, last heard, with harmonics and spurs folded under
their source), *Newest first*, or *Rings* (a dot per channel, nearer the centre when stronger, pulsing when
6 dB stronger within a minute). Filters above the log (under *More filters* in Simple mode): *Strongest at least*, *Continuous only* or
*Bursty only* (continuous: on air at least half the time between first and last heard, over 10 s or
more), *Only new* (first heard after you tick it), and signals you hid as known (right-click a row,
*Hide as known*) shown again or forgotten. *Pin to the top* (right-click) keeps a channel first and
shown whatever the filters. A signal's width is worked out again every 3 s from what was heard of
it, so one smeared sweep no longer keeps it wide, and a station first heard in pieces becomes one row. It alerts
when a signal gets 10 dB stronger within 60 s ("getting closer"). Presets include the TETRA uplink
(380–385 MHz: swept on an RTL-SDR, live on a Mini SDR at 8 MS/s), PMR446, marine, airband and every
amateur band. Opening the tab starts nothing; starting one monitor stops the others; a running
monitor keeps going when its radio tab is in the background. The band and kind you pick are not
saved between runs yet. The log can also sort by *busiest* (most airtime first).

On a swept band, *Conversation hunter* stops the sweep at each new burst: the selected receiver goes
there and stays while its squelch is open (with no squelch set, while the signal is 10 dB above the
noise) and a few seconds after, then the sweep goes on. Signals already on air when it starts, and
any that hold the squelch open for 30 s, are constant carriers and ignored. Its list shows each
frequency it jumped to, how often and how long it listened; *Lock out* skips one (kept for later runs
in `hunter-lockouts.json` in the settings folder), *Skip* sweeps on. With a second radio open in
another source tab, pick it under *listens*: that radio jumps to each burst and plays it while this
one keeps sweeping, so no burst is missed while you listen.
New signals on the 315, 433 and 868 MHz bands of a swept band get a label from the 433/868 MHz
identifier (a 0.25 s capture of each, three a sweep): the protocol's name, such as `newkaku`, or
"close to" one; never its codes. Signals it does not know are left to the drone-links classifier.
*IQ snippets of new signals* keeps 100 ms of IQ from each new signal (the newest 10, in memory), each
played as sound (AM or FM, as that band is listened to), saved as a sound WAV or saved as an IQ WAV.
Clicking a signal in the log or the timeline tunes the selected receiver there with the band's mode
and filter. The timeline shows the log with frequency up and time across, each signal at least a
second wide; scroll over it to zoom from 10 s to a day. Parquet export is not built: the only Parquet
writer for Rust is the large Apache Arrow crate.

### Scans

Every scan that borrows the radio runs on one engine: it sweeps each band, picks the channels
worth a look, listens on each and lists what it found as it goes, then gives the radio back where
it was. The FM station list (📻 Listen in broadcast FM, *Scan FM band*) sweeps 87.5–108 MHz,
looking 0.1 s at each part so a station in a quiet moment is not missed, and
lists each station with its RDS name and stereo. The pager, ACARS & VDL2, 433/868 MHz, Z-Wave,
Wireless M-Bus, LoRa, Bluetooth LE, Zigbee and nRF24 cards have *Scan bands*: they listen on every band of
the card (bands close together at once, such as the three European ACARS channels or the VDL2
channels) and list the bands where something was decoded; click one to start the decoder there.
The LoRa scan also counts the eight LoRaWAN channels of EU868 (867.1–868.5 MHz, SF7; counted only,
click one to tune there), the Zigbee scan visits all sixteen channels, 11 to 26, and the nRF24 scan all 126 channels, 0 to 125
(2400–2525 MHz), at the speed of the band picked on the card. Bluetooth and
Zigbee need 4 MS/s (a HackRF). On the FT8, WSPR, JS8, RTTY, SSTV, NAVTEX and DSC cards the scan
hops: it goes round the card's dial frequencies, a dwell on each (32 s for FT8 and JS8, 4 minutes for
a whole WSPR slot, 2 minutes for an SSTV picture), until you stop it, and the list keeps each band's
latest round. It only changes the dial; nothing is sent. JS8 also has *Band hopping* (decoder
Settings tab, JS8Call's station hopping list): a daily UTC schedule of dials, each with a note; when a
window starts the receiver moves there once (not while a transmission is queued; a dial you tune by
hand stays until the next window), and your rig follows when you send. The dial list on each
decoder card, with its descriptions, is yours to change in `decoder-bands.json` in the settings
folder ([config.md](config.md)). A band the radio cannot tune to is skipped
and listed with why under the button; a scan that could tune none ends with the reason instead of
"0 found". A narrow radio (the ATS-Mini) is tuned band by band in each band's mode (see its section).
The DAB, DVB-T, cell and FPV scans and the digital-voice survey run on the same engine, in the
browser too.

### Overnight watch

in the 📶 Band monitor, *Watch this range* (or right-click a signal) adds a
named range or channel to a watch list kept in the settings. Each item gets busy %, peak and mean
level and a transmission count per 1 s, 1 min and 1 h (kept 15 min, 1 day and 30 days in memory),
a trend chart, and an optional notice when it stays active; the swept range gets an occupancy
heatmap. A transmission ends only after 3 s of quiet, so a flickering signal counts once. *Week
grid* shows each item's busy % by weekday and hour; once a week of history is there, an item more
than twice as busy as the same hour in earlier weeks says *busier than usual* (and alerts once that
hour). Alerts also show as a desktop notification (macOS and Linux; untick to stop), and are posted
as JSON to a webhook only if you type its URL in (off by default). Rollups and the signal list
export as CSV. Writing the history to disk is off by default: a row per second is kept 7 days, then
thinned to a row per minute kept 90 days, then a row per hour kept for ever, in a compact binary
file per watched range in the settings folder; only frequencies and levels are stored.

### 🛡 Survey

One tab with four pages: 🔎 Room, 📌 Places, 📶 Band monitor and 💻 This
computer; a job keeps running whichever page is shown, and its page is marked ♦. *Sweep this room* sweeps the bands covert transmitters use
and lists what to look at; *Save as normal* / *Compare with normal* keep a place's normal RF picture;
*Tune radio* tunes to one signal and shows its strength (with an optional hot/cold beep); *This computer* lists what your own computer gives off,
with suggested frequencies to tune to first (pixel clocks of common screens, USB 2.0, Gigabit Ethernet, PCIe,
crystals, DDR4; config/tempest.json). It is for your own equipment and defensive testing only, and says
so on the page: never aim it at another person's devices; no captures of anyone else's emissions are kept. *Try them all* tunes to each suggested frequency the radio reaches in
turn, waits for the radio to settle there, runs the processor, screen or keyboard test on it and lists what each
one found; *Sweep from … to …* does the same in steps across a span (80 % of the view each, so a HackRF at
20 MS/s covers a wide span quickly). The keyboard test asks you to type and to stop in turn. Every test and
sweep draws a wide waterfall, one row per 2 s half and the steps side by side, with the bins that followed
the load in orange; click it to tune there. Two lab pages sit beside the load test, under the same notice:
*Screen* rebuilds the picture of your own monitor from a harmonic of its pixel clock (TempestSDR's method):
pick your monitor's mode and refresh rate, tune to one of the harmonics it lists, and it finds the exact frame
rate and shows a grey picture averaged over 16 frames. The pixel clock sets how much detail a given radio
bandwidth can resolve, so a high-resolution mode (a fast clock) needs a wide radio such as a HackRF at
10–20 MS/s to read clearly, while a low mode resolves on a narrow one. The leak is polarised: the antenna's
angle and position change the signal a lot, so try a few; a directional antenna with a low-noise amplifier and
a band-pass filter around the chosen harmonic raises both range and signal-to-noise. An adjustable *Low-pass*
smooths each picture row to lift weak video out of the noise. Common modes at 60 Hz and their pixel clocks (the app lists
the harmonics of the clock your radio can reach, strongest worth trying first):

| Mode | Pixel clock | Mode | Pixel clock |
|---|---|---|---|
| 640 × 480 | 25.2 MHz | 1680 × 1050 | 146.25 MHz |
| 1024 × 768 | 65 MHz | 1920 × 1080 | 148.5 MHz |
| 1280 × 720 | 74.25 MHz | 1920 × 1200 | 154 MHz |
| 1280 × 1024 | 108 MHz | 2560 × 1440 | 241.5 MHz |
| 1600 × 900 | 108 MHz | 3840 × 2160 | 594 MHz |

The demo radio has a test screen on 300 MHz. *Keyboard* is the lab exercise of arXiv 2509.00043 on your own
keyboard: tune between about 10 and 18 MHz, record templates by pressing each key when asked, and every
keyboard burst heard afterwards is normalised, its peaks found and its edge pattern matched against those
templates. Templates and pictures stay in memory for the session and are never saved, nothing is matched
against anything you did not record, and none of it can be started from the assistant endpoint or the REST API.
The report groups signals by service (else band), the ones to look closer at first and open; within a group,
neighbours within 200 kHz fold into one row and the ten oddest rows show. Each row reads frequency, what the signal probably is (and why it stands out), how strong in words (very strong, strong, moderate, weak) with its dB above the noise, then *Tune radio*, 📌 and *Hide as known* on the right; every detail is on hover. Harmonics, mixing products and the
radio's own spurs (a crystal comb, a spur at the same place in each tuning step even if some steps miss it,
a HackRF's spurs on a 625 kHz grid) fold under the signal they come from and do
not count as look closer. *Rings* shows each signal as a dot, the stronger the nearer the centre, around the
dial by frequency; click one to tune there. "Appeared during the sweep" needs two passes without it, then two
with it. The report has the same filters as the band monitor's log (under *More filters* in Simple mode): strongest at least (dB above the noise),
continuous only (seen in at least 80 % of its band's passes) or bursty only, only new (appeared during the
sweep, or new since normal when comparing), and *Hide as known*; 📌 pins a signal above the groups. Known and
pinned signals are shared with the band monitor and kept in the settings.

### Drone links (receive only)

the 📶 Band monitor's *Drone links* switch (or `rustsdr activity
--band 433|868|915|1.2G|2.4G|5.8G|5.8G-low`, or `--drone-links` with `--freq`) takes a 25 ms snippet
at each new signal and labels it: FHSS or LoRa control link, OFDM video/data link, analog FPV
video, Wi-Fi or unknown, with a confidence. Labels are hints, not proof. *Dwell* (`--dwell 0.25`)
stays 100–500 ms on each narrow signal and adds its packets and hops per second. An RTL-SDR reaches the
433–915 MHz and 1.2 GHz bands; 2.4 and 5.8 GHz need a HackRF, ideally at 20 MS/s. The analog TV
card's *Scan FPV channels* sweeps the 5.8 GHz bands R, A, B, E, F, L and 1.2/1.3 GHz once and marks
each busy channel analog or digital; click one to watch it. The same card sets the sound
carrier (off/5.5/6.0/6.5 MHz), noise reduction (1–4 frames), de-emphasis and deviation, and
records the pictures as a PNG sequence in Movies/RustSDR. Sources: [docs/specs/drone-links.md](specs/drone-links.md).

### Passive radar (receive only)

`rustsdr record --coherent kraken -f 98.5M --seconds 60 --out
fm.cf32` records two or more clock-shared RTL-SDRs (or a KrakenSDR), `rustsdr radar fm.cf32`
prints detections and tracks (`--adsb log --tx lat,lon --rx lat,lon` compares with aircraft,
`--doppler-only` gives a Doppler-versus-time waterfall for close movers). In the app, the Decode
tab's *Passive radar* card (or opening such a recording) shows the delay-Doppler map live, with
detections, tracks and the ADS-B aircraft this tab decodes. With two receivers on a GSM base
station's carrier (850, 900, 1800 or 1900 MHz downlink), the reference channel is rebuilt as the
clean transmitted carrier from its demodulated bits, so echoes and neighbouring carriers the
reference antenna also hears stay out of the map. Notes: [docs/specs/radar.md](specs/radar.md).

**HLK-LD2450 sensor** (desktop): the Radar tab's *LD2450 sensor* page reads this 24 GHz radar module
on a 3.3 V USB serial adapter (256000 baud) and shows up to three targets in a plan view with the
sensor's ±60°, 6 m coverage wedge, 1 m rings and about 5 s of trail each, with distance and speed;
*Turn 90°* draws it facing right for a sensor mounted on its side. The last frame is shown as JSON
(targets in mm and cm/s, and the raw bytes) and sent to MQTT on `<prefix>/ld2450`, at most twice a
second. RustSDR only reads the sensor's reports; the module transmits on its own.

### Radio astronomy and noise figure

The Decode tab's *Radio astronomy and noise figure* card opens a tab with three tools, all fed by the
spectrum (so they also work on a recording, and in the browser). Receive only. Notes:
[docs/specs/radio-astronomy.md](docs/specs/radio-astronomy.md).

- **Hydrogen line (21 cm):** hydrogen gas in the Milky Way at 1420.405751 MHz. You need a dish or horn
  (a 1 m dish or a can feed is enough to see the Milky Way), a low-noise amplifier at the feed (powered
  through the bias tee) and an RTL-SDR, HackRF or similar. *Tune to the hydrogen line*, pick the
  resolution and how long to average, and a baseline: *frequency switching* steps the radio off the line
  and back every 5 s and divides the two, so the receiver's ripple cancels; a *reference spectrum* is
  one you record with the antenna on empty sky (or a 50 Ω load). The plot shows the line above the
  baseline in % against radial velocity (radio convention, positive moving away) or frequency, with the
  strongest line's velocity. Tick *Correct to the local standard of rest* (needs your location on the
  Map, and the antenna's azimuth and elevation) to compare with sky surveys. *Save as CSV* writes every
  bin: frequency, velocity, velocity to the LSR, value.
- **Long spectrogram (Radio JOVE, VLF):** the selected receiver's band over up to 30 minutes, newest at
  the top, with its power as a strip chart. *Radio JOVE* tunes 20.1 MHz AM: Jupiter's bursts (mostly at
  night, with a 20 MHz dipole) and the Sun's (in the day). *VLF sferics and whistlers* tunes 0.3 kHz USB
  with 11 kHz bandwidth: lightning clicks and falling whistles. VLF needs a radio that tunes down to a
  few kHz (for example an SDRplay through SoapySDR) or an up-converter whose input reaches VLF (pick it
  under converters), an antenna well away from mains wiring, and patience; an RTL-SDR in direct-sampling
  mode stops near 500 kHz. A sound card works too: open `soundiq://NAME` with a VLF antenna on its line
  input (one channel gives a spectrum mirrored around 0 Hz). The same presets are in
  the channel list under *Radio astronomy*.
- **Noise figure (Y factor):** connect a noise source of known ENR to the radio's input and type its ENR
  table (`MHz dB`, one per line; kept between runs). With the gain fixed (automatic gain off), click
  *Measure: source off*, power the source, click *Measure: source on*. The table gives Y, NF =
  ENR − 10·log10(Y − 1) and the noise temperature at 16 points across the view. RustSDR does not switch
  the source; the source's off state is taken as 290 K.

### Bluetooth and Wi-Fi

The 📶 Band monitor can also listen with this computer's Bluetooth: each advertising device is a
per-session label (*BT #N*) with its kind, name and level; addresses are never shown or kept.
On macOS it can also listen with the Mac's own Wi-Fi (no dongle): it scans
for nearby networks every 15 s (a scan briefly takes the Wi-Fi link off its channel) and lists
each network as *Wi-Fi #N* (numbered per session; addresses are never shown or kept) with its
name, channel and level, alerting when one gets closer. macOS only gives network names and
addresses to apps with Location access: until you click *Allow Location access* (the app bundle
from `scripts/macos-app.sh` carries the `NSLocationUsageDescription` text), it shows the
strongest level per channel instead. Your location is never read or stored.

## Decoders

Every decoder runs from the Decode tab. On the command line, `--decode PLUGIN` runs a decoder next to the station and prints what it finds as JSON lines on
stdout (status stays on stderr), e.g. `rustsdr listen -d rtlsdr -f 446.00625M -m nfm --decode tones | jq`.

### Digital voice speech

the `digital` decoder (app: Decode › Digital voice and speech) plays the
speech of DMR, dPMR, NXDN and System Fusion (AMBE+2), D-Star (AMBE) and P25 Phase 1 and YSF voice
FR (IMBE), with a software vocoder (`crates/sdr-vocoder`). P25 Phase 2 (two-slot TDMA) voice is
decoded too (6000 Bd TDMA front end), as AMBE+2 on each slot. M17 voice plays through Codec 2
(3200 and 1600). DMR plays the slot with the current call, or slot 1, 2 or both. Encrypted calls
are marked and stay silent. *Save each call as WAV* (desktop, off by default) writes every call with
speech to its own 8 kHz WAV in the recordings folder's `Calls` folder, named
`<UTC start>_<protocol>[_slot<n>]_TG<group>|to<radio>_from<caller>.wav` (the `wav_dir` channel
setting). On the command line: `rustsdr listen -d rtlsdr -f 438.6125M -m nfm --volume 0 --decode digital`.

### Talkgroups and radios

click an ID in the call list to name it, give it a priority (with DMR
slot "Current call", the most important call on air is the one played) or lock it out (muted and
greyed, still listed). Only entries you set are saved, in the settings file; IDs merely heard are
forgotten when the app closes. Directory › Import reads DSD+ `.groups` / `.radios` files (DSD+
priority 50 = none, override HIGH = 1, L/O or a negative priority = locked out). Directory ›
Import CSV reads dsd-fme's `group.csv` (mode B = locked out), trunk-recorder's talkgroup file and
unit tags (regex unit IDs are skipped), a RadioReference talkgroup download and the app's own export,
with each talkgroup's tag and category; rows without a protocol column go under the protocol chosen
beside the button. Export CSV writes the directory with trunk-recorder's column names plus protocol,
system and kind (priority −1 = locked out). Directory ›
Download fetches RadioID.net's amateur DMR and NXDN ID lists and DMR repeater list (~25 MB, only
when pressed; Update asks for changed lists only) into `<config>/radioid/`: unnamed DMR/NXDN IDs
then show a callsign and first name, Repeaters lists a country's repeaters (click one to listen on
its output and colour code) and marks them on the waterfall. On the command line:
`rustsdr radioid download`, `rustsdr radioid 2620001`; `--decode digital` and assistants (MCP) get
`from_name` / `to_name`. Data: RadioID.net.

### Scan list and survey (DSD+-style)

under the digital-voice card, the *scan list* tunes each
frequency in turn, dwells 2 s, stays while a call is heard (3 s hang time) and moves on; lines can
be locked out or tied to a protocol and colour code/NAC/RAN, and a DSD+-style list (one frequency
per line, `;` for comments and locked-out lines) can be imported. The list is kept in the settings.
*Survey* sweeps a band again and again, listens to each carrier for 1.5 s and names its protocol
from the decoder's syncs and frames; the table exports as CSV and any row goes onto the scan list.
The repeater list from RadioID.net has *➕ Scan list* too: it puts the repeaters shown (DMR, with
their colour codes) on the scan list.
NXDN, M17 and short dPMR bursts are only named once a frame decodes (their syncs are too short to
trust alone). Same survey from the command line: `rustsdr survey 438M 439M`.

### DECT cordless phones

Decode › *DECT cordless phones (base stations)* lists the base stations
nearby (as a code that changes every session), whether they support GAP and what else they
announce, busy carriers and slots, handsets in a call, signal level and whether a call switched
encryption on. Metadata only: no voice, numbers or handset identities, nothing decrypted. Needs a
HackRF (1880–1900 MHz is above the RTL-SDR's tuner); *Whole band* at 20 MS/s watches all 10
carriers in turn. The demo radio has two bases on 1888.704 and 1890.432 MHz.

### Radiosondes (weather balloons)

Decode › *Radiosondes (weather balloons)* decodes the common
Vaisala RS41 (GFSK, 4800 bit/s, 400–406 MHz): each balloon's serial, GPS position and altitude,
climb rate, battery and air temperature, with humidity and (on the RS41-SGP) pressure as
approximate readings. Balloons appear on the map and get a telemetry panel; positions are public
(it is a balloon) and shown in full. Frames are repaired with Reed-Solomon and checked with their
per-block CRC. Graw DFM-06/09/17, Meteomodem M10/M20, InterMet iMet-4/iMet-54, Meisei iMS-100/RS-11G,
Meteolabor SRS-C50, Meteo-Radiy MRZ-H1, Lockheed Martin LMS6-403, Changfeng CF-06 (600 bit/s),
Meteosis MTS01, Weathex WxR-301D, Changfeng GTH3, PS-B3 and the NCAR RD41 dropsonde are decoded too, with their temperature (and humidity, pressure and battery where the type sends them),
with no setting: every type's demodulator runs at once. RS92 gives its serial and frame number
only: it sends no satellite orbits, so no position. The demo radio has an RS41 ascending over the Øresund on
405.1 MHz, a DFM-09 on 405.3 MHz and an M10 on 404.5 MHz. Field layouts come from public
documentation (`docs/specs/sonde.md`).

### GSM cell info (broadcast only)

Decode › *GSM cell info* reads a GSM mast's public broadcast
(System Information on BCCH) and shows the network and cell it identifies: ARFCN, BSIC (NCC/BCC),
MCC/MNC, area (LAC), cell id, access parameters (T3212, RXLEV-ACCESS-MIN, CCCH config) and the
neighbour-cell ARFCN list, in a cell-info panel. It is strictly **receive-only and broadcast-only**:
it decodes only the unencrypted FCCH/SCH/BCCH/SI — never voice, SMS, dedicated channels or A5, and
there is no speech path in the code at all. It never decodes, shows, logs or exports any subscriber
identity (IMSI/TMSI); any Mobile Identity that a future statistics path might see is salted-hashed
with a per-run key (discarded at exit) or dropped at the point of parse, and the pcap writer refuses
any paging (PCH) frame. This is the same boundary `cellscan` respects. Decoded SI blocks export to a
Wireshark-readable **.pcap as GSMTAP**, built when you click Save (native `LINKTYPE_GSMTAP_UM`, or an Ethernet-wrapped mode so
one file can also carry other RustSDR decoders on UDP ports) and can stream live to `127.0.0.1:4729`
for Wireshark's `gsmtap` dissector. The GSM physical layer and coding are reused from `cellscan`; the
demo radio has a cell on 947.0 MHz. Built from 3GPP specs; the neighbour-list parse covers the
bitmap-0 format and is round-trip-verified, not yet checked off-air.

### DRM (Digital Radio Mondiale)

Decode › *DRM (Digital Radio Mondiale, shortwave)* plays DRM30
digital shortwave/medium-wave broadcasts (robustness modes A–D). It shows the station label, country,
service list and the station's text message, a live QAM constellation with MER/SNR, and the detected mode. AAC and HE-AAC audio
decode through the vendored faad2 (as DAB+ does), xHE-AAC (USAC) through the vendored libxaac;
the browser build has no DRM sound. Because DRM is below 30 MHz, a plain RTL-SDR needs its
direct-sampling mode (Settings › Device) or an upconverter — the Blog V4 has one built in. The demo
radio has a station on 3965 kHz. The cell tables and coding follow ETSI ES 201 980 (ported from
SDRangel's `modemdrm`), and it decodes on-air recordings in modes A, B and C. Hierarchical 64-QAM is
not decoded. Built from `docs/specs/drm.md`; not DMR.

### Satellite navigation (GNSS)

Decode › *Satellite navigation (GPS + Galileo)* receives the GPS
L1 C/A and Galileo E1 navigation satellites on 1575.42 MHz (and, each on its own band, GLONASS L1OF
around 1602 MHz: the seven FDMA channels that fit in 4 MS/s, and BeiDou B1I on 1561.098 MHz) and works out your own position from
them. It acquires each PRN (parallel code-phase FFT + Doppler search), tracks it (DLL + FLL-assisted
Costas PLL), decodes the navigation message, computes satellite positions from the ephemeris, forms
pseudoranges and solves a least-squares position/time fix. The card shows a sky plot of the
satellites in view with their C/N0, GPS and Galileo distinguished, a clock/time panel (GPS week and
time of week, UTC, DOP, clock bias, fix status) and the fix on the map. L-band needs an **active
antenna with a bias tee** — turn the receiver's `bias_tee` setting on, or the satellites are too
weak to acquire. The fix is your own location: it is shown in full in the live UI, but any MCP or
CLI output rounds it to about a kilometre, like operator positions. The demo radio has a set of GPS
and Galileo satellites on L1. Built clean-room from the signal standards and public GNSS textbook
material (`docs/specs/gnss.md`); the GPS navigation message follows the IS-GPS-200 layout. The first
fix takes about 30 s after a satellite is tracked (one pass of subframes 1–3). Galileo needs its
spreading codes, which the EU publishes in the Galileo interface document but which RustSDR may not
include: the *Download the Galileo codes* button (on the GPS decoder's card and its decoded view) fetches that document (about 5 MB) from the
European GNSS Service Centre and keeps only the code table in the settings folder. With them, Galileo
satellites are found, their I/NAV message is decoded and they count in the fix. GLONASS corrects
single bit errors in its strings and is tested on synthetic signals only. BeiDou B1I reads the D1
message of the MEO and IGSO satellites (Neumann-Hoffman bit sync, BCH single-error correction,
CGCS2000 orbit constants, the clock shown in GPS time); the geostationary satellites' D2 message is
not decoded, and it too is tested on synthetic signals and the demo radio only. On L1 it also
listens for SBAS satellites (EGNOS, WAAS, MSAS, GAGAN and the others, PRN 120–158) and applies their
orbit, clock and fast corrections and their ionosphere grid to the fix; every fix also takes out the
troposphere with the standard SBAS model. The clock panel names the SBAS satellite in use and how
many satellites it corrects (ported from RTKLIB, BSD-2; checked on real messages from a published
log, not yet on air). Start it on its card in the Decode tab; its decoded view shows the sky plot,
position, clock and every satellite.

### FreeDV digital voice

Decode › *FreeDV digital voice (shortwave)* plays the speech of FreeDV's RADE V1 and V2 modes, the
digital voice of radio amateurs on HF (most activity on 14.236 and 7.174 MHz, USB), with the SNR,
how far off tune the signal is and, for V2, a hint to tune up or down. Press 💬 on its page to
transcribe the speech like any receiver. The decoder is the FreeDV project's librade (rade_c, BSD-2),
which RustSDR does not include: *Install FreeDV decoder* on the page, `rustsdr freedv install` or the
`freedv_install` assistant tool downloads the pinned rade_c release (about 46 MB, checked against a
fixed SHA-256), builds it with CMake and a C compiler and keeps only the library in the settings
folder (`freedv/`). Windows builds are not supported yet (put a MinGW-built `rade.dll` there by
hand); `RUSTSDR_RADE_LIB` points to a librade built elsewhere. The browser build cannot load it. From
the command line: `rustsdr listen --device rtlsdr --freq 14.236M --decode freedv`. Full guide:
[decoders/freedv.md](decoders/freedv.md).

The same page's **Mondrian** mode receives Mondrian (github.com/ibelinp/mondrian-vocoder, MIT), a
neural HF voice outside FreeDV: 47 carriers from 350 to 2650 Hz above the dial, found up to about
200 Hz off tune. Its receiver is RustSDR's own port and needs no download: it shows the signal number
(Mondrian 1), the SNR, the tuning offset and the callsign and locator each station sends every 4.8 s,
and lists the stations heard, with its constellation, SNR per carrier, impulse response and search
correlation. Settings › Network can show your station and the Mondrian stations you hear on the
public map hamdv.rfcake.com (off until ticked; only decoded callsigns, only Mondrian). The voice needs the speech weights, downloaded on request from the
project on GitHub and checked against its published SHA-256 (*Install Mondrian voice*, 15 MB, or
*Lite*, 3.2 MB, on the page; `rustsdr freedv mondrian` or `mondrian-lite`), kept in `freedv/` and
never bundled. The demo radio has a Mondrian station on 14.236 MHz.
`--decode 'freedv:{"mode":"mondrian"}'` picks it on the command line.

### TETRA (professional radio)

Decode › *TETRA (professional radio)* follows a TETRA (TMO) downlink
(π/4-DQPSK, 18 ksym/s, 25 kHz): the cell's country/network (MCC/MNC), colour code, location area
and main carrier, CMCE call setup/grant/release with the parties as per-session labels
(*SSI #N*; the numbers themselves are not shown or kept), SDS text and status messages, and LIP
position reports (on the map, rounded to about 1 km). Real TETRA speech is not decoded yet; the
demo cell's call plays.
*Watch the TETRA uplink…* opens the 📶 Band monitor on 380–385 MHz. A
message list and a cell-info panel show it; the demo radio has a cell on 390.0 MHz. **Receive-only,
unencrypted only, and it never decrypts:** TEA1–TEA4 are not implemented and no TETRA key is ever
derived or applied — air-interface encryption is detected (the SYSINFO AIE flag and the MAC
encryption-mode field), flagged, and such calls are left silent and undecoded. The burst layouts,
coding and MAC tables are ported from osmo-tetra and the call/SDS layouts from dsd-neo; it reads
real cells (checked on three recordings of two networks). Messages fragmented over several slots
are not reassembled yet. SNDCP packet data and uplink traffic are out of scope.

### Inmarsat STD-C EGC (maritime safety)

Decode › *Inmarsat STD-C EGC (maritime safety)* receives
the Inmarsat-C satellite broadcasts on the L-band NCS common channel (~1537–1545 MHz, BPSK 1200
sym/s TDM): SafetyNET navigational and weather warnings and search-and-rescue alerts, plus FleetNET
group messages, shown as a message list with a C/N0 + lock indicator. Each packet's check value is
verified; an EGC message split over frames (0xBD/0xBE) is joined, and one whose rest never arrives
is shown marked *(incomplete)*. **Broadcast only** — these go
to sea areas, not to one ship; no individual-vessel traffic, position or identity is ever decoded.
Needs an L-band patch/helix aimed at the satellite with an inline LNA powered through the bias tee
(a weak signal). Area positions are listed by NAVAREA number and raw bytes, not plotted: the
SafetyNET lat/lon packing is still an open question in the spec. The unique word, code taps,
descrambler and bit order are confirmed in the spec; the decoder is tested on synthetic frames until
a real capture is on hand. The demo radio carries one on 1537.70 MHz.

### Trunked radio

on a control or rest channel the `digital` decoder reports channel grants,
releases and the site: DMR Tier III (including absolute-frequency grants and the CACH Short LC),
Motorola Capacity Plus and Connect Plus, Hytera XPT, P25 Phase 1 and Phase 2 (with the IDEN_UP and
IDEN_UP_TDMA channel plans; a Phase 2 call is followed to its TDMA traffic channel and shown in the
same call list, labelled Phase 2), NXDN Type-C, MPT 1327 and EDACS (9600 and 4800 bit/s, standard addressing or
`edacs-ea` for extended; ProVoice calls named, not decoded). *Follow trunked calls* on the digital-voice card stays on the control channel and
plays each call: a second receiver opens on the voice channel when it lies inside the radio's
view, otherwise the radio retunes and comes back after a 2 s hang time. Following goes on in a
radio tab that is not in front. Systems that do not send
their frequencies (Capacity Plus, Connect Plus, XPT, NXDN) need a channel table (channel number →
frequency), entered on the card or imported from a DSD+ `.frequencies` file. Position reports sent
as packet data (Motorola LRRP and ETSI LIP over IP/UDP, Tier III NMEA) show on the map by radio ID, for this
session only. Encrypted calls stay silent, Phase 1 and Phase 2 alike; there is no key entry. The
demo radio has a Tier III site (438.6375 MHz, with an LRRP report), a Capacity Plus site
(455.0125 MHz) and a P25 site (851.03125 MHz) that grants both a Phase 1 and a Phase 2 call. P25
Phase 2 TDMA grants are followed to the right carrier and slot with the scrambler seed; Phase 2 and
NXDN control channels are tested on synthetic signals only. Vendor fields come from public reverse engineering and are marked unchecked
(`shortcut:`) until real captures confirm them (spec: `docs/specs/trunking.md`).

### Aircraft (ADS-B)

Decode › *Aircraft (ADS-B)* retunes the radio to 1090 MHz and shows planes
around you on the 🗺 Map tab, with a trail per aircraft and a list of callsign, altitude, speed and
age. Selecting an aircraft (on the list) opens a cockpit-style instrument view: a PFD with tape and
dial gauges for altitude, ground speed, track and vertical rate, and a small ND showing its track
vector and the nearby traffic. ADS-B carries no attitude, so there is no artificial horizon.
Positions come from an even/odd pair of position messages; the receiver's own location is not used
as a first reference. The demo radio has aircraft overhead. Aircraft heard only on ACARS, VDL2 or
HFDL (no ADS-B from them) are listed under the others as *ACARS only*; hovering shows their latest
messages. *Coverage heat map* (under *Layers*) shades where positions came from this session, which shows how far
your antenna hears in each direction.

*Map layers* under the Map's *Layers* button are fetched only when you ask, never shipped with the app: *Download
airports* (OurAirports' `airports.csv`, public domain; large airports always, medium and small ones as
you zoom in) and *Download aircraft types* (the OpenSky Network aircraft database: registration, type
and operator next to each aircraft you receive; crowdsourced with no licence stated, so OpenSky's terms
of use apply; the owner column is never read). On the desktop both are kept in the settings folder under
`mapdata/`. *Weather (METAR)* shows the airport weather reports in view from the aviationweather.gov
Data API (public domain), every 10 minutes, coloured by flight category; pointing at one shows the
report. *OpenSky aircraft* (off by default) adds the aircraft the OpenSky Network sees in view, once a
minute, in blue, as a second source next to your own ADS-B (anonymous use allows 400 requests a day).
*Find repeaters in view* fetches the amateur repeaters mapped in OpenStreetMap for the area on the
map (Overpass API; © OpenStreetMap contributors, ODbL), only when you click, for the session: point at
one for its callsign, output frequency, shift and tone. Many repeaters are not mapped yet.
In the browser these work only where the site allows it (airports and aircraft types do; METAR and
OpenSky do not).

The Ships map's *Layers* has *Digitraffic ships* (off by default): the ships Fintraffic's Digitraffic
AIS service (keyless) reports around the map's view, once a minute while it is on. It covers Finnish
waters and much of the Baltic Sea only. They are drawn as hollow, faint hulls beside the ships your
own radio hears (a ship you hear is not drawn twice); pointing at one shows its name, MMSI, callsign,
type, speed, course and status. They never go into your AIS log, MQTT or statistics. The data is
© Fintraffic / digitraffic.fi under CC BY 4.0, credited on the map while the layer is on.

In the USA small aircraft use UAT on 978 MHz instead: Decode › *UAT aircraft (978 MHz, USA)* puts
them on the same map and list, together with the traffic ground stations relay (TIS-B, ADS-R).

### Skimmer (CW and RTTY)

Decode › *Skimmer* decodes every Morse or RTTY station in a band segment at once and lists each
callsign with its frequency, like a Reverse Beacon Network skimmer. The CW and RTTY presets pick
the mode and a channel wide enough for the whole segment.

### Drones (Remote ID)

Decode › *Drones (Remote ID)* lists drones that broadcast Remote ID (ASTM F3411 / EN 4709-002):
serial number, type, height, speed, heading, distance from you, and their tracks on the map. It
hears them three ways: a HackRF on Bluetooth LE channel 37 (2.402 GHz, 4 MS/s); this computer's
own Bluetooth, no radio needed (*Use this computer's Bluetooth*, also from the welcome screen);
and on Linux a Wi-Fi dongle in monitor mode (beacons and NAN, plus hints from maker prefixes and
network names, Wi-Fi FPV links and channel use). Receive only. Pilots' positions are rounded to
about 1 km unless you switch on *Show operator positions* for the session; nothing is logged
unless you switch logging on (operator IDs hashed, 30 days). The demo radio has a drone flying a
circle over Copenhagen. Build notes: Linux needs `libdbus-1-dev` (Bluetooth) and `libpcap-dev`
(Wi-Fi); a macOS app bundle needs `NSBluetoothAlwaysUsageDescription` in its `Info.plist` (there
is no bundle yet: `cargo run` from a terminal uses the terminal's Bluetooth permission).

**Bluetooth attack watch** (desktop, whenever this computer's Bluetooth is listening): the adverts
are watched for popup spam and floods, grouped by family (Apple proximity pairing, AirDrop, AirPlay,
Handoff, Nearby Action and the other Apple types; Samsung; Microsoft Swift Pair; Google Fast Pair):
a family burst from 3 or more devices (Swift Pair 6 or more, as Windows PCs send it often), one
device sending popup adverts fast (medium at most: opening an earbuds case does it), the same
payload from 3 or more devices (a hash of maker data, service data, services and name, never the
address), addresses changing fast, one name from many devices, a cloned iBeacon, and iBeacon or
Eddystone floods. Each alert goes to a notice with the alert sound and to MQTT
(`<prefix>/alert`: `rule`, `level`, `text`), held back by a cooldown per alert and level (info
300 s, low 120 s, medium 60 s, high 30 s, critical 15 s) unless it rises to a higher level. The
alerts are listed under *Bluetooth attack watch* in the drone list; *Acknowledge all* marks them
read without deleting them. Devices are counted by their hashed keys; no address is shown. The
operating system may merge repeated adverts, so advert counts can be lower than what was sent.

**Watch areas:** on the Map's Aircraft and Drones views, *Watch areas* draws a circle (click the
centre, then the edge), a polygon (click each corner, then *Done*) or a corridor (click along a line,
set its width, then *Done*). Areas are saved in the settings; each has a name and an altitude below
which aircraft count (3000 ft at first); drones always count. When a drone or such an aircraft enters
an area, once per entry, a notice shows, an MQTT message goes to `<prefix>/area/enter` (`area`,
`what`, `name`, `lat`, `lon`, `alt_ft`; desktop) and the watch list's webhook, if set, gets the same
as JSON. One that hovers on the edge is reported again at most once a minute.

**Digital FPV from a ground station** (desktop): digital FPV links cannot be decoded off the air,
but a ground station (wfb-ng, OpenIPC, a telemetry router) can forward what it receives. In the
drone controls, *MAVLink telemetry from a ground station on UDP port* (default 14550) listens for
MAVLink v1/v2 heartbeat, position, attitude, battery and GPS messages, checks each frame's
checksum, and puts the craft in the drone list and on the map, with a small telemetry panel
(state, battery, GPS fix, height, speed, climb, attitude). *Save the RTP H.264 video from UDP
port* (default 5600) writes the video stream to a `.h264` file in `~/RustSDR/Recordings`; RustSDR
has no H.264 decoder, so open the file in VLC or ffplay. Both listen on every network interface
only while ticked and never send anything back. See `docs/specs/mavlink.md`.

## Satellites and passes

The 🗺 Map's 🌍 Satellites view tracks satellites (`sdr-sat`: TLE parsing, SGP4 propagation, look angles, pass
prediction and Doppler). Pick a satellite — the International Space Station, Meteor-M N2-3/N2-4
or MetOp-B/C for weather pictures, or one of the amateur satellites (SO-50, AO-91, PO-101, AO-73, RS-44); add
your own in `satellites.json` ([satellites.md](satellites.md)) — and it shows where it is now, its ground track, the footprint it can reach,
the upcoming passes over you (start time, length, maximum elevation) and a polar *sky track* of the
next pass (the arc it draws across the sky, north up). Set *your* location with *Set your location* above the map (click the map, or type it);
it is stored on this computer only and used for pass times and Doppler. Orbit element sets are
downloaded from CelesTrak only when you press *Update orbit* (with a time-out); only satellites with
a pass alarm (🔔, a notice 5 minutes before each pass above 10°) refresh their orbit by themselves,
once a day. Nothing is bundled. For the ISS, one click tunes a downlink (FM) and keeps
correcting its Doppler shift while it passes; for the weather satellites, tune the LRPT downlink in
the Decode tab (*Weather satellite pictures*, 137.100/137.900 MHz) and turn on *Track Doppler* so
the receiver follows the shift through the pass; the picture shows each camera channel or the
RGB 123 and 125 false-colour composites, and turns a northbound pass north up ([weather
satellites](decoders/wxsat.md)). It works in the browser build too.

### Satellite Doppler (your position from satellite passes)

A low-orbit satellite's downlink slides down in frequency as it passes, and the shape of that
slide depends on where you are. With the satellite's orbit known, a few minutes of its carrier
give your own position, with one radio and no GPS: the method Transit and Argos used, run the
other way round. The `satdoppler` channel measures the carrier once a second (to a fraction of a
Hz) and turns the measurements into a position with an error ellipse, in the 🎯 Position tab or
with `rustsdr satfix`.

**In the 🎯 Position tab**, the *Satellite Doppler* section lists the coming passes (15° up or more)
of the satellites in the list whose carrier it can follow: Meteor-M LRPT, the cubesat beacons, and
any entry of your own satellites.json whose downlink is `cw`, `carrier`, `bpsk` or `qpsk`, or is
labelled a beacon in `usb`, `lsb` or `fm` (add NOAA APT or Orbcomm that way). It needs a rough location on the Map to
predict them and the orbits (*Download orbits (CelesTrak)* when they are missing or more than two
days old). *Measure this pass* waits for the pass (or starts now if it has begun), tunes the radio
to the downlink, measures until the satellite sets and puts the radio back; RustSDR must stay open
with the radio free then, and starting it stops whatever else uses the radio. While it measures, a
small plot shows the measured points against the curve the orbit predicts for your map location.
After the pass the fix goes to the tab's fixes as *Satellite Doppler* and into the combined one;
after a single pass both mirror places are listed and drawn on the Map, and neither is combined
until a pass of another satellite settles it. *Clear passes* forgets the measurements.

**Iridium ring alerts count too:** while the Iridium card runs, each ring alert's carrier frequency
and time are kept. *Download Iridium orbits (CelesTrak)* (shown once ring alerts are heard) fetches
the Iridium NEXT element sets; each burst then goes to the satellite whose predicted Doppler, seen
from your map location or else the last spot-beam centre heard, is closest, and every burst of one
satellite number follows the satellite most of them matched. Correct the radio's ppm first: at
1.6 GHz 1 ppm is 1.6 kHz.

- **Satellites:** Meteor-M N2-3 and N2-4 (137.1/137.9 MHz, LRPT, `--mode qpsk`), NOAA APT where
  still on air (137.1/137.62/137.9125 MHz, `--mode fm --span 25k`), Orbcomm (137–138 MHz, `--mode
  bpsk`), cubesat CW and FSK beacons (`--mode carrier`) and the ISS on 145.825 MHz (FM, coarse).
- **Antenna:** whatever hears the pass well from horizon to horizon: a V-dipole or QFH for 137 MHz,
  a 2 m vertical for the ISS. An LNA helps for the low ends of the pass.
- **How many passes:** one pass fits equally well on either side of the satellite's ground track,
  so it gives two places; a pass of a second satellite (or a second pass on another track) picks
  the right one. Two clean passes from 5° up land within 500 m in the tests (1 Hz of noise);
  real passes add the orbit's own errors. A short or low pass gives a large ellipse or several
  far-apart places, not one confident wrong one.
- **What you need:** the orbits (`--tle`, downloaded from CelesTrak when you ask; nothing is
  bundled), the computer's clock right to a tenth of a second (NTP), and the start time and
  centre frequency of a recording (in its `rustsdr_<unix>_<Hz>Hz_…` name, or `--start` and
  `--freq`). The radio's frequency error does not matter: each satellite gets its own offset.

```sh
rustsdr satfix pass.wav --tle weather.txt --norad 57166 --downlink 137.9M --mode qpsk --track m3.jsonl
rustsdr satfix both.jsonl --tle weather.txt --json     # sat_doppler lines of two passes joined
```

## Identifying signals

### Identify: what is this signal?

The 🔬 *Identify* tab has two views. *This signal* measures the selected receiver (width, shape,
timing, modulation) and leads with the answer: *Most likely* and what to do next (compare it in the
database, save it to My signals, analyse again), then the AI's view; the other matches and the
measurements sit under *More* in Simple mode. Start it there or with *What is this signal?* in the
Decode tab. *Signal database* (☰ › *Identify…*) looks signals up in the Signal Identification Wiki
database: about 580 signal descriptions with waterfall pictures and sound clips, packaged by the
Artemis-Database project. It is not shipped with RustSDR: press *Download* (about 300 MB from
GitHub, once; *Check for update* asks GitHub for a newer release) and it is kept in the settings
folder under `sigid/`. The search field comes first; the database version, update check and
importing or exporting your signals sit under *More database and sharing*. Filter by text, frequency, bandwidth, ACF (frame period), modulation, mode,
location, category and database version; *Analyse this frequency* measures the selected receiver for 3 s,
shows what it found and fills the filters in. Your own signals (with a waterfall snapshot and a sound clip) live in
`sigid-mine/` and can be exported and imported as `.tar`. On the command line:
`rustsdr sigid download`, then `rustsdr sigid 4625k --bandwidth 3k` or `rustsdr sigid --search
stanag`; AI assistants get the MCP tool `identify_signal`.

After *Analyse this frequency*, *Ask the AI what this is* sends the measurements (never audio or IQ) and the
closest database names to the AI provider set in Settings › AI analysis; when nothing matches, the
button says so.

*Who may send here?* asks the Danish frequency register (frekvensregister.sdfi.dk) live which
licences send within half the measured width of the frequency: holder, service, town, licence
number and how far away, nearest first (Settings › location). Only the frequency is sent, and only
when you press it; nothing is stored. The register shows its first 10; a link opens the whole list.
Licence-free devices (433/868 MHz sensors, PMR446) have no licence to find.

### Space weather

☰ › *Space weather…* shows NOAA SWPC's K index, R/S/G scales, X-ray flux and alerts, the F10.7
solar flux, the solar wind speed and Bz (southward Bz feeds storms), the highest Kp forecast for
each coming day, D-RAP's highest frequency affected by HF absorption at your location (anywhere if
no location is set), and from the OVATION model the aurora chance at your location and the latitude
where the oval reaches 10 % at your longitude. Everything is fetched only while the window is open,
at most every 15 minutes; your location is not sent, the global products are read on your computer.

Its *Tropo forecast (VHF/UHF)* section is off until you press *Fetch for JO65* (your grid square):
Open-Meteo's pressure-level forecast for the square's centre (only that point is sent, at most every
3 hours) gives each of the next 24 hours as *normal*, *bends strongly* or *ducting*, with the
steepest refractivity gradient in the lowest 2 km (about −40 N/km is normal, −79 bends VHF/UHF
strongly toward the ground, −157 traps it in a duct and carries it far past the horizon).

### Who is licensed on this frequency?

Settings › Licences downloads an official open licence register (USA: FCC ULS, public domain;
Canada: ISED TAFL, Open Government Licence – Canada; Finland: Traficom radio and TV stations).
Hovering over the spectrum, or over the selected receiver's frequency in the top bar, then shows
*Licensed to: name · service · town*, nearest to your location first. A large register (the US land
mobile file) is sorted on disk while it is imported, so it no longer needs about 1 GB of memory. Nothing is shipped with RustSDR and nothing is downloaded until you press the
button; the app keeps only frequency, licensee, service, town/coordinates and licence id/expiry
(no addresses, no amateur licences) in the settings folder. On the command line:
`rustsdr licences download ca`, then `rustsdr licences 156.8M --near 44.65,-63.57`. Other countries
(Denmark, UK, Australia, …) publish no open bulk register; see [docs/specs/licences.md](specs/licences.md).

### Aircraft Doppler (where a recording was made)

**Use on your own recordings: audio can reveal where it was made.** Propeller aircraft and helicopters
passing overhead leave faint engine and rotor tones that sweep down as they pass; the shape of each sweep
depends on the aircraft's speed and how close it came. Two such flyovers, matched against aircraft tracks of
the same time, say where the listener was. Workbench › *Aircraft Doppler* (desktop):

1. *Open recording…* (WAV or Ogg Vorbis; its clock time is not needed, the gap between two flyovers is matched against the day) or *Record from the microphone*, then
   *Stop and analyse*. Tick *Helicopters too* to look for rotor tones (10–30 Hz blade pass, heard through its
   harmonics).
2. The whitened spectrogram shows each flyover found with its fitted curve, and the table its tone, speed,
   closest distance and time. Tick the flyovers to use (the two best are ticked; more rescore the best pairs).
3. Pick the aircraft tracks: what this app heard in the last 6 hours (ADS-B and AIS from any tab, so for the
   microphone start ADS-B on a radio first), track files (readsb or tar1090 traces, the decode logs in
   `Recordings/Decoded/`, or a day saved by `rustsdr flyover fetch`), or *Download the day* from adsb.lol's
   history for a box around you (only on request; several GB read, only flights in the box kept, jets dropped
   by speed and height).
4. *Search*: the best place, its verdict (*located*, *ambiguous* or *no match*) with p, the chance a wrong pair
   would score as well. A located result goes to the 🎯 Position tab's fixes as *Acoustic Doppler
   (aircraft)* with its error circle (*Open in Position*) and is combined with the others; it stays local
   like them. Any other verdict goes there only with *Use as a fix anyway*; *Remove the acoustic fix*
   takes it out.

Limits: propeller aircraft and helicopters only (jets are too fast and too high to give a clean curve), outdoors,
and two passes with at least one low and to the side; a pass straight overhead gives no distance. Ships (AIS)
can be used as tracks but sweep too little to be of much use. Terrain height is not modelled (the observer is
taken at sea level unless `--elevation` is given).

From the command line, each step writes a file for the next:

```sh
rustsdr flyover spectrogram rec.wav rec.spec
rustsdr flyover detect rec.spec --band 60 300                        # likely flyovers, best first (--heli for rotors)
rustsdr flyover fit rec.spec --window 2090 2200 --band 70 200 --out ev1.json
rustsdr flyover fetch YYYY-MM-DD day.jsonl.gz --bbox 40.5 41.2 -74.2 -73.0   # adsb.lol, on request
rustsdr flyover search rec.spec --events ev1.json ev2.json --day day.jsonl.gz --out hits.csv
rustsdr flyover refine rec.spec hits.csv --events ev1.json ev2.json --day day.jsonl.gz --out fine.csv
```

## Your own position (🎯 Position)

Tools › 🎯 Position works out where the receiver is from fixed transmitters whose positions are known, with
one radio and no GPS. Start the VOR, DAB or cell scan decoders; what they measure gathers in the tab from any
tab, and each method's fix shows with its 95 % error ellipse, on the Map too (🗺 Show on map):

- **Bearings (VOR):** the radial of two or more VORs, turned from magnetic to true with each station's
  variation, crossed. ±1.5° at 30 km is about ±1 km.
- **TDOA:** the delays between DAB transmitters of one single-frequency network (from their TII codes), the
  paths of a DVB-T single-frequency network (wideband radio; the signal names no mast, so list each as a DVB-T
  transmitter with id `MHz-path`, e.g. `546-2` for the second path to arrive on 546 MHz), or between cells
  marked *synchronised*. Three or more sites give a fix (±0.1 µs is about 30–50 m); two give
  only the curve you are on, drawn on the Map.
- **Calibrated timing (GSM and most LTE cells):** cells keep their own time, so stand where you know your
  position, type it (or *Use my location*) and press *Calibrate here*. Elsewhere the change in each cell's
  frame timing gives a fix. Base station clocks drift, so a calibration is used for 24 hours. Cells share a
  clock only when one decoder times them on the same IQ stream in one run (the cell scan stepping through a band
  does); the receiver's own clock error between timings is taken out with the cells' carrier offset (ppm).
- **Signal strength:** a path-loss model over three or more transmitters; only a rough area, drawn as a wide
  circle.
- **Wi-Fi and Bluetooth (desktop):** *Scan* lists the Wi-Fi networks around (macOS needs Location access
  for their addresses; Linux scans through NetworkManager) and, on Linux and Windows, Bluetooth beacons
  (macOS gives apps no Bluetooth addresses). The scan is local and shows how many networks may be sent and how
  many never are, and why. Then either *Use my access point list…*, a CSV of `bssid,lat,lon` for access points
  whose places you know, solved here by a weighted centroid with nothing sent; or *Look up with BeaconDB*.
- **Acoustic Doppler (aircraft):** from flyovers in a recording, Workbench › Aircraft Doppler (see Aircraft Doppler above).
- **Satellite Doppler:** from measured passes of low-orbit satellites, in the tab's *Satellite Doppler*
  section (see Satellite Doppler above). One pass gives two mirror places, kept out of the combined fix
  until a second satellite settles it.
- **Combined:** every fix weighted by its uncertainty, with the methods it used.

**What BeaconDB gets.** [BeaconDB](https://beacondb.net) is an open location service. Only when you press
*Look up with BeaconDB* (the first time after a notice you confirm once), one request goes to
`api.beacondb.net` with each network's address (BSSID), signal strength, frequency and age, and Bluetooth
beacon addresses with signal and age. Never network names, never IP-based guessing (`considerIp` off).
Never sent at all: networks whose name ends in `_nomap` or contains `_optout` (the owner's opt-out), hidden
networks, and randomised (locally administered) addresses. It needs at least two networks or beacons. Like any
web server, BeaconDB sees your IP address (its logs are kept 28 days). Nothing is looked up by itself or
repeated; scan again for another lookup. Bluetooth addresses are held in memory for that one request only and
never shown or stored.

The table lists each measurement and the transmitter it matched (or *not in the list*). Bad geometry (VORs in
a line with you, two places that fit equally) is reported as such, not as a wrong fix.

**Transmitters** are never shipped: *Download VORs (OurAirports)* (public domain), OpenCellID's cells for one
country with your own free token (CC BY-SA 4.0; desktop; the token is kept with your other keys), *Import
CSV…*, or add them by hand. The CSV needs a header with `lat`, `lon` and `id` (a VOR's ident; a DAB site's
`EID-MAIN-SUB`, or `eid`, `main` and `sub` columns; a cell's `MCC-MNC-AREA-CELL` or `PCI<pci>@<earfcn>`; a DVB-T path's `MHz-path`), and
may have `kind` (vor, dab, dvbt, cell), `name`, `freq_hz`, `mag_var_deg` (east positive), `eirp_dbm`,
`delay_us` (a network site's static delay) and `synchronised`. On the desktop, *Look up in licence registers*
fills in a position from the registers downloaded in Settings › Licences (they have positions by frequency, no
TII codes). Everything is kept in the settings folder's `position/`.

Your estimated position stays on this computer. It goes to your MQTT broker (as a device tracker) and to
connected assistants only when you turn on Settings › Network › *Share my estimated position* (off by default).

From the command line, `rustsdr position` runs decoders for a while and prints each fix (`--json` for JSON),
with the app's transmitter list or `--db FILE` (the app's `transmitters.json` or any CSV above):

```sh
rustsdr position -d rtlsdr -f 114.5M --decode vor --seconds 30 --db navaids.csv
rustsdr position -d rtlsdr -f 935.2M --decode cellscan --calibrate 55.676,12.568   # store the cells' timing here
rustsdr position --wifi --wifi-list my-aps.csv    # Wi-Fi from your own access point list: nothing is sent
rustsdr position --wifi --beacondb                # asks BeaconDB, as above (Wi-Fi only; prints what it sends first)
```

## Command line

```sh
cargo install --path crates/sdr-server        # installs `rustsdr`
rustsdr devices                               # SDRs and sound outputs
rustsdr listen -d rtlsdr -f 100.8M -m wfm     # play a station (Ctrl-C to stop)
rustsdr listen -d msi2500 -f 98.3M --out fm.wav --seconds 30
rustsdr listen -d hackrf -f 145.5M -m nfm --squelch -60 --gain 40 --set amp=true
rustsdr listen -d rtlsdr -f 446M -m nfm --squelch -60 --scan 446.00625M,446.01875M,446.03125M   # stop where the squelch opens
rustsdr record -d rtlsdr -f 433.92M -r 2.048M --seconds 10 --out keyfob.cu8
rustsdr listen -d "keyfob.cu8?rate=2048000&freq=433920000" -m am
rustsdr listen -d rtlsdr -f 1090M -r 2.4M --decode adsb --beast --sbs   # aircraft for feeders and plotters, as dump1090's ports 30005 (Beast) and 30003 (SBS); HOST:PORT lets other computers in
rustsdr power -d rtlsdr -f 88M:108M -b 256 -t 1 --format csv -o fm.csv   # sweep a range (rtl_power-style CSV)
rustsdr satfix pass.wav --tle weather.txt --norad 57166 --mode qpsk   # your position from a satellite pass
rustsdr flyover spectrogram rec.wav rec.spec   # where a recording was made, from aircraft flyovers (see Aircraft Doppler)
rustsdr power -d rtlsdr -f 430M:440M --crop 20 --continue --elapsed 1h --format matrix -o uhf   # uhf.bin + uhf.met
rustsdr activity -d rtlsdr -f 430M:440M --threshold 10 --gap 3 --format csv -o uhf.csv   # one line per signal: start, MHz, width, peak, duration
rustsdr activity -d rtlsdr -f 446.0M:446.2M --rollup 1m --format csv -o pmr.csv   # per minute: busy %, peak/mean dB, transmissions
rustsdr activity -d hackrf -r 20M --band 2.4G   # drone links: adds a hint per signal (FHSS, LoRa, OFDM, analog FPV, Wi-Fi), receive only
rustsdr test -d rtlsdr -r 2.4M --seconds 30   # measured vs nominal sample rate (ppm), short reads
rustsdr survey 438M 439M -d rtlsdr --passes 5   # digital-voice carriers: MHz, protocol, colour code/NAC/RAN, level, seen
rustsdr rtl-tcp -d rtlsdr --listen 0.0.0.0:1234   # share the radio with SDR++, gqrx, SDR#… (only this machine may switch the bias tee; in the app: the Radio page’s Share tab › 📡 Share this radio)
rustsdr calibrate -d rtlsdr --band EGSM --gsmtap [::1]:4729   # clock error from GSM masts; GSMTAP to an IPv4 or IPv6 address
rustsdr position -d rtlsdr -f 114.5M --decode vor --seconds 30 --db navaids.csv   # your position from VORs, DAB TII and cells (see Your own position)
rustsdr bits keyfob.cu8 --rate 2.048M --chain man1   # each burst's messages as bits and hex (also .sub and URH files)
rustsdr analyse band.cs8 --rate 4M --freq 868M   # every emission: modulation with evidence, symbol rate, shift, bits; then senders grouped (--json for everything)
rustsdr transmit --rig 127.0.0.1:4532 --mode js8 --dial 7.078M --message "HB" --call OZ1ABC --licence amateur --dry-run   # writes transmit.wav
rustsdr transmit-sdr --device hackrf --freq 433.92M --rate 2M --mode srd --signal carrier --seconds 1 --dry-run --out carrier.cs8   # HackRF test signal through the transmit gate; prints its verdict; --dry-run writes the exact cs8 IQ
rustsdr packet-bbs --bbs 127.0.0.1:2323 --call OZ1ABC-1 --licence amateur --dial 144.6625M --rig rigctld://127.0.0.1:4532 --input soundcard --arm   # radio BBS gateway (--dry-run writes packet-bbs.wav; --input sdr -d rtlsdr receives with an SDR; --baud 9600, --mod128, --digipeat and --beacon 30 add the rest)
```

`transmit-sdr` sends a test signal from a HackRF (TRANSMISSION.md, *HackRF transmit for learning*):
`--signal` is `carrier`, `tone:HZ`, `two-tone:HZ,HZ`, `sweep:FROM,TO` (1 s), `chirp:FROM,TO` (1 ms),
`noise`, `file:PATH` (your own recording, at its own `--rate`) or `flow:PATH` (a flowgraph saved in
the app, ending in Radio sink), voice from a WAV file (`am:`,
`nfm:FILE[,DEV]`, `wfm:FILE[,ps=NAME,pi=HEX]` (stereo files get stereo with the pilot; `ps=` and
`pi=` add RDS with that station name and PI code), `usb:`, `lsb:`) or an amateur
digital mode: `cw:TEXT[,WPM]`, `rtty:TEXT`, `psk31:TEXT`, `ft8:MESSAGE`, `ft4:MESSAGE`,
`js8:CALL,TEXT`, `wspr:CALL,GRID,DBM`, `sstv:IMAGE[,MODE]`, `aprs:SOURCE>DEST:TEXT` or
`pocsag:RIC,TEXT`; or a fixed-code frame for your own 433/868 MHz devices, sent N times as a
remote does (default 10): `ook:pt2262,CODE[,N]` (12 symbols of 0, 1 and F), `ook:ev1527,ID,BUTTON[,N]`
(5 hex digits and 1) or `ook:intertechno,HOUSE,UNIT,on|off[,N]` (A–P, 1–16); or a frame in one of the
ISM channel's own layouts, to test your own switches, sensors and receivers, sent ten times:
`ism:newkaku,id=HEX,unit=0-15,cmd=on|off|allon|alloff|dim[,dim=0-15]`,
`ism:alecto_v3,id=HEX,temp=C,hum=PCT` or `ism:conrad_pool,id=HEX,temp=C` (car keys, rolling codes,
gate and garage remotes, alarms, blinds and tyre sensors are refused by name); or a frame for your own
nodes and devices: `lora:PRESET,HEX` (a raw LoRa frame with a LoRa channel preset such as
`ShortFast`), `meshtastic:CHANNEL,KEY,TEXT` and `meshcore:CHANNEL,KEY,TEXT` (text on a channel whose
base64 key you hold, encrypted with it; `,preset=NAME` for another modem preset than LongFast or
MeshCore EU/UK Narrow, `,from=` the sender: a Meshtastic node number such as `!a1b2c3d4`, a MeshCore
name), `ble:37|38|39,NAME[,DATA]` (a non-connectable beacon with your name and, if given, hex
manufacturer data, on that advertising channel: 2402, 2426 or 2480 MHz; `--rate` at least 4M),
`ant:hr,DEVICE,BPM` (an ANT+ heart rate for your watch) or `ant:DEVICE,TYPE,PAGE` (any 8-byte page; 4M)
and `nrf24:250k|1M|2M,ADDRESS,PAYLOAD` (an Enhanced ShockBurst frame, hex; 1M, 4M or 8M); or `paint:IMAGE[,SECONDS[,WIDTH]]`, a PNG or JPEG painted on the waterfall (default
10 s, 200 kHz wide, at most 30 s and 500 kHz); or a test signal for RustSDR's own receivers, in
`--mode conducted` only (the gate refuses it in `srd` and `amateur`): `dab[:LABEL]` (the DAB test ensemble,
`--rate` at least 2.048M) or `dvbt` (the DVB-T test multiplex for an 8 MHz channel, `--rate` at least
9.143M), both sent until Ctrl-C or `--seconds`. The SSB digital modes sit 1500 Hz above `--freq` (RTTY at 2210 Hz). `,id=CALL`
ends any of them with a CW identification. `repeat:N,GAP_S,SIGNAL` sends a message N times (1–1000)
with GAP_S seconds of silence after each; N 0 repeats it as a beacon until Ctrl-C or `--seconds`
(default the timeout), in whole messages. Without `--seconds` a voice file or message is sent
whole. `--mode conducted` (dummy load, a
cable with at least 40 dB attenuation or a shielded box: any frequency outside the protected bands,
gain at most 20 dB, amplifier off), `srd` (the licence-free segments; gain capped from the segment's
power limit and `--antenna-dbi`, duty cycle counted; the signal generator, narrow voice and frames for
your own devices only, so the amateur modes, `wfm:` and `paint:` need `amateur` or `conducted`) or `amateur` (with
`--callsign`; not `ook:` or the LoRa, BLE, ANT and nRF24 frames, which are for your own devices in `srd`). Aviation,
marine, 406 MHz, GNSS and mobile-network bands are refused in every mode. `--gain` (default 0),
`--seconds` (default 1, or the whole file or message) and `--timeout` (default 60 s). Without `--dry-run` it needs
`--i-understand-this-transmits`; Ctrl-C stops at once.

```sh
rustsdr transmit-sdr --device hackrf --freq 145.5M --rate 2M --mode conducted --signal nfm:talk.wav,id=OZ1ABC --dry-run --out nfm.cs8
rustsdr transmit-sdr --device hackrf --freq 14.074M --rate 2M --mode amateur --callsign OZ1ABC --signal "ft8:CQ OZ1ABC JO65" --dry-run --out ft8.cs8
rustsdr transmit-sdr --device hackrf --freq 144.05M --rate 2M --mode amateur --callsign OZ1ABC --signal "cw:CQ CQ DE OZ1ABC K,18" --dry-run
rustsdr transmit-sdr --device hackrf --freq 144.5M --rate 2M --mode amateur --callsign OZ1ABC --signal "sstv:card.png,Martin M1" --timeout 120 --dry-run
rustsdr transmit-sdr --device hackrf --freq 144.8M --rate 2M --mode amateur --callsign OZ1ABC --signal "aprs:OZ1ABC-9>APRS:>Testing" --dry-run
```

`power` hops across ranges wider than the sample rate and averages each hop (`--time` seconds or
`--repeats` spectra). Output is `text` (frequency/power pairs), `csv` (one line per hop) or
`matrix` (f32 rows plus a `.met` description); `--baseline` subtracts a per-bin dB file and
`--linear` gives linear power. Ctrl-C ends after the current sweep. A HackRF steps itself through
the hops (its firmware sweep) and tags each block with its frequency, so no hop waits for a retune;
this needs `--bins` of 8187 or fewer. The band monitor and the room sweep use it too. Other radios
are retuned hop by hop.

`--device` takes `rtlsdr`, `hackrf`, `airspy`, `airspyhf`, `msi2500` (or `driver:ID` from `rustsdr devices`), `demo`,
or an IQ file. Any device setting can be given with `--set key=value` (for example `ppm=3`,
`bias_tee=true`, `direct_sampling=2`).

Open a recording in the app at start with `cargo run --release -p sdr-app -- path/to/iq.wav`, or drop
an IQ file on the browser page. Raw IQ files need their rate (and optionally frequency) after the path:
`capture.cu8?rate=2048000&freq=100e6`. Formats: WAV, SigMF (open the `.sigmf-meta` or `.sigmf-data`;
rate, frequency and data type come from the metadata, little-endian only), SDRangel `.sdriq`, raw `cu8`, `cs8`, `cs16`,
`cs32`, `cf32`, `cf64`, and real-only `ru8`, `ri8`, `ri16`, `rf32` (`fmt=` names the format when the
extension does not). While a recording plays, Radio settings has a position slider, jumps of 1 and
10 s, a loop over a stretch you mark, and the SigMF annotations to jump to.

`rustsdr bits` runs the 433/868 MHz front end over a recording (or reads a Flipper Zero `.sub` RAW
file or a URH bit export) and prints every message as bits and hex. The settings are found per
burst; `--coding nrz|pwm|ppm`, `--symbol-us`, `--split-us` and `--pause-us` set them, and
`--chain` applies decoding steps (`man1`, `man2`, `nrzi`, `diffman`, `invert`, `lsb`, `repeat:3`,
`before:0x2DD4`, `after:<bits>`, `sub:1000=0/1110=1`, `pn9:0xD391`, `lfsr:<len>:<taps>:<seed>`).

`rustsdr analyse` finds every emission in a recording, names its modulation (OOK, 2/4-FSK, GFSK,
MSK, BPSK/QPSK/8PSK, 16QAM, OFDM, chirp, AM, FM, SSB, carrier) with the evidence and a confidence,
lists the symbol rate by every method, the FSK shift and index, the bits with preamble, sync word
and line coding, and groups the emissions that look like one sender, with their repeat interval
(docs/decoders/analyser.md).

## Listening from anywhere (`rustsdr serve`)

```sh
rustsdr serve -d rtlsdr -f 100M                       # http://127.0.0.1:8073 on this machine
rustsdr serve -d rtlsdr -f 100M --listen 0.0.0.0:8073 # other machines: prints a link with a token
```

The browser page shows the spectrum and waterfall; click a signal to tune it, pick a mode or a
known channel, and press Listen to hear it live. It also has several receivers (each with its own
sound and mute), step and filter width, gain and sample rate, decoded Morse, an aircraft list,
the app's error explanations, an aircraft map, and a phone layout. Volume, step and brightness are kept in the
browser. Everyone connected shares the same radio. `--read-only` lets people listen without
tuning. Remote users can tune and change gain, but cannot open devices or files, choose where a
decoder writes recordings, or switch antenna power. Without a token the server lets in only pages from this machine (a loopback `Host`
and `Origin`), so another website cannot reach it through your browser. At most 8 receivers can be
open at once.

The browser's signal meter has the desktop app's scale, −120 to 0 dBFS, with the same colours.
`--presets my.jsonl` (formerly `--channels`, still accepted) adds your own presets (the format below) to the picker, served at
`GET /channels`; `--edit-presets` also lets users who may tune replace it with `PUT /channels`
(a JSON array of channels, checked before it is saved).

Control a running server from a script or another computer:

```sh
export RUSTSDR_TOKEN=…                         # the token printed by `serve`
rustsdr remote --server http://host:8073 tune 101.2M
rustsdr remote --server http://host:8073 mode nfm
rustsdr remote --server http://host:8073 state
```

**HTTPS:** `--tls` serves HTTPS with a self-signed certificate made on the first start and kept
in the settings folder (`tls/cert.pem` and `tls/key.pem`, the key readable by you alone).
Browsers warn about it once. `--tls-cert FILE --tls-key FILE` uses your own certificate instead
(PEM). `rustsdr remote` speaks https:// too; `--cert FILE` makes it trust exactly that
certificate, such as the self-signed one, and without it the system's certificate authorities
decide:

```sh
rustsdr serve -d rtlsdr --listen 0.0.0.0:8073 --tls
rustsdr remote --server https://host:8073 --cert cert.pem state
```

Over the internet, set `--token` anyway (it is made for you when listening beyond this machine),
because the token is what keeps strangers out. A VPN (Tailscale, WireGuard) or an HTTPS reverse
proxy such as Caddy (`caddy reverse-proxy --from sdr.example.com --to 127.0.0.1:8073`) work too.

**Aircraft map:** ✈ Aircraft under *Radio and display* tunes to 1090 MHz and lists the planes, with
a map of those that sent a position. The map is a plain latitude/longitude grid unless you give
map tiles with `--map-tiles https://tiles.example/{z}/{x}/{y}.png`; then every listener's browser
loads the tiles from that server, so pick one whose terms allow it. There is no tile source by
default.

**API:** the web page, `rustsdr remote` and your own scripts use the same HTTP and WebSocket API.
The server describes it in OpenAPI 3 at `/api/openapi.json` and as a page at `/api/docs`
(both need the token, like everything else):

| Route | What it does |
|---|---|
| `GET /api/state` | Radio, centre frequency, sample rate, running, device settings and every receiver |
| `POST /api/command` | One command as JSON, such as `{"SetFrequency":{"hz":101.2e6}}` or `{"SetChannelSettings":{"id":1,"settings":{…}}}`; 204 when accepted, 403 when not allowed remotely |
| `GET /channels`, `PUT /channels` | The preset list (see above) |
| `GET /api/spectrum` | WebSocket of spectrum frames only, at most 15 a second: `[1][centre f64][rate f64][bins u8…]`, little-endian, a bin of b being b / 255 × 160 − 160 dBFS |
| `GET /api/iq` | WebSocket of receivers' own IQ (`?vfo=<id>` for one): `[3][receiver id u32][block number u64][centre f64][rate f64][I f32, Q f32…]`, little-endian; block numbers count up per receiver, so a gap shows blocks a slow client missed |
| `GET /ws` | WebSocket with everything the page gets (events as JSON, spectrum and audio frames) and commands back |
| `GET /api/interference` | GNSS interference from the decoders the server runs (`--decode adsb`, `ais` or `gnss`) as GeoJSON: each 5 km map cell per hour and day with aircraft, ships and stations seen, how many were degraded and a level (none, some, much), and the areas where several reported a degraded position at once. `?from=&to=` in Unix seconds (the last day by default), `?bbox=west,south,east,north`. Closed hours and days are kept `--interference-days` (30); with `--mqtt <broker>` each closed hour and day is also published on `rustsdr/interference` |

Send the token as `Authorization: Bearer <token>` or `?token=<token>`. Without a token on the
server, only this machine gets in. The commands allowed remotely are those of the page: tune,
sample rate, start and stop, receivers and their settings, FFT size, and gain; a `--read-only`
server refuses every change, and antenna power, devices and files stay with the operator.

**Reverse API:** `--reverse-api http://127.0.0.1:9000/rustsdr` makes the server POST each change to
that URL as JSON, the same JSON the `/ws` WebSocket carries: tuning, sample rate, start and stop,
receivers added, moved, changed (mode, bandwidth, …) and removed, and every decoder message, but
not meters such as levels. `--reverse-api-events FrequencyChanged,ChannelSettings,ism` sends only
the event names or decoder kinds listed. It is off unless you give a URL and sends only there, as
User-Agent `RustSDR` with a 2 s timeout; while the target is slow, events are dropped rather than
holding up the radio.

## Radios on Raspberry Pis (`rustsdr-node`)

Run `rustsdr-node` on a Pi (or any computer) with radios plugged in, and use them from RustSDR on
another machine: one tab per Pi, all playing at once. Pis on the same network appear under
**Your radios** by themselves; pair once with the code the node prints. The Pi can thin out the
samples so a radio fits over Wi-Fi or Tailscale. A Pi can also run decoders by itself around the
clock (`rustsdr-node --decode adsb@1090M`) and send only what they find; RustSDR shows it under
**🌐 Pis**. A node takes at most 32 connections, and a client must authenticate within 10 s
(an auth frame of at most 4 KiB). Each release's Linux `aarch64` `.tar.gz` has `rustsdr-node` and
the install script ready for a 64-bit Pi. Setup, install script and bandwidth table: [raspberry-pi.md](raspberry-pi.md).

```sh
cargo build --release -p sdr-node && ./scripts/pi/install.sh target/release/rustsdr-node
```

## AI assistants (MCP)

Claude, ChatGPT, Cursor, VS Code and other assistants can use the radio through the Model Context
Protocol: tune, read the spectrum and the signal list, measure a signal automatically (modulation,
bandwidth, symbol rate, SNR…) and identify it, start decoders and read what they heard
(RDS, aircraft, ships, sensors, pagers, FT8/JS8/WSPR spots…), sweep a band, watch for activity,
record IQ and calibrate the receiver. Every tool is listed in [mcp.md](mcp.md). Some
things stay with you: assistants cannot switch the bias tee (antenna power), downloads are a click
in the app, and recordings are capped at 4 GiB and never overwrite a file.

- **Desktop app:** Settings › Assistants (MCP) › *Let assistants use this radio* starts an endpoint
  on `http://127.0.0.1:7357/mcp` (this computer only, token required). Then press *Add to Claude
  Desktop*, *Add to Claude Code*, *Add to Cursor*, *Add to VS Code* or *Copy config JSON*. The
  assistant controls the tab in front.
- **Headless:** `rustsdr mcp --device demo` (or `-d rtlsdr -f 100M`) is an MCP server on stdio with
  its own receiver. Add `--http 127.0.0.1:7357` to also serve Streamable HTTP.
- **Bridge:** `rustsdr mcp --connect http://127.0.0.1:7357/mcp` lets stdio-only clients drive the
  running app; it reads the token from the app's secrets file.
- **ChatGPT** only connects to HTTPS servers on the internet: the panel in Settings shows the
  address and token; exposing the endpoint (Tailscale Funnel, a reverse proxy) is your choice.

Assistants never transmit. With *Allow assistants to transmit* on (off by default) they can only
prepare a message in the Transmit box, within the bands your licence allows; it goes out when you press Send.

## The browser build and WebUSB

Radios in the browser (WebUSB): *Connect a USB radio…* in the source menu (or on the start page) opens the browser's
device chooser for RTL-SDR sticks, HackRFs, Airspys (R2, Mini, HF+) and the Mini SDR (MSi2500); the same driver code as the desktop app then runs over WebUSB. Chrome or
Edge only (others say "Your browser has no WebUSB"), and the page must be served over https or from `localhost`
(`trunk serve` is). On Linux the user needs access to the device (a udev rule, as for the desktop app) and the DVB
kernel driver must not hold an RTL-SDR (`rmmod dvb_usb_rtl28xxu` or blacklist it); on Windows the radio needs the WinUSB
driver (install it with Zadig). The build sets `--cfg=web_sys_unstable_apis` for wasm32 in `.cargo/config.toml`; a
`RUSTFLAGS` environment variable replaces it, so add the flag there if you set one.

Sweep (Room, Places and Band monitor), Monitor, Satellites (with pass alarms as messages in the page), Schedule,
Space weather, Decryption keys, the Antenna analyser (a NanoVNA over WebSerial, or the radio with a noise source and bridge), the FPV, DAB, DVB-T and cell scans, the band scans and FM station list, the digital-voice survey, calibration on FM stations, ⏺ Record and marking a signal in the waterfall work in the browser as on the desktop,
on the demo radio or a WebUSB radio. A recording is kept in memory (up to 500 MB) and downloaded when it stops.
Settings, channel lists, keys, places, your satellites.json, orbit data and the JS8 inbox are kept in the browser's
storage for the site (a few MB in all); saved reports, exports and pictures arrive as downloads, and imports (channel
lists, DSD+ files, satellites.json) open a file you pick. Left out there: Sweep › This computer, Bluetooth and Wi-Fi
watching, your own band list, and licence and signal-database names for what a sweep found. Identify's signal database, Radar and Transcript
are desktop only.

The radio runs in a background worker (a Web Worker), so the page only draws the screen and a slow frame no longer
makes the sound drop. Everything runs there: the demo radio, files you opened and USB radios (you pick the radio on
the page, the worker opens it), receivers and decoders, sound, ⏺ Record, the last minute for marking a signal, and the
tools that take the radio over (sweeps, scans, monitors, calibration). Measuring a marked box is mixed there too, so
the page does not freeze. A browser that cannot run the worker falls back to the page; to force that, open the page
with `?noworker` (for example `http://localhost:8080/?noworker`).
