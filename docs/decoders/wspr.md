# WSPR (propagation beacons)

WSPR ("whisper") is a network of tiny shortwave beacons that show which radio paths are open, and RustSDR lists the beacons you hear.

## What it is

Radio amateurs leave small transmitters running, often under one watt, that send their call sign, grid square (a rough location) and power. Each transmission takes almost two minutes and is very narrow, so it can be decoded far below the noise. Listeners all over the world report what they hear to a shared database. Together this gives a live picture of shortwave propagation. WSPR was created by Joe Taylor (K1JT).

## Where and when to hear it

Listen in USB on the dial frequency. The beacons sit in a 200 Hz window about 1.5 kHz above it.

- **20 m, 14.0956 MHz:** the busiest band, daytime, worldwide.
- **40 m, 7.0386 MHz:** day and night, across Europe.
- **30 m, 10.1387 MHz:** day and night, often long distance.
- **80 m, 3.5686 MHz** and **160 m, 1.8366 MHz:** evenings and nights.
- **60 m, 5.3647 MHz:** day and night, nearby countries.
- **630 m, 0.4742 MHz:** nights only, few stations, needs a very long antenna.
- **17 m to 10 m** (18.1046, 21.0946, 24.9246, 28.1246 MHz): daytime, when the sun is active.
- **6 m, 50.293 MHz:** summer openings across Europe.

## What you need

- **Shortwave reception.** An RTL-SDR needs direct sampling (up to about 14 MHz) or an upconverter. A HackRF covers shortwave too.
- **An antenna.** A wire of 10–20 m outdoors for most bands; much longer for 160 m and 630 m.
- **A correct clock.** WSPR periods start on even UTC minutes. The computer's clock must be right to within about one second.
- **Your location** (in Settings), if you want distances.

## What you will see in RustSDR

Every two minutes, each beacon heard in that slot appears with its call sign, grid square, reported power (30 dBm is 1 W), signal-to-noise ratio, frequency drift and, once your location is set, its distance. Spots also appear on the map. WSPR decodes down to about −29 dB signal-to-noise. Settings › Network › *Report what you hear* (off by default) uploads your decodes to WSPRnet under your callsign and locator. Settings › Network › *WSJT-X UDP messages* (off by default) sends each spot to programs on this computer that listen to WSJT-X, such as GridTracker. Nothing is sent by radio.

## Scan

*🔍 Scan bands* on the card hops round the bands in its list, 242 s on each, until you stop it, and lists what was decoded on each band in the latest round; click one to start the decoder there. Only the dial changes: nothing is sent. The radio is busy meanwhile. Each stop lasts two WSPR periods.

## Nothing decodes?

- Check the computer clock. Being off by two or three seconds is enough to lose most spots.
- Wait for a full slot: decodes only appear after an even minute has passed.
- Make sure the mode is USB and the dial frequency is the one listed.
- On an RTL-SDR, check direct sampling or the converter setting.
- Frequency error matters here: the window is only 200 Hz wide. Calibrate the radio if signals sit outside it.
- Try 20 m in daytime or 40 m in the evening, where there are most beacons.

## Legal and privacy

WSPR is amateur radio and public by design. Listening is fine. Transmitting a beacon needs an amateur radio licence. RustSDR does not upload spots anywhere. This is not legal advice.

## Links

- [WSJT project](https://wsjt.sourceforge.io/): home of WSPR, with its documentation.
- [Wikipedia: WSPR](https://en.wikipedia.org/wiki/WSPR_%28amateur_radio_software%29)
- [Signal Identification Wiki: WSPR](https://www.sigidwiki.com/wiki/WSPR)
- [IARU Region 1 band plans](https://www.iaru-r1.org/on-the-air/band-plans/)
