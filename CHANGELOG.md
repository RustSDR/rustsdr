# Changelog

What changed for users, newest first. The git history has the detail.

## Unreleased

### Position
- GNSS: on L1 the receiver also hears SBAS satellites (EGNOS, WAAS, MSAS, GAGAN and the others) and
  uses their orbit, clock and fast corrections and their ionosphere map in the fix; every fix also
  allows for the troposphere. The GPS page shows a line like "SBAS: EGNOS PRN 123 · corrections on
  7 satellites" (ported from RTKLIB, BSD-2).
- Iridium ring alerts as satellite Doppler: each burst's carrier and time go to the Position tab, which
  matches it to an Iridium satellite by its Doppler (Iridium orbits downloaded on request) and fixes
  your position from the passes.
- DVB-T single-frequency networks: with a wideband radio the DVB-T receiver measures the channel's
  distinct paths (each mast's delay after the earliest, and its level) from the pilots, and the
  Position tab uses them for TDOA once you list each path's mast as a DVB-T transmitter.
- A Position tab and `rustsdr position`: the receiver's own position from VOR bearings, DAB
  single-frequency-network delays, cell timing calibrated at a known place and signal strengths,
  each with its error ellipse on the map and combined. Transmitter lists are downloaded or imported
  on request; the position stays on your computer unless sharing is switched on (MQTT and MCP only).
- Nearby Wi-Fi and Bluetooth: solved from your own access point list, or looked up with BeaconDB
  only when you press its button after a one-time notice; network names are never sent.
- Satellite Doppler: a carrier tracker measures a satellite's downlink once a second, and
  `rustsdr satfix` and the Position tab find the receiver from the Doppler curves of NOAA, Meteor,
  Orbcomm or cubesat passes, showing both mirror places until a second pass settles it.
- Aircraft Doppler: a Workbench page and `rustsdr flyover` find where an audio recording was made
  from passing propeller aircraft and helicopters, matched against aircraft tracks from the app,
  from files or downloaded from adsb.lol on request (ported from dopplertrack, MIT).
- DAB reports each transmitter's arrival delay, VOR readings carry the radial, and GSM and LTE cells
  carry their frame time, as measurements for the position.
- GSM tracker: start the web server with `--cells <export.csv>` (a cell export you downloaded) and a
  small tracker you own can report its serving cell to `POST /api/ping`; the cell becomes a position
  and builds a track you read back as GPX at `GET /api/track.gpx`, one segment per day. Both need the
  server token, and `--mqtt <broker>` also forwards each ping to your broker on topic
  `rustsdr/tracker`. A small page at `GET /api/track` draws the path and the battery over time.

### Transmit
- HackRF transmit without clicks: every signal fades in and out over 5 ms, the first 100 ms is made
  before the transmitter turns on, Stop drains what is queued, samples are dithered before the 8-bit
  DAC, and the Transmit tab's log counts each time the radio ran out of samples.
- Frames in the ISM channel's own layouts for testing your own switches and sensors:
  `ism:newkaku,…`, `ism:alecto_v3,…` and `ism:conrad_pool,…` with `FIELD=VALUE` fields, read back by
  the ISM channel; car keys, rolling codes, gate and garage remotes, alarms, blinds and tyre sensors
  are refused.
- Frames for your own nodes and devices in the SRD segments: `lora:PRESET,HEX`, Meshtastic and
  MeshCore text on a channel whose key you hold (`meshtastic:CHANNEL,KEY,TEXT`,
  `meshcore:CHANNEL,KEY,TEXT`), a BLE beacon of your own (`ble:CHANNEL,NAME[,DATA]`), an ANT+ heart
  rate for your watch (`ant:hr,DEVICE,BPM`) and nRF24 frames (`nrf24:RATE,ADDRESS,PAYLOAD`), each
  read back by RustSDR's own receivers; refused in amateur mode.
- The transmit gate follows the per-mode table in TRANSMISSION.md: SRD mode refuses the amateur modes
  (CW, RTTY, PSK31, FT8, FT4, JS8, WSPR, SSTV, APRS, POCSAG), wide FM and spectrum painting, amateur
  mode refuses fixed-code frames for your own devices, and the refusal says which mode to use instead.
- Voice from the microphone in the Transmit tab: `am:mic`, `nfm:mic`, `wfm:mic`, `usb:mic` and
  `lsb:mic` send your sound input live until Stop or the timeout.
- DAB and DVB-T test signals for your own receivers through a cable: `dab[:LABEL]` and `dvbt`, built
  by the receivers' own test transmitters and sent until Stop; the gate allows them in conducted mode
  only.
- Spectrum painting: `paint:IMAGE[,SECONDS[,WIDTH]]` paints a picture on the waterfall.
- Fixed-code remote frames for your own sockets and switches: `ook:pt2262,CODE`, `ook:ev1527,ID,BUTTON`
  and `ook:intertechno,HOUSE,UNIT,on|off`, repeated as a remote sends them and read back by the ISM
  channel.
- Beacons that repeat until Stop: `repeat:0,GAP_S,SIGNAL` sends a message over and over, in whole
  messages, bounded by the transmission's length, the timeout and the duty cycle.
- RDS on broadcast FM: `wfm:FILE,ps=NAME,pi=HEX` adds the RDS subcarrier with your station name and
  PI code, read back by RustSDR's own FM receiver.
- Packet error rate test, sending side: *Send test packets…* fills the Transmit tab with N APRS or
  POCSAG packets (`repeat:N,GAP_S,SIGNAL`), sent only through the gate after a click on Send; the
  count starts when it goes on air.
- Flowgraph transmit blocks: Transmit signal, AM and FM modulators and Radio sink. A graph never
  transmits from a receiver; *Send graph…* opens it in the Transmit tab as `flow:`, which sends it
  only through the same gate, after Enable transmit and a click on Send; `rustsdr transmit-sdr
  --signal flow:PATH` sends a saved graph from the command line.
- HackRF transmit for learning, behind one gate: conducted, licence-free SRD and amateur modes,
  protected bands refused in every mode, power caps, duty cycle, timeout, a log and Stop.
- A Transmit tab: Enable per session, mode, frequency, gain up to the cap, the gate's verdict live,
  Send on a click with a red ON AIR bar and Stop, and a dry run; `rustsdr transmit-sdr` does the same
  from the command line.
- Signals: carrier, tones, sweeps and noise; voice from WAV files (AM, NFM, WFM stereo, USB, LSB);
  CW, RTTY, PSK31, FT8, FT4, JS8, WSPR, SSTV, APRS and POCSAG, each with an optional CW ID; playback of
  your own recordings.
- JS8 rig control: RustSDR can start rigctld with the rig's serial settings and DTR/RTS PTT, key by
  a PTT command, use split, test PTT for one second, follow QSY, list 60 m and 160 m, and send to
  JS8NET, APRS-IS and N3FJP.
- The packet station's Stop is called Stop transmitting and is greyed out, with the reason, while
  there is nothing to stop.

### Analysis
- Flowgraph: an SDRangel remote sink block sends IQ to SDRangel's Remote input over UDP with
  recovery blocks, so SDRangel rebuilds each frame despite lost datagrams.
- Radio astronomy tab: a hydrogen-line spectrometer (frequency switching or a recorded reference,
  radial velocity, the local-standard-of-rest correction, CSV), a long spectrogram with Radio JOVE
  and VLF presets, and a Y-factor noise-figure meter with an ENR table.
- Passive radar with two receivers on a GSM base station: the reference is rebuilt as the clean
  transmitted carrier from its demodulated bits (GMSK), so echoes and neighbours stay out of the map.
- Flowgraph: impairment blocks (noise, frequency offset and drift, sample-rate offset, IQ imbalance,
  multipath), a generic OFDM receiver, wavelet denoising, UDP, TCP and ZeroMQ PUB sinks, and graphs
  run at the rate their Receiver IQ asks for. The graphs opened from decoders are tested on real
  recordings.
- Fake base station (IMSI catcher) warning: while decoding GSM cells, RustSDR flags a cell that
  shows two or more signs of a rogue cell in its public broadcast — no neighbour cells listed, a very
  short re-registration timer, accepting very weak phones, or an area code (LAC) unlike the network's
  other cells around you — with the reasons on the GSM page. Read-only and broadcast-only; a prompt
  to be careful, not proof.
- Paging-channel activity on the GSM page: how busy the serving cell's common channel is, counted as
  paging requests and immediate assignments across the blocks seen — for telling a quiet cell from a
  busy one. Only the message type is read; no subscriber identity (IMSI/TMSI) is ever decoded, shown
  or stored.
- Cell map from your own scans: scan the mobile cells from a few places and RustSDR estimates each
  cell's tower — the signal-weighted centre of where you heard it — and lists it with its position,
  how many places it was heard and its best level, under the LTE/UMTS/5G scan. Estimated towers show
  as blue triangles on the Stations map. Copy the list as CSV, or paste one in to merge another
  device's scans. Kept on your computer; shared only when you copy it. Needs your location set.
- GNSS jamming warning on the GPS page: when the signal from the satellites drops sharply all at
  once — every satellite's carrier-to-noise ratio falling together, the sign of a jammer — the page
  shows a warning. Two more warnings catch spoofing: when the receiver's own position jumps
  impossibly far between fixes, and when the satellite clock advances out of step with real time.
  All from the once-a-second satellite snapshot. The page also plots mean signal strength over time,
  so a rising noise floor (a jammer warming up) shows as a steady fall before any fix is lost.
- GNSS interference map: aircraft flying through a jammed or spoofed area report a degraded position
  (a low navigation integrity category or accuracy, or a satellite height far from its barometric
  altitude), so when several aircraft in one area report one at once the
  Map marks that area with a red ⚠ and the aircraft list header says how many such areas are live.
  Each area is an episode with a start and an end; ended ones fade. Built only from ADS-B you already
  decode, with the sensitivity (how low a position quality to flag) set in the Map's Layers menu.
  AIS ships are watched the same way: the Stations map marks an area in red when several ships report
  a position that jumps far faster than a ship can move, or when five or more ships pile onto one
  exact spot, circle in place without going anywhere, or sit on land — all signs of GNSS spoofing.
  The land check needs a coastline: download it once from the Stations map's Layers menu (Natural
  Earth 1:50m, public domain), and two or more ships on land open an area. (ADS-B reads both integrity (NIC) and
  accuracy (NACp), and the GNSS-minus-barometric height difference from the velocity message, shown
  on each aircraft's details.)
- GNSS interference cells: every aircraft, ship and this receiver's own GNSS fix is counted per map
  cell (the coverage heat map's 5 km cells) for each hour and each day, with how many had a degraded
  position and a level (none, some, much). Closed hours and days are kept on this computer for 30
  days by default, set beside the NIC threshold in the aircraft Map's Layers menu, so a receiver left
  running for months keeps a bounded history.
- Map layer for those cells: the aircraft Map's Layers menu shows this hour's or today's cells
  coloured by level (green none, amber some, red much); pointing at a cell shows its aircraft, ships
  and stations and how many of each were degraded.
- `rustsdr serve` runs the same GNSS interference detectors and cells on the ADS-B, AIS and GNSS it
  decodes, and serves them as GeoJSON at `GET /api/interference?from=&to=&bbox=` (behind the server
  token, listed in `/api/docs`), keeping `--interference-days` (30) on disk; with `--mqtt <broker>`
  (which no longer needs `--cells`) each closed hour and day is published on `rustsdr/interference`.
- "What is this signal?" now recognises a swept-chirp jammer — a tone sweeping tens of MHz many
  times a second, the cheap kind sold to block GPS — and says how wide and how fast it sweeps, with
  a louder warning when it sits on a GNSS band (around 1575, 1227 or 1176 MHz). Point the analyser at
  the band to check.
- "What is this signal?" now adds a one-line data-or-speech hint for an SSB signal, read from the
  close-up spectrum: a flat-topped, steep-edged block is a data modem; one tone at a time is
  FSK/MFSK; several tones at once are multicarrier (with the spacing when it is regular); a lone
  tone in the SSTV/fax band is a picture; anything ragged reads as speech or unknown.
- Antenna analyser: **Analyse antenna** measures everything a NanoVNA covers in one click and says
  in plain words what the antenna is tuned for, how well, which common bands that covers, what kind
  of antenna it looks like and how long one for that band would be; cable loss at the top is named
  as such, and so are a band at the top of the range and a DC-grounded antenna. Also `rustsdr antenna`
  and the MCP tool `analyse_antenna`. Pulling the cable mid-sweep now offers Connect again.
- `rustsdr analyse` and a Workbench Analyse page find every emission in a recording, name its
  modulation with the evidence and a confidence, give the symbol rate, FSK shift and bits, and group
  emissions from one sender; with SigMF export and a demo signal.
- The Flow tab explains itself: help on every block and parameter, wiring errors that say how to
  fix them, and described examples.
- The Analyser now gives an unknown OFDM signal its cyclic-prefix maximum-likelihood symbol start
  and fractional carrier offset (in subcarriers) beside the existing autocorrelation spacing and
  guard.
- A QRSS slow waterfall (Tools) integrates each row over a chosen dwell (3–60 s) across a narrow
  span around the tuned frequency, so very slow CW (QRSS), DFCW and slow Hellschreiber beacons on
  the grabber frequencies draw out; average or highest, with preset buttons for the common dials.
- A Field strength tool reads the electric field at the antenna in dBµV/m from the receiver's level,
  the antenna factor (one value or a frequency table) and cable loss you enter, shows it live and
  logs it to CSV; it says plainly when the receiver is uncalibrated and the figure is only relative.
- A running decoder shows a red "overloaded" badge, with the peak clipped-sample share, when the
  input clipped in a tenth or more of its seconds, explaining striped pictures and lost frames so
  you know to lower the gain.

### New decoders
- Wi-Fi beacons from IQ: the networks around on 2.4 GHz (SSID, channel, signal level; the access
  point's address only as a number) from the beacons access points send at 1 Mbit/s with 802.11b
  DSSS; channel 1, 6 and 11 presets and demo access points on channels 1 and 11. OFDM (802.11g/n/ac/ax) is not decoded.
- Sigfox sensors on 868.13 MHz: each message's device ID, sequence number, payload bytes and MAC
  (shown, not checked), found anywhere in the 192 kHz band and its three copies counted as one;
  payloads are not decrypted. With a demo sensor.
- Falcon 9 telemetry: a Falcon 9 second stage's downlink on 2232.5 MHz (3.57 Mbit/s FSK, CCSDS
  frames with Reed-Solomon): its GPS lines as text, and its onboard video saved as a .ts file in the
  recordings folder (ported from SDR++, GPL-3.0).
- Z-Wave Long Range: devices on 912 and 920 MHz (100 kbit/s O-QPSK) with their network, 12-bit
  node numbers, stated transmit power and noise floor, and the command when not encrypted; with a
  demo sensor on both channels.
- Zigbee on 868 and 915 MHz: the IEEE 802.15.4 BPSK radio (868.3 MHz at 20 kbit/s, 906–924 MHz at
  40 kbit/s) read by the same MAC and Zigbee decoder as 2.4 GHz, with a demo switch on 906 MHz.
- Flex decoder for ISM devices: add your own 433/868 MHz OOK/FSK device by describing it in an
  rtl_433-style spec, and load whole `conf/*.conf` files of them from a setting; matching bursts
  report their named fields like any built-in decoder. No conf files are bundled.
- RSID: the short burst that names a digital mode and its centre frequency is read in the passband,
  so the app can say "this is Olivia 8/250 at 1500 Hz". The MFSK16 keyboard mode's error-correction
  and varicode are in place; its live audio front end is still to come.
- FreeDV digital voice (RADE V1 and V2) on shortwave, with transcription like any receiver. The
  decoder is the FreeDV project's own librade: RustSDR builds it on your computer when you press
  Install (or `rustsdr freedv install`) and does not include it. `rustsdr listen --decode freedv`
  and the `freedv_install` assistant tool do the same from outside the app.
- Amateur digital TV: DVB-S and DVB-S2 for QO-100 and 70/23 cm DATV, finding the standard and
  MODCOD by itself and recording the transport stream; the QO-100 beacon is on the demo radio.
- Weather and emergency alerts (SAME/EAS): the data burst that opens a NOAA Weather Radio or EAS
  warning, read as who sent it, the event, the counties it covers, how long it is valid, when it was
  issued and the sending station, plus the end of message; the three copies of a burst show once.

### Decoders improved
- ACARS, VDL2 and HFDL: one message heard by several of your receivers within a minute (radio
  tabs, a Pi node, or ACARS and VDL2 carrying the same text) is one row, with "heard by" naming each
  receiver, instead of a row per copy.
- NCDXF beacons checked by their keying: the CW skimmer compares each signal's level over every 10 s
  UTC slot with each of the 18 beacons' callsign and dashes, names one only when its callsign fits
  clearly and better than every other's, and says which of its 100, 10, 1 and 0.1 W dashes were
  heard; a chart above the skimmer's list shows the weakest power step heard per beacon and band
  (ported from Hesperos DX, GPL-3.0).
- DAB: Journaline text news also from a packet-mode data component (a station's own or the
  ensemble's Journaline service), through the same decoder as X-PAD Journaline.
- DAB: right-click a slideshow picture to block it (stations send adverts as art); blocked pictures
  stay hidden, listed by content hash under Settings → Sound to unblock.
- Drones: an emergency from Remote ID (status or Self-ID) listed first and drawn in red with its
  path on the map, and test broadcasts (a description or ID that says test or simulation) listed
  apart from real flights and drawn faint.
- Digital voice: talkgroup and radio names imported from CSV (dsd-fme's `group.csv`, trunk-recorder's
  talkgroup and unit tags files, RadioReference downloads) with their tag and category, and the
  directory exported as CSV.
- Digital voice: alert rules on calls in the watch list on decodes: a talkgroup, a radio ID, a
  talkgroup's tag or category, the emergency flag, or words in a transcribed receiver's speech, each
  with its own sound, to a notice, MQTT, the phone push and a webhook.
- Digital voice: with a squelch on its receiver, the decoder searches for frames only while the
  squelch is open, with 0.5 s before it opened searched first and 1.5 s after it closes, so quiet
  channels cost less CPU.
- LoRa: when packets are heard but their headers cannot be read, the card says the radio is most
  likely off frequency (a dongle without a TCXO is often 20–50 ppm out, a third of MeshCore's
  62.5 kHz channel) and offers Calibrate.
- Amateur digital TV: DVB-S2 16APSK and 32APSK are received, in short and normal frames, with the
  rings measured from the signal itself.
- Amateur digital TV: DVB-S2 signals with several input streams list the streams and decode the one
  you pick, and generic streams carrying GSE show each IP packet (protocol, label, length, source
  and destination) instead of a transport stream.
- NAVTEX / SITOR-B: selective calls (SELFEC) are read: the addressed ship's identification letters
  with the 5-digit selective call number or 9-digit MMSI they stand for, and the message text.
- Digital voice: tick "Save each call as WAV" and each DMR, dPMR, NXDN, P25, YSF, D-Star or M17 call
  with speech is saved as its own WAV file in the recordings folder, named after its start time,
  protocol, slot, talkgroup and caller.
- EDACS trunking: the digital-voice decoder reads EDACS control channels at 9600 and 4800 bit/s
  (standard or extended addressing): site, channel assignments with group (agency-fleet-subfleet),
  caller and LCN, logins and statuses. ProVoice calls show as "ProVoice (not decoded)".
- FreeDV: the callsign a FreeDV 2 station (RADE V1) sends at the end of each transmission shows in the
  status and in the stations heard (ported from freedv-backend, BSD).
- Analog TV: the test encoder makes SECAM colour (FM subcarriers on alternate lines, per ITU-R BT.470), and
  the receiver shows a SECAM picture in black and white instead of mistaking it for PAL colour.
- Mondrian: the FreeDV card also receives Mondrian, neural digital voice for HF (signal
  Mondrian 1), with its SNR, how far off tune it is, and the callsign and locator each station
  sends, listed as stations heard; this part needs no download and works in the browser too.
  A demo station is on 14.236 MHz.
- Mondrian voice: download the speech weights on the FreeDV page (15 MB, or 3.2 MB for Lite;
  `rustsdr freedv mondrian`), checked against the project's published checksum, and the Mondrian
  speech plays; the station ID still works without them.
- Mondrian on the map: tick it in Settings › Network and the Mondrian stations you hear show on
  the public map hamdv.rfcake.com with your station (off until you do; only callsigns the
  receiver read, only Mondrian, and never to the FreeDV Reporter).
- Mondrian displays: the FreeDV page shows Mondrian's constellation, the SNR of each carrier, the
  channel's impulse response and the search correlation that finds a signal.
- LTE cells too weak for their Master Information Block are listed too, from their sync signals
  alone (PCI, RSRP, frequency offset), marked "no MIB"; each look picks the right 200 Hz step of
  the offset from the reference signals, so a weak cell's offset is no longer a few hundred hertz off.
- BeiDou B1I: the satellite navigation card also receives BeiDou on 1561.098 MHz (the MEO and IGSO
  satellites' D1 message, their orbits and a BeiDou-only fix, the clock shown in GPS time), with a
  band button and three demo satellites; the geostationary satellites' D2 message is not decoded.
- FST4 and FST4W: the FT8 card also decodes WSJT-X's slow modes for LF and MF (FST4 slots of 15 s
  to 30 min, FST4W beacons of 2 to 30 min), with band buttons for 136 and 474.2 kHz and demo
  signals there.
- JT65: the FT8 card decodes JT65A, B and C (one-minute contacts, down to about −22 dB), with band
  buttons and demo stations on 14.076 and 7.076 MHz.
- JT9: the FT8 card decodes one-minute JT9 (down to about −25 dB), with a band button and a demo
  station on 14.078 MHz.
- MSK144: the FT8 card decodes meteor-scatter pings (one 72 ms frame is enough when strong, a
  one-second ping down to about −6 dB), with band buttons for 6 and 2 m and demo pings on 50.380 MHz.
- Wireless M-Bus mode N channel g: meters on the fast 4-level channel (169.4375 MHz, 19.2 kbit/s
  4-GFSK) are decoded, shown as N with channel g; the demo radio has one.
- tado°: with your network key, a large message split over several frames is put back together
  (frames in any order; a message still missing a frame after a minute is dropped) and read.
- Wi-SUN: frames with forward error correction (NRNSC or RSC code, interleaved or not) are decoded,
  correcting a few wrong bits, and mode switch frames say which mode the next frame comes in.
- nRF24: *Scan bands* steps the radio over all 126 channels (2400–2525 MHz), 2 s each, and lists
  the channels where frames were heard; receive only.
- Zigbee, Zigbee on 868 / 915 MHz and Wi-SUN: a network map under the device table lists, per
  network, which devices exchange frames over one radio hop and how many.
- Bluetooth LE adverts on the 2 Mbit/s and long-range (Coded, 500 and 125 kbit/s) modes, and
  extended adverts with the packets they point to on the 37 other channels; each advert says its mode.
- JS8 messages as JS8Call-improved: replies to MSGS?, heartbeats and messages say how many more
  messages wait (`MSG ID 3 +2`, `NEXT MSG ID`); a station that holds one for a station just heard
  offers `RETRIEVE MSG` to send, and one received becomes a QUERY MSG reply; Turbo and Ultra get no
  heartbeat acknowledgements; each inbox message has a Reply menu (to the sender, to the originator
  through the sender, or directly).
- JS8 typeahead: text typed while a message goes out joins it at the next frame; a command with a
  checksum locks the box until it is sent.
- JS8 in the browser decodes early, before the period ends, in its worker.
- JS8 and APRS-IS, as JS8Call: APRS messages sent to `@APRSIS CMD` are relayed (well-formed ones
  only), and APRS-IS messages for a JS8 station heard in the last hour show in the inbox as a relay
  to send; both off by default, and nothing goes out by radio without Send.
- JS8 band hopping: a daily UTC schedule of dials the receiver follows; a rig's audio output works
  as the receive input through `soundiq://`; notification sounds can play through a sound card of
  their own.
- AM broadcast: C-QUAM AM stereo decoding (automatic, on the 25 Hz pilot, mono otherwise) beside
  the synchronous detector, and selectable AM de-emphasis (75 or 50 µs, off by default so airband and shortwave AM are unchanged).
- JS8 call activity: a station seen relaying a message through itself gets a relay mark (↪), and a
  "Clear all activity" button forgets every heard station, on all bands, and the heard graph.
- TETRA neighbour cells: when a base station broadcasts its neighbour list (D-NWRK-BROADCAST), the
  cell panel now lists each neighbour's carrier number and location area — the cells to retune to for
  a stronger signal. Receive-only and unencrypted, like the rest of the TETRA decoder.
- Watch DVB-T on an RTL-SDR: a stick with an FC0013 tuner can put its own hardware demodulator on a
  multiplex and play it in your video player (VLC, mpv or ffplay) — the only way to watch broadcast
  TV on an RTL-SDR, whose live bandwidth is too narrow for the software receiver. The picture plays
  outside RustSDR, and the SDR pauses while watching. On a DVB-T2 multiplex (the scan names it from
  its P1 preamble) the Watch button is disabled: the RTL-SDR's hardware demodulator decodes DVB-T
  only, so it could never lock onto DVB-T2.
- Click a found LTE, UMTS or 5G cell in the scan list to tune the radio to it, like the DVB-T
  multiplex list.
- Typing a frequency on the big dial now recentres the spectrum on it and keeps your zoom, instead
  of zooming in and leaving the frequency off to the side.
- Squelch for NFM (PMR446, marine, business radio) is all in one place: the CTCSS/DCS tone squelch
  now sits in the Squelch panel beside the carrier, noise and delta squelch.
- Digital voice: a colour-code squelch — play only DMR calls on one colour code (one repeater or
  network) and keep the others silent, the digital counterpart of a CTCSS tone squelch.
- The GSM page's Copy Wireshark command opens Wireshark by name on macOS (`open -a Wireshark`)
  instead of a fixed `/Applications` path, so a Homebrew install is found too.
- Phone numbers in messages: pager, ACARS, HFDL and trunked-radio (TETRA, DMR/P25) text now marks
  a 📞 beside any number written in international form (`+` or `00`), showing it in E.164 and a
  grouped national form with its country, offline. The number tells only its country and how it
  groups, never where the phone is.
- M17 stream signatures: a signed M17 voice stream is checked against public keys you add
  (Decryption keys › M17 signatures) and shows "signed by X, valid" or "invalid"; without a key it
  only shows as signed. ECDSA (secp256r1) over the stream, per M17 specification 2.1.0. Desktop
  only — the browser build shows a stream as signed but cannot run the check.
- Tyre sensors grouped into vehicles: on the 433/868 MHz device list, TPMS tyre-pressure sensors
  heard together again and again are grouped as one vehicle. A sensor pair now also has to be heard
  together a large share of the times either is heard at all, so two cars that briefly pass on a busy
  road are no longer merged. This session only — the IDs are the session's codes, so a vehicle cannot
  be followed from one session to the next.
- Remote controls grouped into households: keys, doorbells and switches whose button presses fall
  around the same times again and again are grouped as one household, under the device list. A second
  view groups remotes used at similar times of day (clustered on their hour-of-day pattern) as a
  coarser "similar daily rhythm". Counts and groupings only, session codes only — the same privacy
  stance as the vehicle grouping.
- Follower warning (opt-in, off by default): turn on "Watch for followers" on the 433/868 MHz
  device list and RustSDR keeps a record of which tyre sensors are heard at your places (your
  location rounded to about a kilometre) and warns when the same vehicle turns up at several of
  them. The warning is grouped by vehicle — a car's tyre sensors heard together are shown as one
  follower, not several. Only then are tyre-sensor codes kept stable across sessions (hashed with a
  salt on your computer); off, a code is new every run. Sightings are kept for a number of days you
  set and never leave your computer.
- Time signals: JJY (Japan, 40 and 60 kHz) joins the longwave clock decoder beside DCF77, MSF, TDF
  and WWVB; it reads JJY's reversed keying (carrier full at the start of each second) and reports
  Japan Standard Time.
- LoRa: Meshtastic traceroutes, neighbour lists, waypoints, map reports, acknowledgements and
  routing errors, power and air-quality telemetry; LoRaWAN frame headers with devices as labels.
- FT8 and FT4 decode weaker signals: ordered-statistics decoding after belief propagation (about
  0.5 dB), then a-priori decoding of CQs, calls to you and the station you work (about 1 dB more,
  marked a1–a3).
- Band opening alert: one notice (and MQTT message) when FT8/FT4 stations are heard on a band again
  after one to six hours of quiet, for three or more stations or a single one beyond a set distance,
  and only when the band was genuinely being listened to through both halves of the quiet spell.
- Watch list on decodes: your own rules over what the decoders hear — a callsign glob (W1*), a
  distance (DX beyond N km), a frequency, or a decoder event — each raising one notice and one MQTT
  message per rule per quiet time, and optionally a push to your phone through ntfy or Telegram
  (opt-in; the token kept with the other secrets).
- LoRa: soft decisions in the demodulation and error correction decode weak frames about 1.5 dB
  further down, and frames without a header decode with their length, coding rate and CRC flag set.
- Cubesats: CAPE-3 FEC frames, Swiatowid image packets, many more BY70-1 frames, and no false
  BEESAT-1 frames.
- Meteor LRPT keeps every frame of a real N2-4 pass.
- Meteor LRPT shows RGB 123 and 125 false-colour pictures with the channels lined up by scan time,
  turns a northbound pass north up (by itself from the orbit, or by hand) and saves the picture
  shown as PNG; N2-3 and N2-4 pictures land in the right place on the map also from a recording.
- Inmarsat aero reads the aircraft's own T-channel bursts and no longer loses the last frame.
- HFDL finds weak bursts it missed and retries bursts whose messages fail their check.
- ACARS, VDL2 and HFDL: a message whose text holds an alert keyword (emergency, mayday, pan-pan, medical, diversion, fire, smoke, security, severe weather and more, editable, whole words) raises a notice and an MQTT alert; the link-level housekeeping labels (`_d`, `Q0`, `SQ`) are hidden from the list unless you turn on "Show link-level messages".
- DAB weighs each carrier by its own noise, so a station still plays next to a narrowband
  interferer.
- DAB decodes Journaline text news: the root menu and the news and message pages a station
  broadcasts, with the menu links between them.
- 868 MHz: noise no longer shows as failed Wi-SUN or PCA 301 frames.
- The 5G cell scanner finds sync blocks up to 100 kHz off tune; the live LTE channel reads SIB1
  from real cells with a HackRF.
- The FM station list no longer misses a station caught in a quiet moment.
- RDS shows enhanced radio text, when the programme started (PIN) and North American call signs,
  and a 15B group that loses its second block is read from its fourth.
- Radiosondes: a fix further from the last good one than the balloon could have moved is dropped
  and the frame's other readings kept, so one bad frame no longer throws a sonde across the map; a
  new M10 or M20 shows from its second frame, so a bit error no longer invents a sonde.
- An encrypted RS41-SGM sonde says "encrypted" instead of "no fix".
- Radiosondes show the time each frame was sent, and the date where the sonde sends one; Chasemapper
  gets the sonde's own time.
- RS41 humidity is calibrated from the sonde's own factory data, and an RS41-SGP gives its
  measured pressure; before the calibration is in, no guessed values are shown.
- RS41 sondes show their subtype (RS41-SG, -SGP, -SGM), firmware, mainboard, whether burst kill
  is on and the kill countdown once it runs.
- Radiosondes go to Home Assistant over MQTT as map trackers (with height, climb and weather) when *Also send
  aircraft, drones and balloons* is ticked.
- SAME/EAS weather and emergency alerts pop up a notice (event name, areas and valid time) and, when Home
  Assistant is on, go to the broker on `<prefix>/same/alert`.
- Radiosondes: balloon bursts are noticed (a message, a Burst row, and a 💥 marker on the Balloons map at the top
  of the flight, and one MQTT message per balloon on `<prefix>/sonde/burst` when Home Assistant is on). The Meteo-Radiy decoder is the MRZ-H1 (MP3-H1), checked on frames of a real flight, with the
  serial as SondeHub shows it, each second reported once, and the latitude/longitude frame variant. The RS41's
  configuration table is checked by its own CRC and adds the set frequency, the mainboard and pressure-sensor
  serials and the launch altitude.
- APRS at 1200 baud: parallel slicers for tilted (de-emphasised or pre-emphasised) audio, single
  and double bit errors repaired, and FX.25 packets corrected, each packet reported once.
- Four more radiosondes: Lockheed Martin LMS6-403, Changfeng CF-06 (600 bit/s), Meteosis MTS01 and
  Weathex WxR-301D (plain and PN9), with position and height (and speed, climb, battery and
  temperature where the type sends them), checked on frames of real sondes.
- Radiosondes: the Changfeng GTH3 (serial and position), the Indian PS-B3 (position, temperature and
  humidity) and the NCAR RD41 dropsonde (position, fall rate, pressure, temperature and battery) are
  decoded too, built from their formats without a recording to check them on.
- Sonde scan: a band that steps through 400–406 MHz in four steps, every sonde in each, longer
  where sondes are usually heard, and holding while one comes down within 30 km.
- Every sonde in view: a band that decodes every radiosonde within about ±1 MHz at once, each
  balloon on its own channel, with the frequencies listed in the panel.
- A sonde close enough to overload the receiver (heard but not decoding) turns the gain down
  6 dB at a time, and back once it is gone; sonde frames without their own time get one from
  the frames around them, marked as estimated.
- Every sonde frame carries its frequency and signal-to-noise ratio, shown with the telemetry;
  Meisei sondes now send their time and date; iMet serials use the real frequency (it was 0).
- RS41 sondes with an ozone sonde or other instrument on board: the instrument is named, its
  readings listed, and ozone gets an estimate and its own profile chart.
- Landing prediction: a button asks SondeHub's flight predictor where the selected balloon will
  land and draws the path, burst and landing on the map; only the balloon's own data is sent.
- Nearby sondes: one button asks SondeHub which sondes were heard within 300 km in the last hour,
  with your position rounded to about 10 km and only after a one-time question; a click tunes.
- The SAME/EAS decoder is in the AI's decoder list, the band list (the seven NOAA Weather Radio
  channels) and the service table.
- iMet-1-RS sondes are told apart from the iMet-4 and get the same ID SondeHub gives them; a
  sonde silent for a minute is treated as new.
- RS92 sondes give their temperature, humidity and pressure once their calibration is in.
- A balloon's track can be saved as GPX (position, height and the sonde's time) from the
  Radiosondes panel.
- SondeHub upload: the sondes you decode go to SondeHub's map under your callsign, every 2 s, only
  frames from your own radio with the sonde's own time; off until switched on in Settings ›
  Network, marked as test data until you untick Testing, and your position only if you share it.
- Radiosonde fixes can go to Chasemapper and other sonde-chase programs (horus_udp, UDP 55672),
  off until switched on in the Radiosondes panel.
- Victron with your key: inverters, Smart Lithium batteries, Lynx Smart BMS, Multi RS, VE.Bus
  inverter/chargers and DC energy meters (ported from victron-ble, Unlicense).
- Tyre sensors: Nissan, Schrader FSK (Hyundai i20) and generic solar valve-cap sensors now decode;
  Jeep tyres already read on the Citroën sensor's alternate pressure (ported from rtl_433, GPL-2.0-or-later).

### Radios
- Calibrate is a card on the Tools page and a step-by-step wizard: choose a reference (FM stations,
  a known carrier from a short list or typed in, a phone mast, GPS, or by hand on a station), measure,
  and save the new correction for the dongle. Every saved correction is listed with a name of your
  own, can be edited, forgotten, applied to the open radio (a dongle whose serial changed), and
  exported or imported as a JSON file; an import replaces an entry only for the same dongle.
- Raspberry Pi nodes over UDP: type `udp://pi.local` to take the samples as datagrams beside the TCP
  connection; a lost datagram becomes silence of the same length, so timing holds, and the tab's
  status dot counts the samples lost. Desktop only.
- Raspberry Pi nodes over their WebSocket port: type `ws://pi.local:7374` (the port given to
  `rustsdr-node --ws`) to reach a node where only HTTP gets through. Desktop only.
- KiwiSDR: a password for a Kiwi that wants one (typed under the address, kept with the secrets for
  that Kiwi), and a Kiwi behind a converter is tuned in real frequencies from the offset it reports.
- SDR++ Server: zstd-compressed samples for a slow link (*Compressed samples* in the radio settings),
  read with the pure-Rust ruzstd.
- The demo radio now has a signal for every decoder that can be synthesised at its sample rate: added
  a NOAA Weather Radio SAME/EAS alert (a Required Weekly Test) on 162.550 MHz for the weather-and-
  emergency-alerts decoder, and the shortwave Buzzer (UVB-76) on 4625 kHz for its radio preset. (DJI
  DroneID and FreeDV RADE still have none: DroneID needs more bandwidth than the demo radio offers,
  and no open encoder exists to synthesise a RADE waveform.)
- The demo radio runs up to 15.36 MS/s and has a DJI drone sending DroneID on 2414.5 and 5741.5 MHz,
  so every decoder except FreeDV RADE now has a demo signal.
- Presets: the 22 FRS channels (US/Canada licence-free walkie-talkies, 462/467 MHz, shared with
  GMRS) join the preset list, beside the European PMR446 channels.
- ATS-Mini pocket receiver as a source: its headphone audio becomes IQ, RustSDR tunes it and sets
  its mode over USB serial, and band scans, the FM station list and the Band monitor work on it;
  a demo ATS-Mini too.
- HackRF: sweeps mark its own spurs; calibrate picks a rate it supports; DVB-T and the engine keep
  up at 10–20 MS/s.
- IQ recordings round to the nearest level, so a weak signal recorded as .cs8 still decodes.
- `rustsdr listen --decode` without `--mode` plays only the decoders' own sound.
- IQ recordings from HDSDR, SDR-Radio and SpectraVue open at their own frequency, read from the
  WAV's auxi chunk or from kHz or MHz in an HDSDR file name.

### App
- Assistants added with the app's one-click setup connect again: `rustsdr mcp --connect` reads
  the token from the encrypted secrets file.
- `rustsdr serve` listeners and `rustsdr mcp` assistants can no longer set where a decoder writes
  files (DATV and DVB-T recordings, DMR and JS8 WAV folders, Falcon 9 video, a flowgraph's File sink).
- `rustsdr-node` refuses to start with an empty or cut-short pairing-code file instead of letting
  anyone connect.
- A settings save that fails (a full disk) is tried again, and on exit, instead of being lost.
- Map: the mouse wheel zooms instead of moving the map; aircraft labels no longer cover each
  other (the selected aircraft's always shows, your own radio's before OpenSky's, the rest on
  hover).
- Tools: the cards wrap onto the next row instead of running off the right edge.
- Level meter: a pointing aid for any carrier, the spectrum ±25 kHz around the receiver and the
  azimuth and elevation of the Inmarsat-C satellites (or any geostationary one) from your location,
  opened from the STD-C page.
- Radar tab: an HLK-LD2450 24 GHz radar sensor on a serial port, its three targets in a plan view
  with the coverage wedge, trails and a 90° turn, the last frame as JSON, and each frame to MQTT.
- Map: *Digitraffic ships* under the Ships map's *Layers* (off by default) adds the ships Fintraffic's
  Digitraffic AIS service reports in view, once a minute while on (Finnish and Baltic waters only),
  drawn hollow beside the ships your own radio hears, with name, MMSI, speed and course on hover, and
  the credit on the map. Never mixed into your AIS log, MQTT or statistics.
- Map: watch areas (circle, polygon or corridor with a width) drawn on the Aircraft and Drones
  maps and saved; a notice, an MQTT message and the watch list's webhook when a drone or an aircraft
  below the area's altitude enters, once per entry.
- Bluetooth attack watch: popup spam and floods in this computer's Bluetooth adverts (Apple,
  Samsung, Swift Pair and Fast Pair families from many devices, one payload replayed from several,
  address churn, one name from many devices, a cloned iBeacon, beacon floods), with Air Watch's
  tuned thresholds, as notices and MQTT alerts; devices counted by hashed keys, never addresses.
- Attack-watch alerts: five levels from info to critical, each alert held back for a cooldown per
  alert and level (info 300 s down to critical 15 s) unless it rises to a higher level, and
  acknowledged without being deleted; sent as a notice and on MQTT (`<prefix>/alert`).
- *Fit all receivers*: with several receivers on one radio, a centre at least 20 kHz from the DC
  spike with no receiver's mirror image within 25 kHz of another receiver; marked ⚠ when the
  current centre is bad for them.
- Right-click menu on the spectrum and waterfall: tune here, add a memory, what is this signal?,
  copy the frequency, set or remove a marker, and the stations there from your channel lists and
  the EiBi schedule.
- Channel scan: each channel stops the scan at its own threshold learned from its own noise, a
  channel noisy from the start no longer stops it, the threshold follows the noise or stays where
  you drag it, and every stop goes in a heard list saved as CSV.
- Tropo forecast for VHF/UHF in ☰ › *Space weather…*: press *Fetch* and the next 24 hours show
  normal, bends strongly or ducting with the steepest refractivity gradient in the lowest 2 km, from
  Open-Meteo; only your grid square's centre is sent, at most every 3 hours.
- One sound output per receiver: 🔊 Sound › *Selected receiver plays through* plays a receiver on its
  own speakers or headphones instead of the main mix. Desktop only.
- Reverse API for `rustsdr serve`: `--reverse-api URL` POSTs each tuning, receiver and decoder
  change to your URL as JSON (`--reverse-api-events` to choose which); off unless you set it.
- Audio over the network in stereo (left and right interleaved, as gqrx and SDR++ send it), and over
  TCP: a port that streams the same 16-bit audio to every program that connects (Settings › Network).
- MeshCore hashtag channels: type `#name` in Decryption keys with no key, and its messages are read.
  Messages that cannot be read say why: a direct message only its two nodes can read, or a channel
  (by its hash) none of your keys fits.
- Gain first in Tune: the radio's gain (with Automatic) is the top section of the Tune tab,
  besides the Radio page.
- A radio opened for the first time opens Calibrate once, so its frequency error is measured
  against FM stations before narrow signals are missed.
- Conversation hunter: another source tab's radio can listen to each conversation while this one
  keeps sweeping.
- Callsign lookup: right-click a decoded FT8, JS8, WSPR, APRS, PSK, RTTY, FreeDV or skimmer line
  (or a JS8 station) to open QRZ.com, HamQTH, HamCall or your own lookup page.
- Map: *Find repeaters in view* shows amateur repeaters from OpenStreetMap (downloaded on request).
- Antenna tab: an axial-mode helix (satellites, GPS, QO-100, Wi-Fi) with coil, reflector, gain,
  beam, axial ratio, the 50 Ω match, a drawing and a build spec.
- Bench instruments over SCPI (LXI, port 5025): a command panel, a signal generator set to the
  receiver's frequency, a spectrum analyser's marker read back.
- Jog dial: a Contour ShuttleXpress or ShuttlePRO tunes by step and by shuttle rate, with five
  mappable buttons.
- Big frequency display as a tab, optionally spoken when the frequency settles.
- Packet error rate test (receive side): decoded frames carrying a test pattern counted against
  what was sent.
- Digital FPV from a ground station: MAVLink telemetry over UDP into the drone list and map, RTP
  H.264 video saved as a file.
- Connections tab: every network server and client the app has open, with its state and address.
- IoT devices: switch your own MQTT devices (Tasmota, Shelly, Zigbee2MQTT, Home Assistant) and
  watch sensors through your broker; a command goes out only on a click.
- Pager rules on the watch list: match messages by capcode list or range and/or text, and send each
  rule's matches to a notice, speech, its own MQTT topic or a push.
- LimeRFE front end (receive side): pick the RX channel, attenuation and notch over USB serial,
  follow the radio's frequency, read power and SWR. Its transmit path is never switched on.
- `sdr-app --instance NAME` runs a second instance with its own settings folder and its name in the
  window title (another radio, another JS8 or rig setup).
- Screen (TEMPEST) mode picker now shows the chosen visible resolution beside the total it expands
  to, e.g. "1920 × 1080 (2200 × 1125 total)", so picking a mode no longer looks like it jumped to an
  unrelated number: the total adds the blanking the monitor clocks out, and its pixel clock is what
  the radio tunes.
- Keyboard (TEMPEST) tab now offers the same one-click tune targets as the Screen tab: the 12 MHz USB
  clock and the harmonics of it the radio can reach, instead of only naming the 10–18 MHz band.
- Screen (TEMPEST) reconstruction is steadier and clearer: the blanking interval is found by scoring
  whole candidate windows against the rest of the frame instead of the single quietest run, so a dark
  picture still lines up; an adjustable Low-pass smooths each row to lift weak video out of the noise; and
  the help now explains that a wider radio resolves more detail and that a directional antenna with an
  amplifier and a band-pass filter around the harmonic raises range, with a table of common modes and
  their pixel clocks.
- Screen (TEMPEST) finds the frame rate with an FFT (Wiener–Khinchin) autocorrelation and re-measures
  it every averaging block, so the search is faster and a slowly drifting monitor clock no longer
  smears the picture vertically over time.
- Screen (TEMPEST) has an Auto-detect button that finds the refresh rate and line count from the
  signal (a 48–92 Hz search) and sets the mode picker to what it found, so you no longer need to know
  your monitor's exact mode; the mode list still overrides it.
- Screen (TEMPEST) has a Scan harmonics button that tunes each listed pixel-clock harmonic in turn,
  measures how well the screen locks, and settles on the strongest, instead of trying each by hand.
- Presence counter now shows, under the live sparkline, when each kind of device is usually heard by
  hour of day (UTC) as a small heat strip per kind — tyre sensors, weather sensors, other ISM, ships,
  aircraft — so a daily rhythm stands out, and by season once the receiver has run across months. It
  stays counts only: each finished hour's device count is summed into its hour-of-day and season
  slots, no ID or hash is kept, and each row is shaded against its own busiest hour or season.
- "What your own devices give away": star your own 433/868 MHz device (a remote, alarm sensor, tyre
  sensor or meter) and a panel under the list shows how often and at which hours of the day its fixed
  ID is heard — what a receiver nearby could log about you. Only starred devices are kept, by their
  ID in the clear, on your computer; everything else stays counts-only and hashed.
- Map now has a "Clear" button at the top (beside Centre and Layers) that forgets the detected markers
  of the kind you are viewing — aircraft, ships, stations, balloons or drones — leaving your location
  and the other kinds alone; live decoding fills them in again as it hears each anew.
- Clicking an airport on the map now opens its tower, ground, ATIS and other frequencies as buttons:
  click one to tune the radio there in AM, instead of reading the numbers off the hover and dialling
  them in by hand.
- Aircraft on the map now show their track state by colour — live while being heard, coasting once
  reception lapses, then ended — and once a plane is no longer live its label says so and how long
  ago it was last heard.
- Wireless M-Bus "listening" hint now notes that some heat-cost allocators (Metrona, Brunata) send
  only a few times a day and a few need a button press, so you are not left waiting on a meter that
  will not speak for hours.
- Raw-radio (IQ) recording set to "leave out squelched" now writes only while the squelch is open,
  with a pre-roll before and a hang after so nothing is clipped; a long recording can also roll over
  to a fresh file once a day at an hour you choose instead of at midnight.
- Broadcast schedule (EiBi shortwave): download a season's schedule on request, and the Listen
  Sound panel shows which station is scheduled on the tuned frequency and what is on air now; a
  Tools scan logs, per broadcast band, which scheduled broadcasts your receivers actually heard.
- Each receiver in the Receivers list shows its decode rate over the last 10 s and how far its
  signal sits above its own noise floor, so a weak or mistuned receiver stands out at a glance.
- A Meteors tool: which annual meteor showers are active now, their expected rate from the peak ZHR,
  and each radiant's altitude through the coming night at the forward-scatter midpoint between your
  receiver and the transmitter (the GRAVES radar by default), sorted into rising, high and setting
  windows for meteor-scatter listening.
- Map: optional CQ-zone and ITU-zone outlines (hamradio-zones-geojson, MIT, downloaded on request),
  with a toggle for each; a decoded station's CQ zone, ITU zone and DXCC entity show beside its
  callsign in the JS8 log.
- Map: airport tower, approach, ground and ATIS frequencies (OurAirports, public domain, downloaded
  on request next to the airport layer); point at an airport to see its name and frequencies.
- Map: current POTA (parks), SOTA (summits) and WWFF (flora/fauna) activation spots, fetched on
  request from each programme's public spot API and refreshed with the same button; point at a spot
  for the activator's callsign, frequency, mode and reference. Kept in memory for the session only.
- Meshtastic: pick a region, preset and channel name in the decryption-keys panel to tune the
  receiver to that channel's exact frequency slot.
- Space weather also shows the F10.7 solar flux, the solar wind speed and Bz, the Kp forecast,
  D-RAP HF absorption and the aurora chance and oval edge at your location.- ADS-B: RustSDR feeds Virtual Radar Server, tar1090, PlanePlotter and the FlightAware or ADS-B
  Exchange feeders as dump1090 does: Beast on port 30005 and BaseStation (SBS) on port 30003, under
  Settings › Network › Other programs or with `--beast` / `--sbs` on `rustsdr listen`, `rustsdr serve`
  and `rustsdr-node`. Off by default, and this computer only unless you allow others.
- ADS-B: GDL90 output over UDP for flight apps (ForeFlight, Garmin Pilot, SkyDemon and other EFBs):
  tracked aircraft go out as GDL90 traffic on UDP port 4000, under Settings › Network › Other programs.
- ADS-B: messages with two weak bits wrong are repaired (one wrong bit already was), and noise is
  less often taken for the start of a message, so a little more traffic gets through.
- AIS: AIS-SART, man-overboard and EPIRB-AIS devices are recognised by their MMSI and tagged in
  the ship list and on the map; a real one pops up a notice once, test transmissions are marked as tests.
- 406 MHz beacons: first-generation bursts with up to three wrong bits in the first part and two in
  the second are corrected and decoded, and the line says how many bits were fixed.
- DRM: the text message a station sends with its audio now shows on the DRM page, and the demo DRM
  station sends one.
- macOS notifications come from RustSDR itself: clicking one brings RustSDR forward instead of
  opening Script Editor (when started as RustSDR.app, as releases are).
- FT8, FT4 and WSPR decodes go to programs that listen to WSJT-X (GridTracker, JTAlert,
  loggers), with the dial frequency and mode, when Settings › Network › *WSJT-X UDP messages* is on.
- A heard log: every decode that names a station adds a row (call or id, mode, band, time,
  receiver) to a bounded in-memory log on each decoder page, exported as ADIF, CSV or the SOTA
  shortwave-listener (SWL) CSV.
- One job at a time: the rail picks Listen, Decode, Identify, Survey, Map, Tools or Settings and it
  fills the screen; there is no tab bar and nothing is drawn side by side. What uses the radio shows
  in the top bar with Stop, and switching jobs never stops it. Every page opens with its title, one
  line and its main button, its sub-tasks are tabs, and every heading is a full-width bar that folds.
- Listen is the only job with a side panel: Tune, Sound and Station (Receivers in Advanced). The
  source button opens the Radio page: Sources, Radio settings and Share.
- A decoder has one page: before it starts, what it is, its band and Start; while it runs, its name,
  a live count and Stop, and the tabs it needs from Table, Map (only its own stations), Signal (the
  picked row's pulses and bits), Send and Settings. Starting a second decoder asks first.
- The Map shows one kind at a time: Aircraft, Ships, Stations, Balloons, Drones or Satellites, opening
  on what is being decoded; View on map opens the right kind with the thing picked. Stations at one spot
  (sensors and meters heard strongest where you are, ships in a harbour) draw as one marker with a
  count, labels never overlap, and a click on a group lists it to pick from or zoom into.
- Tools opens a home of cards grouped by task; the band monitor's live view, log and watch list,
  Identify's pages, and the Window and Network settings are tabs.
- The start page asks what you want to do: listen, see aircraft, follow ships, read sensors, identify
  a signal, play a recording, learn with the demo, measure an antenna or watch for drones. Each opens
  your radio (or the demo radio) and goes straight there; rarer ways to connect sit under
  *More ways to connect*.
- Antenna analyser without a NanoVNA: your own SDR with a noise source and a bridge, phase from two
  coherent receivers, and a noise bridge on the demo radio.
- The Yagi, discone, QFH and dish are in the main antenna picker.
- The app checks for a newer RustSDR at start and then daily, with a download for this system; it
  can be switched off in Settings › Window.
- The 3D spectrogram zooms with the wheel or a pinch, pans with Space and drag, and resets on a
  double-click.
- The demo radio no longer reads as overloaded.
- The Band monitor has the TETRA downlink (390–395 MHz) beside the uplink.
- Workbench Analyse: the picked emission's card and modulation views sit beside the emission list,
  and the capture panel folds away once a recording is loaded.

### Project
- Every merge to `main` (through a pull request) that passes CI is released for macOS, Windows, Linux and the browser
  at one new version.
- Debug builds no longer stop on arithmetic overflow.
- WSPR joins the golden tests: `testdata/golden.sh` fetches the WSJT-X project's WSPR sample and
  checks the decoder recovers its strong signals. The recording is downloaded on request, never
  committed, and the tests skip when it is absent.
- The GNSS receiver has a synthetic constellation generator (ported from gps-sdr-sim): a set of
  ephemerides and a truth position become a geometry-correct GPS L1 C/A baseband — real ranges,
  Doppler and nav message — so a test checks the receiver acquires each satellite and fixes back to
  the known position, no antenna needed.

## Earlier, after 0.1.0

### New decoders
- HFDL (HF Data Link) on shortwave: squitters, logons and logoffs, position and frequency data.
- Inmarsat Classic Aero P-channel at 600 and 1200 bit/s, with ADS-C reports.
- Cubesat telemetry: AX.25 at 1200 Bd AFSK and 4800/9600 Bd G3RUH, GOMspace AX100 frames.
- PSK31, PSK63 and PSK125: every signal in the passband at once.
- VOR and ILS: the radial from a VOR, the DDM of a localizer or glideslope.
- COSPAS-SARSAT 406 MHz distress beacons (first generation).
- MPT 1327 trunking control channels; MDC1200 and FleetSync bursts.
- LoRa APRS on 433.775 MHz; MeshCore and Meshtastic channels with keys you enter.
- More radiosondes: Meisei iMS-100 and RS-11G, Meteolabor SRS-C50, Meteo-Radiy MRZ-N1.
- Weather sensors (LaCrosse, Bresser and more) on 433/868 MHz.

### Decoders improved
- DRM plays real broadcasts; DAB shows now/next from the programme guide and the transmitters heard.
- TETRA reads real cells: identity, call setup, SDS text and positions.
- Meteor-M N2-3 and N2-4 LRPT pictures.
- RS41 sondes decode through much more noise; DFM and M10/M20 give their readings.
- AIS reads all 27 message types; Mode S gives selected altitude, heading, speeds and weather.
- FLEX pagers at all speeds; DMR vendor layouts, call bit error rates and data.
- RDS and DVB-T show accented letters correctly; RDS shows alternative frequencies.
- JS8 decodes all four speeds at once and reaches about 1.5 dB deeper; it measures and corrects
  clock drift, keeps a call activity table, logs QSOs to ADIF, and talks to WSJT-X and N1MM
  listeners; the JS8Call API answers the station, selection, text and inbox requests too.
- JS8 decodes JS8 60 too, shows messages before the period ends, and reaches 0.5 to 1.5 dB deeper
  again; the call activity has JS8Call's icons, who-hears-whom and is kept across restarts; QSY to
  centre, an input meter, a TX attenuation fader, pills and word completion in the transmit box,
  and the missing-frame mark.

### App
- A left rail with the six areas (Listen, Decode, Identify, Survey, Map, Tools); resizable rail
  and spectrum strip.
- Flowgraph: build a receiver from blocks on a canvas.
- Survey: room sweep, places, band monitor and this computer in one tab; Bluetooth and Wi-Fi radar.
- Signal Analysis: measurements, likely matches and the Danish frequency register's licences.
- Calibrate on FM stations, a phone mast or GPS.
- One tool uses the radio at a time, and the radio comes back as it was when it stops.
- Automatic gain, lost-sample reports and each radio's tuning range respected.
- HackRF firmware sweeps; RTL-SDR sticks with E4000 and FC0012 tuners.
- Sound cards that cannot run at the stream's rate play resampled.
- Screen readers find the spectrum and the signal meter by name.
- Web receiver: HTTPS (`--tls`, or your own certificate), an aircraft map, a documented API
  (`/api/docs`) and a spectrum-only WebSocket; `rustsdr remote` speaks https://.
- Assistants can list, save, load and delete named configurations, and follow trunked calls.
- The browser build asks the AI about a signal too, with your key, sent from the browser.
- Receivers' IQ over a WebSocket from `rustsdr serve` (`/api/iq`); a receiver can be recorded
  while its IQ goes out.
- SoapySDR radios: antenna input and baseband filter, where the module reports them.
- Raspberry Pi node: a setup file on the boot partition, logs in RAM, watchdogs, listening along
  on a radio someone else tunes, and a WebSocket port.

### Speed
- Much less work per sample in the resampler, filters, GNSS, DAB, DVB-T, TETRA, LoRa, the digital
  voice sync and vocoder, CTCSS and selcall; one shared Viterbi decoder.
- Receivers on one frequency share their mixing; long lists draw only the rows in view.

### Project
- CONTRIBUTING.md, SECURITY.md, issue and pull request templates.
- THIRD_PARTY.md lists every part taken from another project; an open-source survey compares each
  decoder with the open-source ones for the same signals.

## 0.1.0

The first release: the desktop app (macOS, Windows, Linux), the browser build, the `rustsdr`
command line and the web receiver, with RTL-SDR, HackRF, MSi2500, SoapySDR and rtl_tcp radios,
recordings, a demo radio, and Raspberry Pi nodes.
