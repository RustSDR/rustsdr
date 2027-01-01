# Satellite navigation (GPS + Galileo)

Navigation satellites send their time and orbit all the time, and RustSDR receives them and works out your own position from them.

## What it is

Every navigation satellite carries an atomic clock and sends a signal that says, in effect, "this is satellite N, and this is the time and my orbit". The satellites are about 20,000 km up. A receiver measures how long each signal took to arrive, and from four or more satellites it works out its position and the exact time. The signals are far below the noise when they reach the ground. Each satellite spreads its weak signal with its own code, and the receiver finds it by matching that code.

- **GPS** is the American system, fully running since 1995. Its open signal, **L1 C/A**, is on 1575.42 MHz.
- **Galileo** is the European system, run by the EU with ESA, in service since 2016. Its open signal, **E1**, uses the same centre frequency as GPS L1.
- **GLONASS** is the Russian system. Its **L1OF** signal is on its own band around 1602 MHz, and each satellite sends on its own channel, 0.5625 MHz apart (channels −7 to +6).

- **SBAS** satellites (EGNOS over Europe, WAAS over North America, MSAS over Japan, GAGAN over India and others) are geostationary and send no position of their own: they send corrections for the GPS satellites' orbits and clocks and a map of the ionosphere's delay, on the same 1575.42 MHz as GPS. On the L1 setting RustSDR listens for them too and uses their corrections in the fix.

- **BeiDou** is the Chinese system. Its open signal **B1I** is on 1561.098 MHz. RustSDR reads the D1 message of the satellites in medium and inclined orbits (PRN 6–58). The five geostationary ones (over Asia, PRN 1–5) send the faster D2 message, which RustSDR does not decode, so they never count in the fix.

## Where and when to hear it

The satellites cover the whole Earth, day and night, so Denmark and the rest of Europe are always covered. You need a clear view of the sky: outdoors, on a balcony or in a window. Indoors under a roof the signals are usually too weak.

- **L1 · 1575.42 MHz:** GPS and Galileo together. Start here.
- **L1 GLONASS · 1602 MHz:** the middle GLONASS channels (−3 to +3).
- **GLONASS low half · 1599.75 MHz:** channels −7 to −1.
- **GLONASS high half · 1603.69 MHz:** channels 0 to +6.
- **B1I BeiDou · 1561.098 MHz:** BeiDou on its own.

GPS, GLONASS and BeiDou are too far apart for one capture, so RustSDR uses GPS and Galileo, GLONASS or BeiDou, never two of these in one fix. The BeiDou clock runs 14 s behind GPS time; RustSDR shows the clock in GPS time for all of them.

## What you need

- **An active L-band antenna.** A small GPS patch antenna with a built-in amplifier, the kind sold for car trackers and timing receivers. A plain whip does not work: the satellites are too weak.
- **The bias tee turned on** in the radio's settings, so the radio powers the antenna's amplifier. Only turn it on with an antenna that expects power.
- **An RTL-SDR or a HackRF.** Both reach 1.6 GHz. Use at least 2.5 MS/s. Galileo and BeiDou are received best at 4 MS/s, which a HackRF can do; RustSDR picks that rate when the radio offers it.
- **For GLONASS, a wide sample rate.** At 4 MS/s one capture hears seven of the fourteen channels. An RTL-SDR at its usual rates hears fewer, so try all three GLONASS settings.
- **Patience.** Each satellite must be followed for at least half a minute before its orbit data is complete.

## What you will see in RustSDR

The Table tab shows a **sky plot**: a circle with north at the top, where each satellite sits at its direction and height above the horizon. GPS satellites are green (G01…), Galileo blue (E01…), GLONASS red (R01…; shown as its channel, for example "R k+2", until its slot number is decoded) and BeiDou yellow (C11…).

The **Position & clock** panel shows the status (acquiring, fixing or 3D fix), how many satellites are tracked and used, the GPS week, the time of week and UTC, and once there is a fix your latitude, longitude and altitude, the dilution of precision (PDOP, HDOP, VDOP) and the receiver's clock error.

When an SBAS satellite is heard, the panel shows one more line, for example "SBAS: EGNOS PRN 123 · corrections on 7 satellites", and the status says "3D fix with SBAS corrections" once they are in the fix. Corrections older than their limits (30 s for the fast ones, 30 minutes for orbits, 10 minutes for the ionosphere map) are dropped. Every fix, with or without SBAS, also allows for the delay in the lower atmosphere (the troposphere) with the standard SBAS model. SBAS is heard only where its satellite is above the horizon, low in the south from Europe.

Below them, a table lists every satellite: system, direction, elevation, signal strength in dB-Hz, and whether it is used in the fix. The computed position is marked on the map (*Show on the map*).

The decoder has been tested on synthetic signals and the demo radio only (the SBAS message decoding also on real messages from a published log). GLONASS, BeiDou and SBAS in particular have not yet been tried with a real antenna, so a real fix may still need fixes in RustSDR.

## Scan

There is no scan. The frequencies are fixed. For GLONASS, try the middle, low and high settings in turn if few satellites show.

## Nothing decodes?

- Turn on the bias tee. Without it an active antenna gives nothing.
- Go outside or to a window with open sky. Buildings, roofs and trees block the signals.
- Keep the antenna away from the computer and the USB cable; they make noise near 1.5 GHz.
- Wait. Satellites appear within seconds, but a fix needs four satellites followed for half a minute or more.
- Use 2.5 MS/s or more, and 4 MS/s for Galileo if your radio can do it.
- Correct the frequency error (ppm). A large error makes the satellites hard to find.
- Around the Baltic Sea, GPS jamming has been reported in recent years. If nothing shows on a good antenna, that may be the cause.

## Legal and privacy

Receiving navigation satellites is allowed everywhere; every phone does it. RustSDR only receives. Transmitting on these frequencies, jamming or faking navigation signals is illegal and dangerous.

The fix is your own location. RustSDR shows it in full only in the app while it runs. Shared or logged output is rounded to about a kilometre. This is not legal advice.

## Links

- [GPS.gov](https://www.gps.gov/): the US government's GPS information.
- [European GNSS Service Centre: reference documents](https://www.gsc-europa.eu/electronic-library/programme-reference-documents): the Galileo signal specification.
- [ESA Navipedia](https://gssc.esa.int/navipedia/): ESA's encyclopaedia of satellite navigation.
- [Wikipedia: Global Positioning System](https://en.wikipedia.org/wiki/Global_Positioning_System)
- [Wikipedia: Galileo](https://en.wikipedia.org/wiki/Galileo_%28satellite_navigation%29)
- [Wikipedia: GLONASS](https://en.wikipedia.org/wiki/GLONASS)
- [BeiDou: official documents](http://en.beidou.gov.cn/SYSTEMS/ICD/): the B1I signal specification (BDS-SIS-ICD-B1I).
- [Wikipedia: BeiDou](https://en.wikipedia.org/wiki/BeiDou)
- [Signal Identification Wiki: GPS](https://www.sigidwiki.com/wiki/Global_Positioning_System_%28GPS%29)
- [Signal Identification Wiki: GLONASS](https://www.sigidwiki.com/wiki/GLONASS)
