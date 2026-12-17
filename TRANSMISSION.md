# Transmission — one small path built, the rest ideas only

**RustSDR is receive-first.** One transmit path exists: JS8 and FT8/FT4 text through a licensed
operator's own transceiver. Everything else in this file stays research only (RPiTX, HackRF transmit
and the rest), and none of it will be built without an explicit, separate decision
to change that stance. See [PURPOSE.md](PURPOSE.md): the project exists to learn about radio by
*listening*. Transmitting is legally restricted almost everywhere, needs a licence for most bands,
and can interfere with safety services.

## What is built (JS8 and FT8/FT4 only)
- **Your own rig:** Hamlib rigctld (CAT sets the dial and data mode and keys PTT), or VOX through a
  sound card (you set the dial and USB/DATA mode by hand). Settings › Transmit holds your callsign,
  licence and audio offset; nothing is sent without a callsign.
- **Click to send:** a message goes out only when you click *Send*, in the next time slot. Enter in
  the Transmit box does not send. JS8 inbox replies are shown with Copy and a manual Send, never sent
  automatically.
- **Assistants only stage:** with *Allow assistants to transmit* on (off by default), the MCP
  `transmit` tool puts a message in the Transmit box after the band-plan check. Nothing goes out until
  you click Send.
- **VOX tick:** without CAT RustSDR cannot see the rig, so with VOX you tick "My rig's dial is on X"
  once per session (again when the dial changes). Send checks it.
- **Band plan:** `config/transmit-bands.json`, built in only (a settings file cannot widen it): the
  IARU Region 1 amateur bands, plus four licence-free SRD segments. `sdr_core::tx::check` refuses the
  signal unless all of it (dial + audio offset ± its width) lies in a segment your licence allows.
- **PTT watchdog:** releases PTT 2 s after the audio should have ended.
- **Command line:** `rustsdr transmit` sends one message you typed through the same checks;
  `--dry-run` writes `transmit.wav` instead of keying anything.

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

## Legitimate alternatives that need no transmitter
- **Loopback/offline testing:** feed synthesised IQ into the receive path (the demo device and the
  file source already do this) to exercise decoders without any RF.
- **Standards study:** the `docs/specs/` write-ups describe how each mode is *built*, which is the
  learning goal, without putting a signal on the air.

_If you want transmit for a specific, lawful purpose (e.g. licensed amateur experiments on your own
band), that is a separate conversation and a separate, explicitly-approved change — not something this
project turns on by default._
