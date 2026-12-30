# Falcon 9 telemetry

A Falcon 9 rocket's second stage sends telemetry and onboard video on 2232.5 MHz, and RustSDR shows the GPS lines and saves the video.

## What it is

During a launch and for a while afterwards, the second stage of a SpaceX Falcon 9 sends its data to the ground on S-band. The signal is FSK at 3.57 Mbit/s, about 6 MHz wide, in CCSDS frames protected by Reed-Solomon codes. Inside are packets: some carry a line of GPS data as text, others the stage's onboard camera as an MPEG transport stream.

## Where and when to hear it

- **2232.5 MHz**, only around a launch, while the stage is above your horizon. Launch times are published in advance; the stage is often heard from far away during the coast phase.

## What you need

- **A HackRF** (or another radio) at 8 MS/s. An RTL-SDR is too narrow.
- **An S-band antenna**: a dish or a helix aimed at the stage, with a low-noise amplifier. The signal is weak.

## What you will see in RustSDR

Each GPS packet appears as a line of text. Video packets are written to a `.ts` file in the recordings folder (`Falcon 9`), one file per run; the card shows its name when it starts. Play it in VLC. RustSDR does not show the video itself.

## Nothing decodes?

- The stage sends only around a launch; check that it is above your horizon.
- Aim the antenna better and add a low-noise amplifier: a whip is not enough.
- Run the radio at 8 MS/s or more.

## Legal and privacy

Receiving this downlink is generally allowed where receiving is. This is not legal advice.

## Links

- [SDR++ (its Falcon 9 decoder)](https://github.com/AlexandreRouma/SDRPlusPlus)
