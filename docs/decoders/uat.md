# UAT aircraft (978 MHz)

In the USA many small aircraft send their position on 978 MHz instead of 1090 MHz. RustSDR decodes it and puts these aircraft on the same map as the 1090 MHz ones.

## What it is

UAT (Universal Access Transceiver) is the second ADS-B link of the USA, for aircraft that stay below 18,000 ft. Once a second an aircraft sends a short burst at about 1 Mbit/s with its address, position, altitude and velocity, and now and then its callsign or squawk, emergency state and the autopilot settings. Each burst carries error correction (Reed-Solomon), so a few damaged bytes are repaired. Ground stations also relay the traffic the aircraft cannot hear itself: *TIS-B* (from radar) and *ADS-R* (from the 1090 MHz link).

## Where and when to hear it

Only in the USA: there is no UAT in Europe. Light aircraft near airports, flight schools and helicopters send it all day; relayed traffic comes from the ground stations wherever there is coverage.

## What you need

- **An RTL-SDR or a HackRF** at 2 MS/s or more.
- **An antenna for 978–1090 MHz.** A 1090 MHz ADS-B antenna works almost as well on 978 MHz. Height and a free view of the sky matter more than anything else.

## What you will see in RustSDR

The page lists each aircraft when it is first heard: UAT (or TIS-B and ADS-R for relayed traffic), its address, callsign and altitude. Every aircraft goes on the 🗺 Map with the 1090 MHz traffic, with callsign, altitude, speed, track, climb rate, squawk and any emergency. An aircraft heard on both links is one entry. A relayed aircraft without an ICAO address has a `~` before its number. The demo radio has two aircraft and a FIS-B ground station on 978 MHz, with a rain shower and a TFR south of Copenhagen.

The ground stations also send weather and flight information (FIS-B) about once a second. Its text reports are listed on the page as `FIS-B` lines, each once per ten minutes: weather reports (METAR), forecasts (TAF), winds aloft, pilot reports, NOTAMs and temporary flight restrictions, and the status of special-use airspace. Long NOTAMs that come split over several uplinks are not read yet. The weather radar (NEXRAD: rain from light green to magenta) and the outlines of temporary flight restrictions (TFRs) and other airspace are drawn on the 🗺 Map; a checkbox there turns them off. A radar block or shape not sent again for 25 minutes goes away. FIS-B is for information only, never for navigation.

## Nothing decodes?

- Check that the radio runs at 2 MS/s or more.
- Try more gain: UAT aircraft are small and often far away.
- Outside the USA there is nothing to hear.

The decoder is ported from FlightAware's dump978 (BSD-2-Clause); the FIS-B text from Oliver Jowett's original dump978 (GPL-2.0-or-later) and Stratux (BSD-3-Clause); the radar blocks and the airspace shapes from Stratux.
