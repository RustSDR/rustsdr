# NAVTEX (ship warnings)

NAVTEX is a text service that sends navigation and weather warnings to ships, and RustSDR prints the messages as they arrive.

## What it is

NAVTEX is part of the global maritime safety system (GMDSS). Coast stations broadcast warnings to ships near the coast: navigation hazards, gale warnings, weather forecasts, search and rescue information, ice reports and more. A small receiver on the ship prints them. The text is sent with SITOR-B, a slow (100 baud) two-tone mode that sends every character twice so that ships can read it through noise. Every station has a letter (A to Z), and every message has a type letter and a number. The international service started in the late 1980s.

## Where and when to hear it

- **518 kHz:** the international channel, in English.
- **490 kHz:** national services, often in the local language.
- **4209.5 kHz:** NAVTEX on shortwave, mainly for tropical areas.

Stations take turns: each one sends in its own 10-minute slot every 4 hours, so the channel is silent much of the time. In daytime, 518 kHz reaches a few hundred kilometres. At night it reaches much further. From Denmark you can expect to hear stations around the North Sea and the Baltic, and further away at night.

## What you need

- **Reception below 30 MHz.** An RTL-SDR needs direct sampling or an upconverter. A HackRF only reaches down to 1 MHz, so it needs a converter for 490 and 518 kHz.
- **A long-wire antenna.** At least 10–20 m of wire, outdoors. Longer is better at these low frequencies. A small loop antenna can reduce local noise.
- **Patience.** Wait for the next transmission slot.

## What you will see in RustSDR

Each message is shown with the station letter, message type and number, and its text. RustSDR names the type, for example navigational warning, meteorological warning, search and rescue, or weather forecast. Text appears as it is received and is marked complete when the end of the message arrives.

SITOR-B is also used to send a message to one ship (selective mode, SELFEC): the call names the ship's selective call number, and the message is sent with its two tones swapped so that only that ship's receiver prints it. RustSDR reads these too and lists them under **Selective calls**, each with the ship it is addressed to: the four or seven identification letters and the number they stand for (a 5-digit selective call number or a 9-digit MMSI, for example `ZFST (67890)`), and the text. Selective calls are sent on the HF ship-to-shore telex channels rather than on 518 kHz.

## Scan

The three frequencies are fixed. *🔍 Scan bands* on the card hops round the bands in its list, 60 s on each, until you stop it, and lists what was decoded on each band in the latest round; click one to start the decoder there. Only the dial changes: nothing is sent. The radio is busy meanwhile.

## Nothing decodes?

- Wait. A station only sends in its slot every 4 hours, so 20 minutes of silence is normal.
- On an RTL-SDR, turn on direct sampling (or set the converter offset).
- Use the buttons: they tune 1.7 kHz below the carrier in USB, as NAVTEX receivers do.
- Fight local noise. Chargers, LED lights and computers are very loud at 518 kHz. Move the antenna away from the house.
- Try at night, when signals travel much further.
- Lower the gain if strong medium-wave broadcast stations overload the dongle.

## Legal and privacy

NAVTEX is a safety broadcast meant for every ship, so anyone may read it. This is not legal advice.

## Links

- [ITU-R M.540](https://www.itu.int/rec/R-REC-M.540): the NAVTEX message format.
- [ITU-R M.476](https://www.itu.int/rec/R-REC-M.476): the SITOR radio-teleprinter system NAVTEX uses.
- [ITU-R M.625](https://www.itu.int/rec/R-REC-M.625) and [M.491](https://www.itu.int/rec/R-REC-M.491): selective B-mode and how a selective call number becomes identification letters.
- [Wikipedia: NAVTEX](https://en.wikipedia.org/wiki/NAVTEX)
- [Signal Identification Wiki: SITOR-B](https://www.sigidwiki.com/wiki/SITOR-B)
