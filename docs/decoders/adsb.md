# Aircraft map (ADS-B)

Most airliners broadcast their position, height and speed on 1090 MHz, and RustSDR draws them on a live map.

## What it is

ADS-B (Automatic Dependent Surveillance–Broadcast) lets an aircraft tell everyone where it is. Its transponder reads the position from satellite navigation and sends it, together with its identity, height, speed and heading, about twice a second. It shares 1090 MHz with the older Mode S radar replies. In Europe, it is required on larger aircraft. Small private planes and some military aircraft may send only part of this, or nothing.

## Where and when to hear it

Everything is on **1090 MHz**. In Denmark you see traffic to and from Copenhagen Airport (Kastrup), Billund, Aalborg and Aarhus, plus the many flights crossing between Scandinavia and the rest of Europe. Aircraft at cruising height can be received 200–400 km away if your antenna sees the horizon. Traffic follows the flight schedule: very busy in the day, quiet late at night.

## What you need

- **An RTL-SDR or a HackRF.** RustSDR retunes the radio to 1090 MHz and needs a sample rate of 2 MS/s or more. A recording does not work, because the radio must be retuned.
- **A 1090 MHz antenna.** A quarter-wave whip for 1090 MHz is only about 7 cm. A collinear antenna made for 1090 MHz is much better. Keep the cable short: 1090 MHz loses a lot in thin cable.
- **Height and a free view.** Outdoors, on a roof or in a top-floor window. Buildings and hills block the signal.
- A Raspberry Pi with `rustsdr-node --decode adsb@1090M` can run the decoder around the clock and send the aircraft to RustSDR.

## What you will see in RustSDR

Starting the decoder brings up the 🗺 Map tab, with a list of aircraft beside the map. The list gives each aircraft's flight number (or its ICAO address if no call sign has been sent), altitude in feet, speed in knots and seconds since it was last heard. Hover for the squawk code, climb rate and any emergency. A pin marks aircraft with a known position. Click an aircraft to centre the map on it and see its details; *Follow* keeps it centred as it moves, and *Cockpit* opens its altitude, speed, track and climb as instruments in a tab of its own. The map also shows ships, APRS stations, mesh radios, drones and the space station.

The details show more when the aircraft sends it:

- **From radar replies (Mode S EHS, Comm-B).** Most airliners in Europe answer radar questions with extra data: the altitude and pressure setting selected on the autopilot, heading, roll, airspeed (IAS, TAS, Mach) and climb rate, and sometimes wind and temperature. The replies do not say which kind they are, so RustSDR reads one only when just one kind fits and it agrees with what the aircraft's ADS-B says. The registers read are listed under *Comm-B registers*.
- **From ADS-B.** Aircraft on the ground (taxiing at the airport), airspeed and heading, emergency state (medical, minimum fuel, no radio …), collision-avoidance advisories (ACAS RA), autopilot settings and modes, and the ADS-B version and position quality (NACp, NIC, SIL). Ground positions need your location in the settings, or an earlier airborne position of the same aircraft.
- **Relayed traffic.** In some countries ground stations repeat traffic on 1090 MHz: *TIS-B* (from radar) and *ADS-R* (from other ADS-B links). These are marked *Relayed by*. A relayed aircraft without an ICAO address is shown with a `~` before its number.

## Feeding other programs

RustSDR can serve the aircraft the way dump1090 does, so feeders and plotting programs (Virtual Radar Server, tar1090 and readsb clients, PlanePlotter, the FlightAware and ADS-B Exchange feeders) can use it as their receiver. Settings › Network › Other programs › *Aircraft feed* turns on two TCP ports, both off by default: **Beast** (port 30005) sends every good Mode S frame in the Beast binary format, and **BaseStation (SBS)** (port 30003) sends text lines (`MSG,1` call sign, `MSG,3` position, `MSG,4` speed, `MSG,5` and `MSG,6` altitude and squawk), with times in UTC. Only programs on this computer can connect unless you tick *Let other computers connect*. On the command line: `rustsdr listen -d rtlsdr -f 1090M -r 2.4M --decode adsb --beast --sbs` or `rustsdr-node --decode adsb@1090M --beast --sbs`; give `HOST:PORT` (e.g. `--beast 0.0.0.0:30005`) to let other computers in. Frames with one wrong bit, or two weak ones, are repaired by the checksum before they are sent.

The aircraft tracks heard here are also what Workbench › *Aircraft Doppler* (desktop) matches against the engine tones in an audio recording of your own, to say where it was made. See [Aircraft Doppler](../guide.md#aircraft-doppler-where-a-recording-was-made).

## Scan

No scan is needed: ADS-B uses a single frequency.

## Nothing decodes?

- Check that the radio can run at 2 MS/s or more.
- Use a 1090 MHz antenna. The small antenna that comes with a dongle works, but only for nearby aircraft.
- Try gain settings. Too much gain near an airport or a mobile mast causes overload; too little loses distant aircraft.
- Move the antenna outdoors or higher.
- Aircraft without a position appear in the list without a pin: they send Mode S but not ADS-B position. A first position needs two position messages (one even, one odd) within 10 seconds, so a plane heard only now and then may take a while to get its pin.

## Legal and privacy

ADS-B is broadcast openly for safety, and flight positions are published by many websites. Receiving it is generally allowed in Denmark and the rest of the EU. Some owners ask for their aircraft not to be shown publicly; respect that if you share data. The presence counter only keeps counts: aircraft addresses are hashed in memory with a salt that changes every day. Settings › Network › *Also send aircraft and drones* (off by default) puts each aircraft heard in the last minute on Home Assistant's map over MQTT, by its ICAO address. This is not legal advice.

## Links

- [The 1090 MHz Riddle](https://mode-s.org/decode/): a free, detailed explanation of Mode S and ADS-B messages.
- [Wikipedia: Automatic Dependent Surveillance–Broadcast](https://en.wikipedia.org/wiki/Automatic_Dependent_Surveillance%E2%80%93Broadcast)
- [Signal Identification Wiki: ADS-B](https://www.sigidwiki.com/wiki/Automatic_Dependent_Surveillance-Broadcast_%28ADS-B%29)
