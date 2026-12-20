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

## Where and when to hear it

RDS is part of FM broadcast radio, **87.5–108 MHz**. In Denmark, as in the rest of Europe, almost all FM stations send RDS: national stations like DR's, and many local and commercial stations. It runs whenever the station is on the air, day and night.

## What you need

- **Any RTL-SDR or HackRF.** No special settings.
- **Any antenna.** FM stations are strong. The small dongle antenna works for local stations. An outdoor antenna brings in distant ones.

## What you will see in RustSDR

There is no separate decoder to start: RDS is decoded by the receiver in **WFM** mode. Tune to an FM station and the panel above the receiver controls shows the station name in large letters, a STEREO mark when the station sends stereo cleanly, the programme type, and the radio text below. On the command line and for AI assistants, the PI code, traffic flags and clock time are available too.

## Scan

There is no FM station scan yet. Listing every FM station with its RDS name is planned. For now, click on peaks in the spectrum between 87.5 and 108 MHz, or use the 📶 Band monitor.

## Nothing decodes?

- Make sure the receiver is in WFM mode, not NFM.
- Tune to the centre of the station. Being 50 kHz off can stop RDS while the sound is still fine.
- RDS needs a stronger signal than the sound. Distant stations may play without RDS.
- Wait a few seconds: the name builds up in parts, and radio text can take longer.
- Lower the gain if many stations show up in the wrong places: the dongle is overloaded.
- Some small stations do not send RDS at all.

## Legal and privacy

FM radio and its RDS data are broadcast for the public. Listening is allowed. This is not legal advice.

## Links

- [RDS Forum](https://www.rds.org.uk/): the organisation behind the RDS standard (IEC 62106).
- [Wikipedia: Radio Data System](https://en.wikipedia.org/wiki/Radio_Data_System)
- [Signal Identification Wiki: Radio Data System (RDS)](https://www.sigidwiki.com/wiki/Radio_Data_System_%28RDS%29)
