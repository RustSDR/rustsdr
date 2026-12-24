# HFDL (aircraft messages on shortwave)

HFDL (HF Data Link) carries ACARS messages and position reports between airliners and a handful of ground stations on shortwave. RustSDR decodes one HFDL frequency, or every HFDL frequency of a band at once.

## What it is

Over the oceans and the poles there is no VHF coverage, so aircraft send their ACARS messages on shortwave instead. HFDL (ARINC 635) is a burst modem at 1800 symbols per second in an ordinary 3 kHz USB channel, at 300, 600, 1200 or 1800 bit/s depending on conditions. About 16 ground stations around the world share the work. Each one sends a *squitter* every 32 seconds on its frequencies in use: its ID, the time slots, and which frequencies it and its neighbours have open. Aircraft log on to a station, then send ACARS messages and regular performance reports with their position.

## Where and when to hear it

HFDL lives between 2.9 and 22 MHz. From Denmark, Shannon (Ireland) and Reykjavik (Iceland) are heard best, and at night stations across the Atlantic too. Good frequencies to try (USB dial):

- **8977 kHz** and **11184 kHz:** Reykjavik.
- **10081 kHz** and **11384 kHz:** Shannon.
- **13276 kHz** and **17919 kHz:** stations in North America and the Pacific, in daytime.

Lower frequencies work at night, higher ones in daytime, like the shortwave broadcast bands. Squitters come every 32 seconds, so a minute on a frequency tells you whether it is open.

## What you need

- **Shortwave reception:** an RTL-SDR in direct-sampling mode, an upconverter, or a radio that covers HF (HackRF from 1 MHz).
- **A long wire or other HF antenna,** outdoors if you can. Indoors, electrical noise often hides the signal.

## What you will see in RustSDR

Each line is either an ACARS message (marked HFDL, with registration, flight, label and text, and the aircraft's ICAO address once it has logged on) or what the link itself did: a ground station's squitter with its frequencies in use, an aircraft logging on or off, or its performance or frequency report with flight and position. Aircraft that report a position and ground stations appear on the map. Ground stations are shown by their ID number; their positions and frequencies in kHz appear once the station has sent its system table on this frequency (until then frequencies are shown as their number in the station's list, like *#2*). The filter box shows only messages for one registration, flight or address. If ADS-B runs in another tab, the aircraft list on the map shows the latest messages for each plane.

## Several frequencies at once

The band *HFDL · 8 MHz band, all at once* listens to all fourteen HFDL frequencies from 8825 to 8977 kHz together, as dumphfdl does: the radio takes in 192 kHz around 8901 kHz and each frequency gets its own decoder. Every line then starts with the frequency it came from. Your own file of decoder bands can add other sets: a band's `channels_hz` lists the dial frequencies as offsets in Hz from the band's frequency. The radio must run at a sample rate wide enough to hold them all.

## Nothing decodes?

- Tune the dial frequency in USB, exactly: the signal sits about 1.4 kHz above it. A few hundred Hz off and nothing decodes.
- Try another frequency or time of day: most frequencies are only open part of the day.
- Watch the waterfall: squitters show as a 2 kHz wide burst every 32 seconds. If you see them but nothing decodes, the signal is too weak or fading too fast.
- Weak aircraft bursts, a few dB above the noise, still decode: on a public test recording RustSDR reads as many messages as dumphfdl, and some it misses.

## Legal and privacy

HFDL messages are sent unencrypted, but they are company communications, not broadcasts for the public. In Denmark and the rest of the EU, you may generally receive them, but you should not publish or use their content. RustSDR only listens. This is not legal advice.

## Links

- [Wikipedia: High Frequency Data Link](https://en.wikipedia.org/wiki/High_Frequency_Data_Link)
- [Signal Identification Wiki: HFDL](https://www.sigidwiki.com/wiki/High_Frequency_Data_Link_(HFDL))
