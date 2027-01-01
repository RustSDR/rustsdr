# Inmarsat STD-C EGC (maritime safety)

Inmarsat-C satellites broadcast safety warnings and group messages to ships at sea, and RustSDR lists the broadcasts it receives.

## What it is

Inmarsat-C is a slow satellite data service for ships and part of the global maritime safety system (GMDSS). In each ocean region, a coordination station sends one continuous signal, the common channel, through a satellite above the equator. Every ship terminal in the region listens to it all the time. The signal is BPSK at 1200 symbols per second, sent in frames of 8.64 seconds with strong error correction.

Enhanced Group Call (EGC) messages travel on this channel. They are addressed to an area or a group, never to one ship:

- **SafetyNET:** maritime safety information. Navigational warnings, weather warnings and forecasts for each NAVAREA and METAREA, and search-and-rescue and distress relays.
- **FleetNET:** commercial messages to a group of ships, for example one company's fleet, and chart correction services.

The same channel also carries messages for single ships. RustSDR skips those and never decodes their content.

## Where and when to hear it

The signal is in L-band, between about **1537 and 1545 MHz**. The buttons tune to the common channel of each ocean region: AOR-W 1537.70 MHz, IOR 1537.10 MHz, and AOR-E and POR 1541.45 MHz. The channel is on day and night.

The satellites sit above the equator, so from Denmark they are low in the southern sky. The further north you are, the lower they sit. Denmark lies in NAVAREA I, so its warnings carry that area number. Inmarsat has moved services between satellites over the years, so a listed channel may be silent where you are. Look in the waterfall for a steady, narrow signal about 2.5 kHz wide.

## What you need

- **An RTL-SDR or a HackRF.** Both reach 1.5 GHz.
- **An L-band antenna.** A patch or helical antenna made for about 1.5 GHz, pointed at the satellite. A plain whip is not enough.
- **An LNA (low-noise amplifier)** close to the antenna, powered through the bias tee. Turn the bias tee on in the device settings. The signal is weak.
- **A clear view south**, with no buildings or trees in the way.
- **To aim it,** *🎯 Pointing aid* on the status line opens the Level meter: the level with the highest held, a tone whose pitch follows it (off until you tick it), the ±25 kHz around the carrier, and each Inmarsat-C satellite's azimuth and elevation from your location (IOR/Alphasat 25° E on 1537.100 MHz, AOR-E 54° W and POR 143.5° E on 1541.450 MHz, AOR-W 98° W on 1537.700 MHz), with a button that tunes each. About 8 dB above the noise decodes well.
- The buttons set USB with a 5 kHz filter.

## What you will see in RustSDR

A status line shows how far the receiver has got: **Searching**, **Carrier lock** or **Frame sync**. Next to it are the signal-to-noise (C/N0 in dBHz), an error rate estimate, how well the frame marker matched (UW, out of 128) and frames per minute. These numbers are rough guides, not exact measurements.

Each broadcast is a row with the time, the type and priority, the area, the ocean region and the first line of text. Distress and urgency messages are coloured and kept at the top. Click a row to see the service name, priority, message id, address and the full text. Binary messages are shown as hex.

Every packet's check value is tested, and a packet that fails is dropped. A long broadcast split over two or more frames is joined back into one message. If a part is missed (for example a frame lost to noise), the row shows what arrived and is marked **(incomplete)**.

Areas are listed by NAVAREA number. A warning or rescue message sent to a circle or a rectangle shows its centre or south-west corner in whole degrees, with the circle's radius in nautical miles, and appears on the Map at that point. The rectangle's size is shown as two bare numbers (north and east), because whether they are degrees or nautical miles has not yet been checked against a real broadcast.

The frame marker, error-correction code and descrambler now follow the published details, but the decoder has only been tested on synthetic signals and the demo radio (1537.70 MHz). It has not yet decoded a real satellite capture from start to end.

## Scan

There is no scan for STD-C. Pick the ocean region from the list, or find the signal in the waterfall.

## Nothing decodes?

- Check that the bias tee is on and the LNA gets power.
- Point the antenna better. Patch antennas are directional; small changes matter.
- Check the view south. Walls, windows with metal coating and trees block L-band.
- Correct the clock error first (the Calibrate decoder). At 1.5 GHz, 1 ppm is 1.5 kHz, which can put the signal outside the filter.
- Wait. One frame takes 8.64 seconds, and the first message can take a few frames.
- If the status stays at Carrier lock, the signal is too weak or too noisy for frame sync. Improve the antenna or the LNA.

## Legal and privacy

SafetyNET is a safety broadcast meant for every ship, so anyone may read it. FleetNET messages are commercial messages for a group of ships; RustSDR shows them because they are broadcast, but they are not meant for you. Messages to single ships are never decoded. In Denmark and the rest of the EU, listening to radio not meant for you, and passing on what you heard, can be unlawful. This is not legal advice.

## Links

- [Wikipedia: Inmarsat-C](https://en.wikipedia.org/wiki/Inmarsat-C)
- [Wikipedia: GMDSS](https://en.wikipedia.org/wiki/Global_Maritime_Distress_and_Safety_System)
- [Wikipedia: NAVAREA](https://en.wikipedia.org/wiki/NAVAREA)
- [Signal Identification Wiki: Inmarsat-C TDM](https://www.sigidwiki.com/wiki/Inmarsat-C_TDM)
