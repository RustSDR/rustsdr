# Transmission — learning on the HackRF, and two paths through your own rig

**RustSDR is receive-first, and transmitting is for learning.** Three paths send:
- **the HackRF, for learning:** test signals and the modes RustSDR decodes, sent only where the user
  may send them (below);
- JS8 and FT8/FT4 text through a licensed operator's own transceiver;
- the armed packet BBS gateway, through the same rig.

Transmitting is restricted almost everywhere: most bands need a licence, the licence-free bands have
power and duty-cycle limits, and a careless signal can disturb safety services. Every path goes
through the same gate, and the list under *Never* stays closed. See [PURPOSE.md](PURPOSE.md).

## HackRF transmit for learning (built on the desktop and the command line)

The HackRF One sends 1 MHz–6 GHz, half-duplex, up to 20 MS/s, at roughly −40 to +15 dBm depending on
frequency and gain. Its output is not filtered: harmonics and images go out with the signal.

### Where it may send
1. **Conducted: a dummy load, or a coax cable with at least 40 dB of attenuation into your own
   receiver, or a shielded box.** Nothing is radiated, so the band gate is lifted for learning and for
   testing RustSDR's own receivers. The user confirms this mode per session; the HackRF's amplifier
   stays off and its gain low. The protected bands below stay refused even here, because software
   cannot tell a cable from an antenna.
2. **Over the air in the licence-free SRD segments** of `config/transmit-bands.json` (433.05–434.79 MHz
   at 10 mW, 868.0–868.6 MHz at 25 mW and 1 % duty cycle, 869.4–869.65 MHz at 500 mW and 10 %,
   2.4 GHz at 10 mW): test signals, frames for your own devices and two of your own radios talking.
   The gain is capped so the radiated power stays under the segment's limit for the antenna the user
   states, and the duty cycle is counted.
3. **Over the air on the amateur bands,** with your callsign (Settings › Transmit), inside the IARU
   Region 1 band plan, identifying with the callsign as the licence requires. A low-pass or band-pass
   filter is required for the band (the Transmit tab reminds you while amateur mode is picked).

**Protected, refused in every mode:** aviation (108–137 MHz, 960–1215 MHz, so also ADS-B, UAT and
VOR), marine (156–162.05 MHz, so also AIS and DSC), the 406 MHz distress band, GNSS (1164–1300 and
1559–1610 MHz) and mobile-network bands. Their decoders are tested with generated IQ files instead.

### What the HackRF can send
What each mode may send. Not every row is built yet: *What is built (HackRF)* below lists what RustSDR
sends today.

| Signal | Conducted | SRD | Amateur |
|---|---|---|---|
| Carrier, tones, two-tone, sweep, chirp, noise (signal generator) | yes | yes | yes |
| IQ playback of your own recordings (never rolling codes, never other people's devices) | yes | own fixed-code devices only | own signals only |
| AM, NFM, WFM (stereo, RDS) and SSB voice from the microphone or a file | yes | narrow modes, within duty cycle | yes, where the band plan allows the mode |
| CW and WSPR beacons, RTTY, PSK31, FT8/FT4, JS8 | yes | no | yes |
| SSTV, APRS/AX.25 packet, POCSAG on amateur paging, M17 | yes | no | yes |
| ATV, DATV (DVB-S/S2, e.g. the QO-100 uplink with an amplifier and filter), spectrum painting | yes | no | yes |
| Fixed-code OOK/FSK frames (PT2262, EV1527, Intertechno and other fixed codes), own sensor frames to test decoders | yes | own devices only | no |
| LoRa and Meshtastic/MeshCore to your own nodes, a BLE beacon of your own, ANT+ to your own watch, nRF24 to your own devices | yes | yes, within the segment's limits | no |
| DAB, DVB-T and other broadcast test signals to test the receivers | yes | no | no |

### Rules every HackRF transmission follows
- **Enable transmit** per session, with the mode (conducted, SRD or amateur); never saved, off at every start.
- `sdr_core::tx::check` on the whole signal (centre ± half its width), plus the protected list, in the
  engine, so no plugin, API or assistant can get around it.
- A power cap per segment (HackRF gain and amplifier), a duty-cycle counter for SRD segments, and a
  timeout (60 s per transmission unless the mode needs longer and the user raises it).
- A visible red ON AIR bar with Stop (Esc stops too), a log of every transmission (time, frequency, width, power
  setting, length), and a dry run that writes the IQ file instead of sending.
- Nothing is sent without a click; assistants cannot send, and the command line needs
  `--i-understand-this-transmits` (not for a dry run). Beacons repeat only while
  armed, as the packet BBS does.

### What is built (HackRF)
- **Driver:** HackRF transmit on the desktop (bulk OUT to endpoint 0x02 in 262 144-byte transfers,
  TX gain 0–47 dB, amplifier off unless asked, a zero transfer and mode OFF at the end; off on Stop,
  on any error, on drop, and by the firmware's underrun limit after 0.5 s without samples). Half-duplex:
  a receiver on the same HackRF closes while it sends and reopens after at the same settings. Not in
  the browser build yet.
- **Sample path (every signal):** the first 100 ms made before the transmitter turns on, a linear
  5 ms fade in from zero to the first sample and out from the last one (added around the signal, so
  none of it is lost), TPDF dither of under one step before the 8-bit DAC (exact zeros stay zero),
  and on Stop a fade out and a drain of what is queued (at most four USB transfers); a timeout or an
  error still turns it off at once. Each transmission logs how often the radio ran out of samples
  (its USB queue ran empty), shown in the Transmit tab.
- **Gate:** `sdr_session::transmit::Transmitter`, the one path to `open_tx`: the protected list
  (`config/transmit-protected.json`, every mode), the three modes with the table above per signal
  (`Plan::refused`: SRD refuses the amateur modes, wide FM and spectrum painting, amateur refuses
  fixed-code frames, broadcast test signals go out in conducted mode only), the timeout, the duty cycle (`duty`
  in `config/transmit-bands.json`: 10 % at 433 and 869.5 MHz, 1 % at 868 MHz), the log, ON AIR and Stop.
  Power is estimated from the HackRF's documented maximum (15 dBm to 2.75 GHz, 5 dBm to 4 GHz, 0 dBm
  to 6 GHz at gain 47 with the amplifier) less 11 dB without the amplifier, so caps err low. Conducted
  caps the gain at 20 dB (at most −23 dBm). The 23 cm amateur band lies in a protected GNSS band, so it is refused.
- **Signal generator** (`sdr_dsp::siggen`: `carrier`, `tone:HZ`, `two-tone:HZ,HZ`, `sweep:FROM,TO`,
  `chirp:FROM,TO`, `noise`) and **`rustsdr transmit-sdr`** (docs/guide.md), with `--dry-run` writing
  the exact cs8 IQ.
- **IQ playback** of your own recording (`file:PATH`, sent at the rate it was recorded at; its whole
  band counts as the signal's width).
- **Voice and the amateur digital modes** (`sdr_txmodes::parse`, modulators in `sdr_dsp::modulate`),
  each one decoded back by RustSDR's own receiver in the tests and its width (40 dB down) inside what
  the gate checks:
  - Voice from a WAV file: `am:` (3 kHz audio), `nfm:` (2.5 kHz deviation or `nfm:FILE,DEV`, 750 µs
    pre-emphasis, 3 kHz audio), `wfm:` (75 kHz, 50 µs; stereo with the 19 kHz pilot when the file is
    stereo; `,ps=NAME,pi=HEX` adds RDS at 57 kHz, the station name in groups 0A, band-limited to ±2.4 kHz), `usb:` and `lsb:` (300–2700 Hz).
  - Voice from the microphone in the Transmit tab (desktop): `am:mic`, `nfm:mic[,DEV]`, `wfm:mic`
    (mono), `usb:mic` and `lsb:mic` (`sdr_dsp::modulate::Live`): the default sound input, opened on
    a thread of its own, modulated block by block with the file modes' filters and widths, at a
    fixed gain with a clipper before the filter (so loud sound cannot widen the signal); an
    endless signal, so it runs until Stop or the Length, at most the timeout. Not on the command line.
  - `cw:TEXT[,WPM]` (the carrier keyed with 5 ms raised-cosine edges); on USB at 1500 Hz audio, so
    the RF is the dial plus that: `rtty:` (45.45 Bd, 170 Hz, at 2210 Hz), `psk31:`, `ft8:`, `ft4:`,
    `js8:CALL,TEXT`, `wspr:CALL,GRID,DBM` and `sstv:IMAGE[,MODE]` (Robot 36 unless named);
    `aprs:SOURCE>DEST[,PATH]:TEXT` (1200 Bd AFSK on NFM, 3 kHz deviation) and `pocsag:RIC,TEXT` (1200 Bd
    FSK, ±4.5 kHz).
  - Fixed-code OOK frames for your own SRD devices, with the pulse timing (T = 350 µs) the ISM
    channel decodes them by and 40 µs raised-cosine edges, sent N times as a remote does (default
    10): `ook:pt2262,CODE[,N]`, `ook:ev1527,ID,BUTTON[,N]` and `ook:intertechno,HOUSE,UNIT,on|off[,N]`
    (the code-wheel kind, which the ISM channel shows as *arc*). Fixed codes only; the SRD
    segment's power cap and duty cycle apply.
  - Frames in the ISM channel's own layouts, to test your own switches, sensors and receivers, built
    with its test encoders and sent ten times like the fixed codes: `ism:PROTOCOL,FIELD=VALUE,…` for
    `newkaku` (id, unit, cmd on/off/allon/alloff/dim, dim), `alecto_v3` (id, temp, hum) and
    `conrad_pool` (id, temp), the layouts whose encoders exist. Every car key, gate and garage
    remote, alarm, blind and tyre sensor layout is refused by name, as is anything with a rolling
    code; SRD and conducted mode only.
  - Frames for your own nodes and devices, read back in the tests by the LoRa and packet channels;
    SRD and conducted mode only: `lora:PRESET,HEX` (a raw frame at a LoRa channel preset's
    spreading factor, bandwidth and sync word), `meshtastic:CHANNEL,KEY,TEXT` and
    `meshcore:CHANNEL,KEY,TEXT` (text on a channel whose key you hold, encrypted with that key;
    `,preset=` and `,from=` choose the modem preset and the sender), each at coding rate 4/5 with a
    16-symbol preamble and band-limited to the LoRa bandwidth, which is its width;
    `ble:CHANNEL,NAME[,DATA]` (a non-connectable advert from a random static address made from the
    name), `ant:hr,DEVICE,BPM` and `ant:DEVICE,TYPE,PAGE` (ANT+ pages) and
    `nrf24:RATE,ADDRESS,PAYLOAD` (Enhanced ShockBurst, no acknowledgement asked), GFSK built at four
    samples a bit, that rate their width. One frame each; `repeat:` makes a beacon of it.
  - Spectrum painting, `paint:IMAGE[,SECONDS[,WIDTH]]`: each line of the picture is a set of tones,
    one per column, each as strong as its pixel on a 40 dB scale (black is off), repeated for its
    share of the time; the bottom line first, so the picture stands upright on a waterfall whose
    newest line is on top. Default 10 s and 200 kHz wide; at most 30 s and 500 kHz, since the
    whole picture is built before it is sent.
  - Broadcast test signals for RustSDR's own receivers, **conducted mode only** (the gate refuses
    them in SRD and amateur mode, `Plan::refused`): `dab[:LABEL]`, the DAB receiver tests'
    ensemble (an MP2 and a DAB+ service, labels, dynamic label, slideshow, programme guide) at
    2.048 MS/s, and `dvbt`, the DVB-T receiver tests' multiplex (two services; 8 MHz, 2k, QPSK,
    rate 1/2, guard 1/4) at the elementary rate, both built by the receivers' own `synth` modules.
    Each is a period that repeats seamlessly (480 ms of DAB; two DVB-T super-frames, 504 packets)
    until Stop or the transmission's length; the whole band of its rate counts as its width.
    DRM is not offered: its synthesiser fills in tables the standard defines, so only RustSDR
    would decode it.
  - `,id=CALL` at the end of any of them adds a CW identification after the signal (an 800 Hz tone
    on voice, inside the passband on the digital modes; `DE CALL` on CW).
  - FT8, FT4, JS8 and WSPR start with the protocol's offset into the slot: send them on a slot
    boundary.
  - `repeat:N,GAP_S,SIGNAL`: a message (never an endless test signal) N times, 1–1000, with GAP_S
    seconds of silence after each; its width is the message's and its length N × (message + gap),
    so the gate's timeout and duty cycle cover the whole run (the packet error rate test's packets).
    N 0 repeats the message as a beacon until Stop: an endless signal like the carrier, so the
    transmission's length (the Transmit tab's Length, `--seconds` or by default the timeout on the
    command line) bounds it, rounded down to whole rounds so no message is cut. The gate checks
    that length against the timeout and the duty cycle before it starts, and logs what went out.
- **Flowgraphs** (desktop): a graph ending in Radio sink (Transmit signal, AM and FM modulators and
  the other blocks) is sent as the Transmit tab's `flow:FILE` signal, through the same gate, Enable,
  Send, timeout, Stop and log; run on a receiver it never transmits (docs/specs/flowgraph.md).
- **The Transmit tab** (desktop): Enable transmit (never saved), the mode, the HackRF or the demo
  radio (sends nowhere), frequency, rate, gain up to the gate's cap, amplifier where allowed, timeout,
  a signal picker, the gate's verdict live, Send on a click, the red ON AIR bar with Stop, the
  session's log and a dry run. The transmission runs on
  its own thread (`Engine::start_transmit`, `Sending::run`, `Engine::finish_transmit`), so the app
  and other radios go on. Assistants cannot send from it.

## Never (closed, whatever another tool does)
- **Jamming and flooding:** jammers of any kind; BLE advertisement spam, Wi-Fi beacon spam (fake SSIDs)
  and shop-alarm spam.
- **Rolling codes and keys:** KeeLoq, Security+ and car key-fob transmit, code brute force, replaying a
  captured rolling or counter code, and any cloning of someone else's remote.
- **Other people's devices and public infrastructure:** shopping-cart wheel locks, restaurant pagers,
  jukeboxes, public-lighting and siren control (LCR, BHT/Xylos), other people's Bluetooth devices, TPMS
  spoofing.
- **Safety, navigation and alert signals and networks:** ADS-B, VOR, AIS, 406 MHz EPIRB/PLB, EAS/SAME,
  GNSS and cellular signals over the air (generated IQ files for testing the receivers stay fine).

## What is built (JS8 and FT8/FT4 only)
- **Your own rig:** Hamlib rigctld (CAT sets the dial and data mode and keys PTT; RustSDR can start
  rigctld itself with the rig's model, serial port, speed, data and stop bits, handshake, and PTT on
  CAT, DTR or RTS), a PTT command of yours (`%1` becomes on/off), or VOX through a sound card (you
  set the dial and USB/DATA mode by hand). With CAT, split (Rig or Fake It, as in JS8Call) keeps the
  audio at 1500–2000 Hz and moves the transmit dial instead. Settings › Transmit holds your
  callsign, licence and audio offset; nothing is sent without a callsign.
- **PTT test:** a click keys the rig for one second without audio, after the same checks as a send.
- **Click to send:** a message goes out only when you click *Send*, in the next time slot. Enter in
  the Transmit box does not send. JS8 inbox replies are shown with Copy and a manual Send, never sent
  automatically.
- **Assistants only stage:** with *Allow assistants to transmit* on (off by default), the MCP
  `transmit` tool puts a message in the Transmit box after the band-plan check. Nothing goes out until
  you click Send.
- **Dial tick:** without CAT (VOX, a PTT command, or a started rigctld with the dummy rig) RustSDR
  cannot see the rig, so you tick "My rig's dial is on X" once per session (again when the dial
  changes). Send and the PTT test check it.
- **Band plan:** `config/transmit-bands.json`, built in only (a settings file cannot widen it): the
  IARU Region 1 amateur bands, plus four licence-free SRD segments. `sdr_core::tx::check` refuses the
  signal unless all of it (dial + audio offset ± its width) lies in a segment your licence allows.
- **PTT watchdog:** releases PTT 2 s after the audio should have ended (by rigctld, or by running
  the PTT command with off).
- **Own signal:** the JS8 decoder pauses while the rig is keyed and for 2 s after (Slow: 4 s).
- **Command line:** `rustsdr transmit` sends one message you typed through the same checks;
  `--dry-run` writes `transmit.wav` instead of keying anything.

## What is built (packet BBS gateway)
- **What it does:** packet radio callers connect over the air (AX.25, 1200 baud AFSK or 9600 baud
  G3RUH FSK on FM; modulo 8, or modulo 128 with XID when the operator allows it) to the
  operator's callsign-SSID and are bridged to a telnet BBS (OxideBBS or any other); other packet
  software can use RustSDR as a KISS TNC on 127.0.0.1:8001. Receive comes from an SDR receiver in
  NFM or the rig's sound card. The only transmitter is the operator's own rig (rigctld CAT + PTT, or
  VOX by sound card): no SDR transmits.
- **Digipeater and ID beacon (both off by default):** the digipeater repeats only frames whose next
  hop is the gateway's callsign-SSID (never its own frames); the beacon is a UI frame to `ID` with the
  callsign-SSID and a short text, at most once every 10 minutes whatever interval is set. Both go
  through the same queue, channel access, keyer, limits and log as the gateway's answers.
- **Armed only:** the gateway answers callers (and KISS frames, digipeats and beacons go out) only while *Radio BBS
  gateway: answer callers automatically* is ticked (Packet BBS tab or Settings › Transmit). It is
  never saved: off at every start. Unarmed, the station listens and sends nothing, not even a
  "busy" reply, digipeat or beacon. The command line needs `--arm`.
- **Same checks as JS8/FT8, stricter:** callsign and amateur licence; the whole 12.5 kHz FM channel
  inside an amateur band (10 m and up), or for 9600 baud the whole 25 kHz channel (2 m and up); the APRS channels 144.800 and 144.390 MHz are refused.
  KISS frames go out only with the operator's own callsign as sender.
- **Hard limits:** at most 10 s per keying; a duty-cycle cap (50 % of every 10 minutes by default);
  transmit locked out after 3 failed PTT/CAT operations in a row until the station is restarted.
- **Channel access:** never keys while another station is sending (data carrier detect), then
  p-persistence and slot time with the KISS defaults (TXDELAY 500 ms, p = 63, slot 100 ms).
- **Stop:** the red bar shown while armed has a Stop that releases PTT at once, ends every session
  and disarms. The PTT watchdog releases PTT 2 s after a burst should have ended.
- **Logged:** every transmission (UTC time, frequency, length, bytes, destination callsigns) is in
  the tab's log and printed on the console.
- **Dry run:** writes the outgoing audio to a WAV file instead of keying; every check still applies
  (`rustsdr packet-bbs --dry-run`, or the tab's *Dry run*).

## What the hardware can do (reference)
**Raspberry Pi — rpitx (F5OEO) / PiTX.** A GPIO pin (GPIO4 on rpitx, GPIO18 on PiTX) used as a
square-wave transmitter, ~5 kHz–1500 MHz, no extra hardware but **requires external filtering**.
Documented modes: carrier, chirp, spectrum paint (image on a waterfall), FM with RDS, SSB, SSTV
(Martin1), POCSAG, FreeDV, a Morse beacon, and IQ-file replay. The project calls itself educational
and "not tested for compliance with regulations." A GUI is just a terminal menu.

**HackRF One (TX-capable SDR already supported here for *receive*).** 1 MHz–6 GHz, half-duplex,
up to 20 MS/s. Transmit for learning is built: see *HackRF transmit for learning* above.

## References for transmitting

The open-source projects to learn from for the HackRF path above: what each transmits, what it needs and what the
law says. The list comes from the
"supported open-source projects and software" of an AD9361 transmit-capable board (openwifi, srsRAN, Open5G-PHY,
gps-sdr-sim; GNU Radio, SDR#, SDRangel, Matlab Simulink, Gqrx, STASAGEN, DragonOS, SigDigger). STASAGEN, described
only as "a signal generator framework for testing", could not be found. What these projects offer for *receive* is in
[docs/open-source-survey.md](docs/open-source-survey.md).

Everything here follows the gate above and its protected list. **Transmitting GNSS or cellular
signals over the air without authorisation is illegal in essentially every country**, and so is running a Wi-Fi or
cellular base station outside licence-exempt rules. A licence to experiment does not cover jamming or spoofing.

| Item | What it transmits | Hardware it needs | License | Legal note | Receive-only use? |
|---|---|---|---|---|---|
| **openwifi** | A full Wi-Fi AP or station (802.11a/g/n, 2.4 and 5 GHz) running as a normal Linux network interface. | Zynq + AD9361 boards (ZC706/ZedBoard + FMCOMMS, ADRV9361, ANTSDR/E310, Neptune SDR …). Not HackRF. | AGPL-3.0 | Wi-Fi bands are licence-exempt only for certified equipment within power, DFS (radar detection at 5 GHz) and spectrum-mask limits. An unfiltered or unconformant SDR transmitter is not certified. Its research features (CSMA off, custom timing, injection) can break those rules and disturb other users. Treat it as lab or shielded-box use. | Yes. Its monitor mode and CSI/IQ capture are receive-only, but they run on the board, not in RustSDR. |
| **srsRAN 4G / srsRAN Project → OCUDU** | LTE eNB and 5G NR gNB (base stations); the srsUE stack also transmits uplink. | USRP B2xx/X3xx/N3xx, bladeRF, LimeSDR, AD9361 boards. Usually a GPSDO for timing. Commercial UEs need a programmable SIM. | 4G AGPL-3.0. OCUDU BSD-3-Clause style. | **Illegal over the air on cellular bands without a spectrum licence or test permit.** Use RF cables with attenuators, a shielded box, or licensed test spectrum only. Interferes with public mobile networks and emergency calls. | Yes: cell search, MIB/SIB decoding and the measurement tools (covered by the cellular agent and `cellscan`). |
| **Open5G-PHY** (catkira/open5G_phy) | UE-side 5G NR lower PHY. The repo is mainly receive (SSB sync, PBCH); its transmit parts are partial. | Zynq + AD9361 FPGA. | AGPL-3.0 | As for cellular: no over-the-air transmit without authorisation. | Its receive chain is FPGA only and archived. Nothing to use. |
| **gps-sdr-sim** | Simulated GPS L1 C/A constellation as an IQ file, which a TX SDR (HackRF, bladeRF, Pluto, USRP) replays. | Any TX SDR. A TCXO or external clock is advised. | MIT | **GPS spoofing over the air is illegal and dangerous**: it can mislead aircraft, ships, telecom timing and every receiver nearby. The only acceptable setups are: (a) conducted into a single receiver through coax with heavy attenuation (and a DC block for active-antenna bias), or (b) inside an RF-shielded enclosure. Both still need local rules checked. Never radiate. | **Yes, the main use for RustSDR:** offline IQ files for testing the GNSS decoder (Part 1 note), with no RF at all. |
| **GNU Radio** | Anything a flow graph builds: modulators for most modes, gr-dtv DVB-T/T2/S2 and ATSC transmitters, gr-ieee802-11 TX, gr-lora_sdr TX, and more. | Any TX SDR (USRP, HackRF, bladeRF, Pluto, LimeSDR). | GPL-3.0 | Each mode falls under the licence rules of its band. Amateur modes need an amateur licence and the right band. Broadcast, cellular and GNSS modes are illegal over the air without authorisation. | Yes: the receive blocks are reference material (Part 1). |
| **SDRangel** | 23 TX channels: AM, NFM, WFM, SSB, ATV, DATV (DVB-S/S2), FreeDV, M17, digital voice (moddse), packet/APRS, AIS, PSK31, RTTY, radio paging, ChirpChat/LoRa, Meshtastic, Meshcore, 802.15.4, file and UDP sources. Also `cellulartx` plus the **Cellular feature: analogue cellular base stations** (NMT-450/900, AMPS, TACS) that phones register on. | HackRF, LimeSDR, PlutoSDR, bladeRF, USRP, AD9361 boards. | GPL-3.0 | Amateur modes (FreeDV, M17, PSK31, RTTY, packet, DATV, ATV) are legal only for licensed amateurs on their bands. **AIS, pager, Meshtastic outside SRD rules and the cellular base stations are illegal over the air without authorisation.** AIS TX can endanger ships. | Yes, its RX plugins (Part 1 note). The FreeDV, M17 and PSK31 modulators would be the natural references if TRANSMISSION.md's licensed-amateur path ever widens. |
| **Gqrx** | Nothing (receive only). | — | GPL-3.0 | — | Receive only. |
| **SDR#** | Nothing (receive only). | — | proprietary | — | Receive only. |
| **SigDigger** | Nothing (receive and analysis). | — | LGPL-3.0 | — | Receive only. |
| **DragonOS** | Bundles transmit tools: OpenBTS and YateBTS (GSM base stations), HackRF GPS sim, rpitx-type tools, GNU Radio and SDRangel TX. | Various. | Mixed | The GSM BTS and GPS sim tools are **illegal over the air without authorisation**. Same cable or shield rule as above. | Mostly receive tools (Part 1). |
| **Matlab Simulink** | Waveform generation for any standard (toolboxes), sent to radios through vendor support packages. | Pluto, USRP, AD9361 boards. | Proprietary | Same band rules as GNU Radio. | Interop through SigMF files only. |
| **STASAGEN** | Unknown; described as a "signal generator framework for testing". | — | unknown | Treat it like any signal generator: cable or shielded box only, unless operating under a licence on the band. | Unknown. |

- **Never:** transmitting cellular (srsRAN/OCUDU, OpenBTS/YateBTS, SDRangel Cellular) or GNSS
  (gps-sdr-sim) signals over the air. gps-sdr-sim is used only to write IQ *files* that test the GNSS receiver offline.
- **Modulator references for the amateur modes:** SDRangel's FreeDV, M17 and PSK31 modulators (GPL-3.0), under the
  gate above.
- **Not relevant:** openwifi is an FPGA access point, not something RustSDR would run.

## Transmit features in other tools (what to build, and what never)

What the receive tools studied for RustSDR can also send, sorted by whether RustSDR could ever offer it under the gate
above. Sources: URH (GPL-3.0: generator, simulator, fuzzer, send), the PortaPack Mayhem
firmware for the HackRF (GPL-3.0: 37 transmit apps), GNU Radio and SDRangel (table above), 433/868 MHz
home-automation gateway firmware (sending to sockets, switches and blinds), and a write-up on cloning counter-based
car-alarm remotes. inspectrum, SigDigger, the nRF24/BLE sniffer and the Bluetooth decoder libraries transmit nothing.

**To build, under the gate (conducted, licensed amateur bands, or licence-free SRD with your own equipment):**
- **Test signals:** a signal generator (carrier, tones, sweeps, noise) and URH-style frame generation (build a frame
  from a protocol model, then ASK/FSK/GFSK/PSK modulation with its parameters), into a dummy load or a cable first.
- **Amateur modes:** voice from the microphone or sound files (AM, NFM, WFM, SSB), a CW/Morse beacon, RTTY, SSTV,
  APRS/AFSK packet, ATV, spectrum painting (an image on the waterfall), POCSAG/FLEX on amateur paging networks; these
  modulators already exist in reverse as RustSDR's decoders.
- **Your own licensed radio system only:** MDC1200, two-tone paging, P25.
- **Your own 433/868 MHz devices, within SRD power and duty-cycle limits:** fixed-code commands to your own sockets,
  doorbells and switches (an OOK editor, a list of fixed-code encoders such as PT2262/EV1527/Intertechno, and playback
  of your own fixed-code captures, including Flipper .sub files); a new virtual remote paired to your own Somfy RTS
  blind, with its own address and counter (pairing a new remote, never copying an existing one); text chat between
  two of your own radios.
- **Your own 2.4 GHz devices:** an ANT+ sensor simulator to test your own watch or bike computer; a BLE beacon of your
  own; a laser-tag kit's nickname broadcast.
- **URH's simulator and fuzzer, against your own device only, in a cable or shielded box:** answer a device's frames
  by a state machine, or vary fields to test how it copes.

**Never (as in *Never* above):**
- **Jamming and flooding:** jammers and frequency-hopping jammers; BLE advertisement spam, Wi-Fi beacon spam (fake
  SSIDs) and shop-alarm spam.
- **Rolling codes and keys:** KeeLoq, Security+ and car key-fob transmit, OOK code brute force, replaying a captured
  rolling or counter code (including the counter-based car-alarm remotes), and any cloning of someone else's remote.
- **Other people's devices and public infrastructure:** shopping-cart wheel locks, restaurant coaster pagers,
  jukeboxes, public-lighting and siren control (LCR, BHT/Xylos), other people's Bluetooth toys, TPMS spoofing.
- **Safety, navigation and alert signals:** ADS-B, VOR, 406 MHz EPIRB/PLB, EAS/SAME weather alerts, GNSS simulation
  over the air (GNSS IQ files for testing the receiver offline stay fine).

## Legitimate alternatives that need no transmitter
- **Loopback/offline testing:** feed synthesised IQ into the receive path (the demo device and the
  file source already do this) to exercise decoders without any RF.
- **Standards study:** the `docs/specs/` write-ups describe how each mode is *built*, which is the
  learning goal, without putting a signal on the air.
