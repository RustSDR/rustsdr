# Time signals (DCF77, MSF, TDF, WWVB, JJY)

Longwave stations send the official time once a minute for radio-controlled clocks, and RustSDR reads it to a date and time.

## What it is

A radio-controlled clock or watch sets itself from a longwave time station. The station keys its carrier once a second, and over one minute those seconds spell out the date and time of the next minute, with a few flags. RustSDR reads five stations:

- **DCF77** (Mainflingen, Germany, 77.5 kHz): the carrier drops to 15 % for 0.1 s (a 0) or 0.2 s (a 1) at the start of each second; second 59 has no drop, which marks the minute. Central European time (CET or CEST).
- **MSF** (Anthorn, UK, 60 kHz): the carrier switches off for 0.5 s at the minute and for 0.1–0.3 s at every other second, carrying two bits a second. UK time (GMT or BST).
- **TDF** (Allouis, France, 162 kHz): the same time code as DCF77, but sent as small phase swings of the carrier instead of drops, so the carrier sounds steady. Central European time.
- **WWVB** (Fort Collins, USA, 60 kHz): the carrier drops for 0.2 s (a 0), 0.5 s (a 1) or 0.8 s (a marker). UTC.
- **JJY** (Japan, 40 kHz and 60 kHz, same code on both): the reverse of WWVB. The carrier is at full power for 0.8 s (a 0), 0.5 s (a 1) or 0.2 s (a marker) at the start of each second, then drops. Japan Standard Time (JST, UTC+9).

All codes are checked: parity bits where the code has them, fixed bits and markers, and that the date exists and fits the weekday. Nothing is shown from a minute that fails a check.

## Where and when to hear it

- **DCF77, 77.5 kHz:** strong all over Denmark and central Europe, day and night.
- **TDF, 162 kHz:** heard across western Europe, best at night.
- **MSF, 60 kHz:** the UK and nearby; in Denmark mostly at night.
- **WWVB, 60 kHz:** North America; in Europe only rarely, at night, with a good antenna.
- **JJY, 40 and 60 kHz:** Japan and East Asia; elsewhere only at night with a good antenna. The 60 kHz carrier overlaps MSF and WWVB, so tell them apart by the decoded station line.

## What you need

- **Longwave reception.** An RTL-SDR needs direct sampling or an upconverter; a HackRF does not go this low without a converter.
- **An antenna for longwave:** a long wire outdoors or a loop. Keep it away from computers, LED lamps and chargers, which are loud at these frequencies.
- Tune exactly to the carrier. The decoder follows a carrier up to a few hundred hertz off.

## What you will see in RustSDR

One line per minute: the station, the weekday, date, time and time zone the station sends, for example `DCF77 Wed YYYY-MM-DD 14:05 CET`, and notes such as a coming change to summer time, a leap second, DUT1 (the difference to the Earth's rotation time) or, from TDF, a public holiday. The time is the minute that has just begun. The station is found from the signal by itself. The first time shows after one to two minutes.

The demo radio has a TDF signal on 162 kHz.

## Scan

There is no scan: the stations have fixed frequencies.

## Nothing decodes?

- Look for one steady line in the waterfall exactly on the centre. If it is off to one side, tune onto it.
- Wait two whole minutes: a minute counts only when it was heard from start to end.
- Move the antenna away from the computer and switched-mode power supplies.
- DCF77 is weak in daytime far from Germany, MSF and WWVB even more so; try at night.

## Legal and privacy

The time signals are public broadcasts for everyone. This is not legal advice.

## Links

- [Wikipedia: DCF77](https://en.wikipedia.org/wiki/DCF77)
- [Wikipedia: Time from NPL (MSF)](https://en.wikipedia.org/wiki/Time_from_NPL_(MSF))
- [Wikipedia: TDF time signal](https://en.wikipedia.org/wiki/TDF_time_signal)
- [Wikipedia: WWVB](https://en.wikipedia.org/wiki/WWVB)
- [Wikipedia: JJY](https://en.wikipedia.org/wiki/JJY)
- [PTB: DCF77](https://www.ptb.de/cms/en/ptb/fachabteilungen/abt4/fb-44/ag-442/dissemination-of-legal-time/dcf77.html)
