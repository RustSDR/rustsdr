# Ships (AIS)

AIS is the radio system ships use to tell each other who and where they are, and RustSDR shows those ships on a map.

## What it is

The Automatic Identification System lets ships see each other beyond radar and in bad weather. Each ship's AIS transponder sends its identity (MMSI number, name, call sign), position, speed, course and, now and then, its destination and size. Large ships must carry AIS; many leisure boats carry a simpler class B unit. Coast stations, lighthouses and buoys can send AIS too. It became mandatory for large ships in the early 2000s.

## Where and when to hear it

AIS uses two channels at the top of the marine VHF band: **161.975 MHz** and **162.025 MHz**. RustSDR listens to both at once by tuning between them, at 162.000 MHz.

Denmark is a very good place for AIS. Busy shipping lanes pass through the Øresund, the Great Belt (Storebælt) and the Kattegat, and around Skagen. Ferries cross many Danish waters many times a day. AIS runs day and night. Moving ships send their position every few seconds; ships at anchor every few minutes; names about every six minutes.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An antenna for about 162 MHz.** A marine VHF antenna is ideal. A 2 m amateur antenna also works. A quarter-wave whip for 162 MHz is about 46 cm.
- **Height and a view of the water.** AIS is line of sight. From the coast you will typically see ships 20–40 km away; a high antenna sees much further. Inland, you may hear only a few.

## What you will see in RustSDR

Each ship is listed by name and MMSI, with its speed, course, navigation status, ship type and destination as they arrive. Ships that have sent a position appear on the map (*Show on the map*). Every AIS message type is read: besides ships you see base stations, buoys and lighthouses (with their kind, also virtual ones), search and rescue aircraft with their altitude, safety messages as text, weather and sea state from coast stations (wind, temperature, pressure, water level, waves), and inland vessel data. Other binary messages keep their application number and raw data. On the command line (`--decode ais`) each message also carries its raw `!AIVDM` sentences, the standard text form other programs read. The presence counter (on the 433/868 MHz devices card) can count ships heard per minute and hour, without keeping who they were.

Survival craft devices are recognised by their MMSI: an AIS-SART (970…), a man-overboard unit (972…) or an EPIRB-AIS (974…) is tagged in its row, the log and on the map, and the first time a real one is heard a notice pops up. A device in test mode ("SART TEST", "MOB TEST") is tagged as a test and raises no notice.

**Send to a chart plotter** (in the card) sends every decoded message as NMEA 0183 `!AIVDM` sentences over UDP, so the ships appear in OpenCPN or another plotter. In OpenCPN add a network connection: UDP, port 10110 (the default target is 127.0.0.1:10110, this computer).

Tick **🔬 Probes inside** on the AIS card to see the eye of each channel's FM discriminator:
two clean levels mean a good signal.


## Scan

No scan is needed: both AIS channels are received together.

## Nothing decodes?

- Make sure the receiver sits on 162.000 MHz so both channels fit.
- Correct the frequency error (ppm). A cheap dongle off by a few kHz loses AIS.
- Look for short bursts in the waterfall at ±25 kHz. No bursts: check the antenna and its height.
- Lower the gain if a nearby strong transmitter overloads the dongle.
- Each channel samples the bits at six clock phases at once, so a short or weak burst is read even when one clock misses it.
- Inland, try a higher spot or a window facing the sea.

## Legal and privacy

AIS is a safety broadcast meant for everyone, and ship positions are widely published online. Listening is fine in Denmark and the rest of the EU. Many small boats belong to private people, so avoid using their tracks to follow anyone. The presence counter only keeps counts: ship numbers are hashed in memory with a salt that changes every day. This is not legal advice.

## Links

- [ITU-R M.1371](https://www.itu.int/rec/R-REC-M.1371): the AIS standard.
- [Wikipedia: Automatic identification system](https://en.wikipedia.org/wiki/Automatic_identification_system)
- [Signal Identification Wiki: Automatic Identification System (AIS)](https://www.sigidwiki.com/wiki/Automatic_Identification_System_%28AIS%29)
