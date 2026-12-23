# Transmission — two small paths built, the rest ideas only

**RustSDR is receive-first.** Two transmit paths exist, both through a licensed operator's own
transceiver: JS8 and FT8/FT4 text, and the armed packet BBS gateway. Everything else in this file
stays research only (RPiTX, HackRF transmit and the rest), and none of it will be built without an
explicit, separate decision to change that stance. See [PURPOSE.md](PURPOSE.md): the project exists to learn about radio by
*listening*. Transmitting is legally restricted almost everywhere, needs a licence for most bands,
and can interfere with safety services.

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

## Why it is off by default
- **Legal:** transmitting without a licence on most frequencies is illegal; even licensed operators
  are bound to specific bands, power limits and modes.
- **Safety:** unfiltered transmitters (e.g. a Raspberry Pi GPIO pin) emit strong harmonics across the
  spectrum and can jam aviation, emergency and other services.
- **Project stance:** receive-only keeps RustSDR squarely a learning and monitoring tool and avoids
  jamming, spoofing and impersonation entirely.

## If any other transmit were ever added, it would require (all of these, not some)
- A hard **band/licence gate**: the user states their licence class and region; TX is refused outside
  the bands that licence permits, and never on aviation/marine/emergency/GNSS or other protected bands.
- A visible, armed **interlock** (a deliberate "I am licensed and legally permitted" confirmation per
  session), a power ceiling, and a mandatory **low-pass/band-pass filter reminder**.
- A dry-run/attenuated mode and a clear on-air indicator.
- No replay/jamming/spoofing/impersonation features — the receive-only prohibitions stay.

## What the hardware can do (reference)
**Raspberry Pi — rpitx (F5OEO) / PiTX.** A GPIO pin (GPIO4 on rpitx, GPIO18 on PiTX) used as a
square-wave transmitter, ~5 kHz–1500 MHz, no extra hardware but **requires external filtering**.
Documented modes: carrier, chirp, spectrum paint (image on a waterfall), FM with RDS, SSB, SSTV
(Martin1), POCSAG, FreeDV, a Morse beacon, and IQ-file replay. The project calls itself educational
and "not tested for compliance with regulations." A GUI is just a terminal menu.

**HackRF One (TX-capable SDR already supported here for *receive*).** 1 MHz–6 GHz, half-duplex,
up to 20 MS/s. Earlier RustSDR notes raised these TX ideas (all would need the gate above): an M17 or
FreeDV voice beacon, JS8/FT8 HF transmit (through an upconverter/amp), ATV (analog TV) transmit, and
SSTV. None are built: RustSDR uses the HackRF for receive only.

## References for transmitting later

Transmitting may be added to RustSDR later. Until it is decided, nothing here is built; this lists the open-source
projects to start from, what each transmits, what it needs and what the law says. The list comes from the
"supported open-source projects and software" of an AD9361 transmit-capable board (openwifi, srsRAN, Open5G-PHY,
gps-sdr-sim; GNU Radio, SDR#, SDRangel, Matlab Simulink, Gqrx, STASAGEN, DragonOS, SigDigger). STASAGEN, described
only as "a signal generator framework for testing", could not be found. What these projects offer for *receive* is in
[docs/open-source-survey.md](docs/open-source-survey.md).

Everything here stays research only, under the TRANSMISSION.md stance and its gate. **Transmitting GNSS or cellular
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

- **Never, even later:** transmitting cellular (srsRAN/OCUDU, OpenBTS/YateBTS, SDRangel Cellular) or GNSS
  (gps-sdr-sim) signals over the air. gps-sdr-sim is used only to write IQ *files* that test the GNSS receiver offline.
- **Likely first, if amateur transmit is widened:** SDRangel's FreeDV, M17 and PSK31 modulators (GPL-3.0), under the
  gate above.
- **Not relevant:** openwifi is an FPGA access point, not something RustSDR would run.

## Transmit features in other tools (research list for later)

What the receive tools studied for RustSDR can also send, sorted by whether RustSDR could ever offer it under the gate
above. Nothing here is built. Sources: URH (GPL-3.0: generator, simulator, fuzzer, send), the PortaPack Mayhem
firmware for the HackRF (GPL-3.0: 37 transmit apps), GNU Radio and SDRangel (table above), 433/868 MHz
home-automation gateway firmware (sending to sockets, switches and blinds), and a write-up on cloning counter-based
car-alarm remotes. inspectrum, SigDigger, the nRF24/BLE sniffer and the Bluetooth decoder libraries transmit nothing.

**Could be built later, under the gate (licensed amateur bands, or licence-free SRD with your own equipment):**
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

**Never, even later (the receive-only prohibitions stay):**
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

_If you want transmit for a specific, lawful purpose (e.g. licensed amateur experiments on your own
band), that is a separate conversation and a separate, explicitly-approved change — not something this
project turns on by default._
