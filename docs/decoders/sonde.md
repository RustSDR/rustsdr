# Radiosondes (weather balloons)

Weather services send up balloons with small radio transmitters every day, and RustSDR shows where each balloon is and what it measures.

## What it is

A radiosonde is a small box of sensors hung under a balloon filled with hydrogen or helium. It measures temperature and humidity, and its satellite navigation receiver gives position, height and wind (from how it drifts). It sends all this by radio about once a second. The balloon rises at about 5 m/s to 30 km or more, where it bursts, and the sonde falls back on a small parachute. The flight takes about two hours. Weather forecasts depend on these measurements.

The most common sonde in Europe is the Vaisala RS41. It sends GFSK at 4800 bit/s in the 400–406 MHz band for weather instruments. RustSDR listens for all of these types at once, so whichever is on the frequency decodes:

| Type | Where you hear it | What RustSDR shows |
|---|---|---|
| **Vaisala RS41** | Most of Europe | Position, height, speed, climb, battery, temperature, humidity; pressure on the RS41-SGP; subtype, firmware, serials of the mainboard and pressure sensor, the frequency it is set to, launch height and burst-kill state |
| **Graw DFM-06 / DFM-09 / DFM-17** (and PS-15) | Germany, Czechia, the Netherlands | Position, height, speed, climb, satellites, temperature; battery from the DFM-09 on |
| **Meteomodem M10 / M20** | France, Belgium, Italy, Spain | Position, height, speed, climb, temperature, humidity, battery (M10 also satellites; M20 pressure where fitted) |
| **InterMet iMet-4** | Some military and research launches | Position, height, temperature, humidity, pressure, battery |
| **InterMet iMet-54** | Rare in Europe | Position, height, temperature, humidity |
| **Meisei iMS-100 / RS-11G** | Japan | Position, height, speed, temperature, humidity (RS-11G also climb) |
| **Meteolabor SRS-C50** | Switzerland | Position, height, temperature, humidity |
| **Meteo-Radiy MRZ-H1 (MP3-H1)** | Russia and Belarus; can drift over the Baltic | Position, height, speed, climb, satellites, temperature, humidity |
| **Lockheed Martin LMS6-403** | The United States | Position, height, speed, climb |
| **Changfeng CF-06** (the 600 bit/s wind-only sonde) | Belarus (Brest) | Position, height, speed, climb |
| **Meteosis MTS01** | Turkey | Position, height, speed, satellites, battery, temperature (an estimate: the sonde's calibration is not published), raw humidity |
| **Weathex WxR-301D** (plain and the PN9 variant) | Malaysia | Position, height |
| **Changfeng GTH3** | China | Serial, position, height, speed, climb (it sends no weather readings) |
| **PS-B3** | India | Frame number, time, position, height, speed, satellites, temperature, humidity (both approximate) |
| **NCAR RD41 dropsonde** | Dropped from research and hurricane-hunter aircraft | Frame number, position, height, speed, fall rate, pressure, temperature, battery |
| **Horus Binary v1 / v2 / v3** | Amateur high-altitude balloons, usually near 434 MHz (Project Horus and others) | Payload ID (or its callsign; v3 sends its callsign), position, height, speed, satellites, temperature, battery, and the payload's own values |
| **Vaisala RS92** | Now rare | Serial and frame number; the position, height, speed and climb once you download the GPS almanac (a button appears when an RS92 is heard). The RS92 sends raw satellite measurements, not a position, and the almanac gives the satellites' orbits to work one out, good to a few km for a couple of weeks. *Today's GPS orbits* downloads the day's broadcast ephemerides (from the IGS data centre at BKG) instead, which make the position good to metres during the hours they cover |

Horus balloons are amateur payloads, not weather sondes: 4FSK at 100 baud, one packet every few seconds, received here straight from the radio (tune the channel to the signal; no USB audio needed). They send a payload ID number; the *Horus callsigns* button downloads Project Horus's list of IDs and callsigns once, on request, and the list then shows next to the ID. Horus Binary v3 sends its callsign and named values itself, and they show under *Payload's own values*. For v2, the *Horus custom fields* button downloads Project Horus's list of what each balloon's nine custom bytes mean, once and on request. Without the list they show as hex.

The DFM model (DFM-09 or DFM-17) is a guess from what the sonde sends; it shows as plain "DFM" when unsure. The iMet sends no serial number, so RustSDR makes one the way SondeHub does (from its switch-on time and frequency), so the two match. A Meisei or an MRZ-H1 sends its serial in pieces, so it appears after a few seconds (up to 32 s for the MRZ-H1, shown as SondeHub does, e.g. 5667-39155). The MRZ-H1, LMS6, CF-06, MTS01 and WxR-301D decoders are checked on frames of real sondes; the Meisei, SRS-C50, GTH3, PS-B3 and RD41 decoders have not yet been checked on a real recording. The PS-B3 and RD41 show with the serial "unknown": where they send one is not known yet. The WxR-301D is about 64 kHz wide: tune to the middle of its signal, not to one of its two tones, and give the radio a sample rate of at least 96 kHz.

## Where and when to hear it

Sondes use **400–406 MHz**. Each launch site uses its own frequency; the buttons tune to common ones (401, 403, 404, 405.1 and just below 406 MHz).

Weather services launch them from sites across Europe, at least twice a day, shortly before **00:00 and 12:00 UTC**. Some sites launch more often. Sondes launched in neighbouring countries often drift across borders. At altitude, a sonde can be heard several hundred kilometres away. [SondeHub](https://sondehub.org/) shows the balloons in the air now and their frequencies.

## What you need

- **An RTL-SDR or a HackRF.** Any sample rate works.
- **An antenna for 400 MHz.** A 70 cm amateur antenna or a vertical quarter-wave whip of about 18 cm. Outdoors and high up is best.
- **The right frequency** for the sonde you want. Press **Nearby sondes (SondeHub)** on the Radiosondes page to list the sondes SondeHub's receivers heard within 300 km in the last hour, with a Tune button each, or look in the waterfall.

**What SondeHub gets.** Only when you press the button (the first time after a question you answer once), one request goes to `api.v2.sondehub.org` with this station's position rounded to 0.1° (about 10 km), from a GNSS fix or the location in Settings. As with any web server, SondeHub sees your IP address. Nothing is asked by itself or repeated: SondeHub asks programs not to poll it, so press again for a fresh list.

**Upload to SondeHub.** Settings › Network › Ham networks › *SondeHub (radiosondes)* shares the sondes you decode on SondeHub's map, as radiosonde_auto_rx does. It is off until you type a callsign (the same one as under Transmit) and tick *Upload radiosondes to SondeHub*; a radio and antenna description are optional. Every 2 s the frames decoded since go to `api.v2.sondehub.org`: each sonde's type, serial, frame number, its own date and time, position, height, temperature, humidity, pressure, climb and ground speed, satellites, battery, the frequency and signal-to-noise ratio, with your callsign, antenna and the time it was received. Only frames from your own radio (not the demo, a recording or someone else's shared radio) and only those carrying the sonde's own date and time are sent; RS92, iMet-1-RS, SRS-C50 and Horus payloads are not. *Testing* is on by default: every frame is marked as test data, which SondeHub does not keep, and the listener record is not sent. SondeHub asks that a new program be checked with them before it sends live data, and that has not been done for RustSDR yet, so leave Testing on. With Testing off, your station record (callsign, radio, antenna) also goes every 15 minutes while the decoder runs. Your position is sent only if you also tick *Share this station's position* (a GNSS fix or the location in Settings, not rounded); without it you do not appear on SondeHub's map. If SondeHub is busy or unreachable the frames wait and are sent again later (at most 1000 frames wait). Not in the browser version, which has no Network settings.

**Home Assistant.** With MQTT on and *Also send aircraft, drones and balloons* ticked (Settings › Network), each balloon heard in the last minute goes to Home Assistant's map every 10 s, with its height, climb and weather readings.

**Burst.** When a balloon you followed on its way up has fallen 500 m below its highest point, RustSDR says it burst, shows where in the Telemetry panel (Burst) and puts a 💥 marker at that point on the Balloons map. With Home Assistant (MQTT) on, the burst also goes to your broker once, on `<prefix>/sonde/burst`.

**Where will it land?** With a balloon selected, **Predict landing** asks SondeHub's flight predictor (Tawhiri, which uses the latest weather model) and draws the path on the map as a dashed line, with a ring where it bursts and a cross where it lands, and the landing place and time under the panel. A rising balloon is assumed to burst at 30 km, which varies from flight to flight, so the prediction firms up after the burst; a falling one uses its own descent rate. Only the balloon's position, height, climb rate and time are sent, nothing about you. Press again for a fresh prediction.

## What you will see in RustSDR

**Every sonde at once.** Pick the band *Every sonde in view* to decode every radiosonde within about ±1 MHz of the radio's centre at the same time (an RTL-SDR at 2.4 MS/s covers 402–404 MHz). RustSDR finds each balloon's signal and gives it its own channel; the panel lists the frequencies it is listening on. Retune the radio to move the window. A signal that never decodes (another kind of transmitter, or the radio's own spurs) is left alone for longer and longer.

**Sonde scan.** The band *Sonde scan · 400–406 MHz* steps the radio through the whole radiosonde band in four steps, decoding every sonde in each. It learns where sondes are usually heard and spends longer there (up to 48 s, at least 12). While a balloon is coming down within 30 km of you (below 3000 m and falling) it stays put, so you keep hearing it to the ground; this needs your position (a GNSS fix, or *Set your location* above the map). The panel shows where the scan is and why it holds.

Each balloon is a row with its type and serial number (the one printed on the sonde), altitude, temperature, position and the time since its last frame. Click a row to open its telemetry: temperature, humidity, pressure, altitude, ground speed, climb rate, battery voltage, number of satellites, frame number, the frequency and the signal-to-noise ratio. *Show on the map* opens the map with every balloon that sent a position, and each row has its own map button. Below the telemetry, charts show the balloon's temperature, humidity, wind speed and the direction the wind blows from against its altitude, a dot per frame since it was first heard: a sounding of the air it rose through. The wind is the balloon's own drift between two fixes.

On an RS41, temperature appears once the sonde's calibration has arrived, which is sent in pieces over many frames. Its humidity follows once the rest of the calibration is in (about 45 frames), corrected for the pressure: the RS41-SGP's own sensor, or the standard atmosphere at the GPS height on the others. DFM, M10 and M20 temperature and humidity come from the sensors' published curves rather than each sonde's factory calibration, so they are less exact than a type that sends calibrated values; a PS-15 sends no measurements. Altitude is height above the WGS84 ellipsoid for the RS41, M10, M20 and older DFMs, and above sea level for newer DFMs, the iMet-54 and the SRS-C50 (the two differ by tens of metres, depending on where you are).

Some RS41 flights carry an extra instrument on the sonde's serial port, most often an ozone sonde. RustSDR names it and lists what it sends under *Payload's own values*; for an ozone sonde (OIF411 or ECC) it shows the cell and pump readings and the ozone amount, which also gets its own chart against height. The ozone figure is an estimate: it assumes the usual pump flow rate, while the real one is measured before each launch.

## Scan

There is no scan for radiosondes. Pick a frequency from the list, or look in the waterfall for a narrow signal in 400–406 MHz that pulses once a second.

## Nothing decodes?

**A balloon close by** (on its way down near you, or just launched) can be so strong it overloads the receiver: its signal shows clearly but nothing decodes. With the gain set by hand, RustSDR notices this (a strong signal whose frame starts are heard but whose frames never decode for 15 s), turns the gain down 6 dB at a time (at most 20 dB) with a note on screen, and turns it back up once the strong signal is gone or the decoder is stopped. With automatic gain on it leaves the gain alone.

- Check the time. Most sondes are in the air only for about two hours after each launch.
- Check the type on SondeHub. An RS92 shows a position only after you download the GPS almanac, and only from a fresh one (a few weeks at most). Other types (the LMS6-1680 on 1680 MHz, the Changfeng CF-06AH and the GTH sondes, …) are not decoded.
- Tune to within about 3 kHz of the sonde's frequency, and correct the clock error first (📡 Radio › *Calibrate…*). RustSDR repairs up to 12 wrong bytes in each half of an RS41 frame and follows a small frequency offset from frame to frame, but the first frame needs the receiver close.
- Move the antenna outdoors or higher. A sonde low on the horizon or close to landing is much weaker.
- Lower the gain if strong signals nearby overload the dongle.

## Legal and privacy

Radiosonde telemetry is weather data sent openly, and many hobbyists share what they receive on SondeHub. A sonde's position is the balloon's position, not a person's. If you go to collect a sonde that has landed, respect private land and traffic. This is not legal advice.

## Links

- [WMO](https://wmo.int/): the World Meteorological Organization, which coordinates weather balloon launches.
- [Wikipedia: Radiosonde](https://en.wikipedia.org/wiki/Radiosonde)
- [SondeHub](https://sondehub.org/): live map of radiosondes.
- [Signal Identification Wiki: Vaisala RS41-SG](https://www.sigidwiki.com/wiki/Vaisala_RS41-SG_Weather_Balloon_%28Radiosonde%29)
