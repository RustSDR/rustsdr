# TETRA (professional radio)

TETRA is the digital radio system used by many emergency, transport and utility services, and RustSDR shows a cell's network information and the unencrypted calls and messages on it.

## What it is

TETRA (Terrestrial Trunked Radio) is an ETSI standard from the 1990s. A network has base stations, and each one sends a continuous downlink carrier 25 kHz wide. The carrier is split into four time slots, so up to four calls or data streams share it. The modulation is π/4-DQPSK at 18,000 symbols per second.

The base station tells every radio which network and cell it is, which channel to use for a call, and who is calling whom. Radios are numbered with a short subscriber identity (SSI); a group of radios has a group number. Besides speech, TETRA carries short data messages (SDS): text, pre-set status codes and position reports (LIP).

TETRA can encrypt the air interface (the TEA1 to TEA4 algorithms) and can also encrypt end to end. Many networks, especially for emergency services, use encryption.

## Where and when to hear it

- **380–400 MHz:** emergency services in most of Europe. The base stations send between about 390 and 395 MHz.
- **410–430 MHz:** commercial and transport networks, such as public transport, airports, ports and utilities.

In Denmark, the emergency services use SINE, a national TETRA network. Expect its calls to be marked encrypted. Base stations send day and night, so a cell is always there to find. In the waterfall, a TETRA carrier is a steady block about 25 kHz wide that never switches off.

## What you need

- **An RTL-SDR or a HackRF.** Any normal sample rate works.
- **An antenna for 380–430 MHz.** A 70 cm amateur antenna or a quarter-wave whip of about 18 cm works. Base stations are strong, so the small dongle antenna is often enough nearby.
- **The exact carrier frequency.** Tune to the centre of the 25 kHz block.

## What you will see in RustSDR

The **Cell / network** panel shows the country and network code (MCC / MNC), colour code, location area, main carrier number and whether air-interface encryption is on.

**Calls & messages** lists each event: call setup, transmit granted, call released, encrypted call, SDS text or status, and position reports. Each row gives the sending and receiving radio or group, and the content: message text, status value or position. Radio and group numbers (SSIs) are never shown: each becomes a label such as *SSI #3*, numbered in the order heard, so you can follow who talks to whom in one session but not recognise a radio in the next. Encrypted traffic is marked **encrypted (silent)** and its content is not read.

Speech is not decoded yet on a real network: calls show in the list, but their audio stays silent. The demo cell's call does play. Encrypted speech is never decrypted; RustSDR keeps it silent. There is no cipher and no key anywhere in RustSDR.

Position reports have a map button, and *Show on the map* opens the map with every TETRA position heard. Positions are rounded to about 1 km.

The decoder has been tested on three real recordings of two networks, and on the demo radio's cell (390.0 MHz). Messages split over several slots (long texts, some call setups) are not put back together yet, so some are missed.

## Scan

There is no frequency scan in the decoder: tune to a carrier you see in the waterfall. The *Watch the TETRA uplink…* button opens the 📶 Band monitor (🛡 Survey tab) on the uplink band, where handsets and vehicle radios send (380–385 MHz in Europe, or 410–430 or 450–470 MHz), counting only TETRA-shaped signals. It shows each channel's strength as a bar and alerts when one gets 10 dB stronger within a minute. The Monitor also watches other bands (PMR446, marine VHF, airband, 2 m, 70 cm, 433 and 868 MHz, or your own range and channel width) and every amateur band from 630 m to 23 cm (IARU Region 1), counting any signal or one kind by its width: DMR, P25 Phase 1 or 2, NXDN48/96, dPMR, D-STAR, System Fusion, M17, TETRAPOL, pagers, analog FM, AM, SSB or LoRa. Modes of the same width (DMR, P25 Phase 1, NXDN96, M17 and analog narrow FM) look alike on the spectrum; start the matching decoder on a channel to be sure. It shows signal strength only: no content and no identities. It raises the sample rate to cover the band and puts it back when you stop; a band wider than the radio sees at once is swept instead: the spectrum and waterfall then show the band one sweep at a time, and receivers pause until you stop. For the 5 MHz European uplink that means a sweep on an RTL-SDR (3.2 MS/s at most) and a live watch on a Mini SDR (8 MS/s).

## Nothing decodes?

- Tune to the centre of a steady 25 kHz carrier. DMR and other narrow signals (12.5 kHz) are not TETRA.
- Correct the clock error first (the Calibrate decoder). A few kHz off is enough to lose the carrier.
- Lower the gain if strong nearby signals overload the dongle.
- The cell panel appears but calls stay silent: speech is not decoded yet, and on an encrypted network it never will be. That is expected.
- Only the base station downlink of a trunked network is decoded. Direct mode (radio to radio) and the uplink are not.

## Legal and privacy

TETRA networks carry private and often sensitive communications. In Denmark and the rest of the EU, listening to radio not meant for you, and passing on what you heard, can be unlawful. This applies especially to emergency services. RustSDR never decrypts anything. It shows radios only as per-session labels and positions only to about 1 km; still, do not record, publish or share what you hear. This is not legal advice.

## Links

- [ETSI: TETRA](https://www.etsi.org/technologies/tetra): the standards body behind TETRA.
- [Wikipedia: Terrestrial Trunked Radio](https://en.wikipedia.org/wiki/Terrestrial_Trunked_Radio)
- [Signal Identification Wiki: TETRA](https://www.sigidwiki.com/wiki/TETRA)
