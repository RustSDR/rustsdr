# FM radio text (RDS)

Most FM radio stations send a little data alongside the sound, and RustSDR shows the station name and the text they send.

## What it is

The Radio Data System (RDS) was introduced in Europe in the 1980s. It hides a slow data signal (1187.5 bit/s) above the sound in an FM broadcast, on a 57 kHz subcarrier you cannot hear. Car radios use it to show the station name, to find the same station on another frequency while driving, and to switch to traffic announcements. RDS carries, among other things:

- **PS:** the station name, up to eight characters.
- **RT (radio text):** a longer line, often the song, show or news headline.
- **PTY:** the programme type, such as news, pop music or classical.
- **PI:** a code that identifies the station.
- **TP/TA:** whether the station carries traffic announcements, and whether one is on now.
- **CT:** the clock time.
- **AF (alternative frequencies):** other frequencies with the same programme, and regional variants.
- **PTYN:** the programme type in the station's own words, such as "Hits".
- **Long PS:** a longer station name, up to 32 characters.
- **ECC:** the country code, so RustSDR can name the country.
- **EON:** other stations of the same broadcaster, with their names and frequencies.
- **RadioText+:** marks which part of the radio text is the artist and which is the title.
- **Enhanced RadioText (eRT):** a longer text of up to 128 bytes in UTF-8, so any script fits.
- **PIN (programme item number):** the day of the month and time the programme on now started.
- **TMC (Traffic Message Channel):** traffic messages for car navigation, such as queues, accidents and roadworks, each at a numbered place on the road.

## Where and when to hear it

RDS is part of FM broadcast radio, **87.5–108 MHz**. In Denmark, as in the rest of Europe, almost all FM stations send RDS: national stations like DR's, and many local and commercial stations. It runs whenever the station is on the air, day and night.

## What you need

- **Any RTL-SDR or HackRF.** No special settings.
- **Any antenna.** FM stations are strong. The small dongle antenna works for local stations. An outdoor antenna brings in distant ones.

## What you will see in RustSDR

There is no separate decoder to start: RDS is decoded by the receiver in **WFM** mode. Tune to an FM station and the panel above the receiver controls shows the station name in large letters, a STEREO mark when the station sends stereo cleanly, the long name, the programme type (and its own words for it), the country, when the programme started, the radio text below, and the enhanced radio text when the station sends one. Below the text: "Now playing" with artist and title when the station tags them, the other frequencies of the programme, and the broadcaster's other stations. When a station sends other frequencies, *Follow when it fades* (off by default) moves to a stronger one after the station stays weak for 3 s, and comes back if it is not 6 dB better. Accented letters such as æ, ø and å come out right. On the command line and for AI assistants, the PI code, traffic flags, clock time and regional frequencies are available too.

Stations that send traffic messages (TMC) get a **Traffic messages (TMC)** list below: what is happening (with amounts such as the speed in a queue or the length of a delay, and advice such as "drive carefully"), the place, how far along the road it reaches and for how many kilometres, how long it should last and from when until when, a speed limit and a diversion when the message has them. A place is a number in the country's location table. The tables belong to the road authorities, so RustSDR does not ship them: download the table for your country from its road authority (a zip in the TMC exchange format) and pick it with **Open location table…** in the desktop app. It is kept in the settings folder, and places then show their road and name, with a button to see them on the map. Some services encrypt their places; those stay hidden.

In North America stations use RBDS, where the programme type numbers mean other things (Top 40, Classic Rock, …). RustSDR uses those names when the receiver's de-emphasis is set to 75 µs (Americas) or the station's country code is North American, and then also shows the station's call sign (such as KUFX), worked out from its PI code.

## Scan

**Available now:** in WFM, the receiver's panel has a *Station list*: *🔍 Scan FM band* sweeps 87.5–108 MHz and lists every station with its frequency, its RDS name, whether it is in stereo and its level. Click a station to listen there. The radio is busy for about half a minute.

## Nothing decodes?

- Make sure the receiver is in WFM mode, not NFM.
- Tune to the centre of the station. Being 50 kHz off can stop RDS while the sound is still fine.
- RDS needs a stronger signal than the sound. Distant stations may play without RDS.
- Wait a few seconds: the name builds up in parts, and radio text can take longer.
- On a weak station RustSDR shows less rather than show it wrong: a part received with bit errors is only used once it comes in the same way again, so the name, text and frequency list fill in more slowly. A version B group carries the PI again in its third block, so losing the first or second block keeps the station; a 15B group that loses its second block is read from its fourth, which repeats it.
- Lower the gain if many stations show up in the wrong places: the dongle is overloaded.
- Some small stations do not send RDS at all.

## Legal and privacy

FM radio and its RDS data are broadcast for the public. Listening is allowed. This is not legal advice.

## Links

- [RDS Forum](https://www.rds.org.uk/): the organisation behind the RDS standard (IEC 62106).
- [Wikipedia: Radio Data System](https://en.wikipedia.org/wiki/Radio_Data_System)
- [Signal Identification Wiki: Radio Data System (RDS)](https://www.sigidwiki.com/wiki/Radio_Data_System_%28RDS%29)
