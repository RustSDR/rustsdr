# Purpose

RustSDR exists to **learn about radio**: how signals are modulated, how receivers
work, and how the many protocols that fill the spectrum are built. It is a study tool
and a bench instrument for software-defined radio — nothing more.

## What it is for

- Understanding RF theory by watching it happen: spectrum, waterfall, modulation,
  filtering, demodulation, synchronisation, framing.
- Exploring how open radio standards (ADS-B, AIS, POCSAG, DMR, P25, DAB, …) are
  structured, using signals you are allowed to receive.
- Receiving and decoding transmissions on your own equipment, or public broadcasts
  that anyone may listen to where you live.
- Teaching, experimenting, and building intuition for digital signal processing.
- Learning how transmitters work by sending with a HackRF: test signals and the modes RustSDR
  decodes, into a dummy load or a cable, or over the air only where you may send (licence-free
  short-range bands within their limits, or the amateur bands under your own licence).

**Receive first; transmit to learn.** RustSDR is built to listen and to measure, and it transmits
only to learn: it never jams, spoofs, injects, or impersonates transmitters. Three paths send:

- **the HackRF, for learning:** test signals and the modes RustSDR decodes, in a cable or dummy
  load, in the licence-free short-range segments within their power and duty-cycle limits, or on the
  amateur bands with the user's licence and callsign. Aviation, marine, distress, GNSS and mobile
  bands are refused in every mode. Transmit is enabled per session, never saved, and every
  transmission needs a click and shows ON AIR with a Stop; the command line (`rustsdr transmit-sdr`)
  needs `--i-understand-this-transmits` except for a dry run, and assistants cannot send;

The other two go through a licensed operator's own transceiver:

- JS8 and FT8/FT4 only when the user clicks Send (Enter does not send; an assistant can only
  stage the message, and only if the user allowed it);
- the packet BBS gateway answers callers, and digipeats and sends its ID beacon if the user
  turned those on, only while the user has armed it (off at every start), never on the APRS channel, at most 10 s per keying and within a duty-cycle cap,
  under the operator's own callsign;
- only inside the built-in band plan for the user's licence, with the whole signal checked;
- without CAT (VOX or a PTT command), only after the user ticks, once per session, that the rig's
  dial is on the frequency shown;
- the PTT test keys for at most one second, on a click, after the same checks.

See [TRANSMISSION.md](TRANSMISSION.md).

## What it is NOT for

Using this project to attack, intrude on, or interfere with systems you do not own or
have permission to test is **illegal** in nearly every country, and it is not what this
project is for. Do not use RustSDR to:

- intercept, decrypt, or act on communications you are not authorised to receive;
- break into radios, networks, devices, or vehicles;
- track, locate, or surveil people;
- disrupt, jam, or spoof any service.

Encrypted traffic stays encrypted. RustSDR decrypts only with a key the user enters for
their own devices (wM-Bus and Z-Wave per device, Meshtastic/MeshCore channel keys); it
never guesses, derives or bundles a key. Everything else (TETRA TEA, encrypted digital
voice, GSM) is flagged, stays silent and is never decoded.

Three things are never built, whatever another open-source decoder does:

- **No decryption with a publicly known or maker-wide key.** Examples are Zigbee's default
  trust-centre link key and a meter maker's fixed descrambling key (Diehl IZAR). These would
  open every network or meter in range, not only your own.
  A channel that a network itself publishes as public, such as Meshtastic's default LongFast
  channel, is not covered: anyone in that network is meant to read it.
- **No rolling codes.** Codes from car keys, garage doors and remotes are never stored, replayed,
  predicted or recovered. A remote's fixed ID and which button was pressed may be shown.
- **No transmitting outside [TRANSMISSION.md](TRANSMISSION.md)'s paths and gate,** and never its
  *Never* list: jamming, replaying or cloning other people's remotes and rolling codes, other people's
  devices, and safety, navigation, GNSS or mobile-network signals over the air.

Identities and positions are hidden or coarsened on purpose: people, radios and nodes show
as per-session labels (*SSI #N*, *Node #N*, *BT #N*) or salted hashes, and positions
are rounded to about 1 km.

Third-party data (Signal ID, RadioID, licence registers, orbits, speech models) is never
bundled and is downloaded only when the user asks for it.

On the first start the app asks the user to accept that receiving some signals may be
forbidden or need a licence where they are; it asks until they accept or quit.

## Your responsibility

Radio law differs by country and by band. **What you are allowed to receive, record,
decode, transmit, and act on is up to you to know and obey.** RustSDR's band plan follows the
European defaults; your national rules and your licence decide. Receiving a signal is not the same
as being permitted to use its contents. When in doubt, don't — ask your national
regulator or a licensed operator first.

Learn the spectrum. Respect it. Stay legal.
