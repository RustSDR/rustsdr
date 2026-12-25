# RTTY (radioteletype)

RTTY is typed text sent as two alternating tones, used by radio amateurs and by weather services, and RustSDR turns it back into text.

## What it is

Radioteletype is one of the oldest digital modes. It started with mechanical teleprinters early in the 20th century. Each character is sent as a short pattern of two tones, called mark and space, using a 5-bit alphabet (ITA2, often called Baudot). There is no error correction, so a burst of noise gives a wrong letter. Radio amateurs still use RTTY a lot, above all in contests. The German weather service (DWD) sends weather reports for ships by RTTY around the clock.

## Where and when to hear it

Listen in USB. RustSDR finds the strongest RTTY signal within ±3 kHz of the frequency.

- **20 m, 14.080 MHz:** amateur RTTY in daytime. Very busy on contest weekends.
- **40 m, 7.040 MHz:** amateur RTTY in the evening across Europe.
- **80 m, 3.590 MHz:** evenings and nights.
- **DWD weather, 10.1007 MHz:** forecasts and ship reports from Pinneberg near Hamburg, 50 baud with 450 Hz shift, day and night. It is a good first test signal because it sends almost all the time.

Amateurs mostly use 45.45 baud and 170 Hz shift.

## What you need

- **Shortwave reception.** An RTL-SDR needs direct sampling (up to about 14 MHz) or an upconverter. A HackRF also covers shortwave.
- **An HF antenna.** A wire of 10–20 m outdoors. Indoors, noise from electronics often drowns the signal.
- No special sample rate is needed.

## What you will see in RustSDR

Text appears as it is received, letter by letter. RustSDR finds the speed (45 to 75 baud), the shift between the two tones and the polarity (which tone is mark) by itself, and shows what it found. While it searches, it says "Searching for a tone pair…".

## Scan

*🔍 Scan bands* on the card hops round the bands in its list, 30 s on each, until you stop it, and lists what was decoded on each band in the latest round; click one to start the decoder there. Only the dial changes: nothing is sent. The radio is busy meanwhile.

## Nothing decodes?

- Make sure you are within 3 kHz of the signal. Look for two parallel lines in the waterfall.
- If the text is all garbage, wait a few seconds: the decoder needs some characters to settle on speed and polarity.
- On an RTL-SDR, check that direct sampling or the converter setting is on.
- Lower the gain if strong stations show up all over the waterfall.
- Amateur RTTY comes and goes. For a test, try the DWD frequency, which sends almost all the time.
- If several signals are close together, tune nearer the one you want: the strongest one wins.

## Legal and privacy

Amateur RTTY and DWD weather broadcasts are meant for anyone to read. Other RTTY signals on shortwave (news agencies, military or diplomatic traffic) may not be meant for you; in Denmark and the rest of the EU you should not share or use such content. This is not legal advice.

## Links

- [ITU-T S.2](https://www.itu.int/rec/T-REC-S.2): the 5-bit telegraph alphabet RTTY uses.
- [DWD broadcasts for shipping](https://www.dwd.de/EN/specialusers/shipping/broadcast_en/_node.html): the German weather service's radio schedules.
- [Wikipedia: Radioteletype](https://en.wikipedia.org/wiki/Radioteletype)
- [Signal Identification Wiki: Radio Teletype (RTTY)](https://www.sigidwiki.com/wiki/Radio_Teletype_%28RTTY%29)
