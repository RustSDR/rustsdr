# Passive radar

Passive radar sees things that move, such as aircraft, cars and ships, by the faint echoes of a broadcast transmitter, and RustSDR does it without transmitting anything.

## What it is

An ordinary radar sends out pulses and listens for the echoes. A passive radar sends nothing. It uses a strong transmitter that is already on the air, such as an FM radio station or a phone mast, as its light source (an **illuminator**). Everything around the transmitter reflects a tiny part of its signal. The receiver compares the echoes with the station's own signal.

Two things can be measured:

- **Speed.** An echo from something moving has its frequency shifted a little, as a passing siren changes pitch. This is the **Doppler** shift. Coming closer raises the frequency; moving away lowers it.
- **Distance.** An echo arrives a little later than the direct signal, because its path (station to object to you) is longer. Measuring that delay needs a clean copy of the station's signal from a separate antenna.

The method is old: early radar experiments in the 1930s used broadcast transmitters. Since the station and the receiver are in different places, this is called **bistatic** radar.

## Where and when to hear it

Any strong transmitter that is on all the time can be used. In Denmark and the rest of Europe:

- **FM broadcast, 87.5–108 MHz:** strong stations on high masts, on day and night. The best place to start. Echoes from aircraft can come from tens of kilometres away. The 3 m wavelength sees aircraft and large vehicles best.
- **GSM phone masts, 935–960 MHz:** a GSM (2G) base station sends one carrier at full power all the time. The 32 cm wavelength sees smaller things (cars, drones, people) and measures speed about ten times more finely than FM, but the reach is a few kilometres. 2G is being switched off in many countries; if none is found, use FM.
- **DAB and DVB-T:** usable with two receivers only (see below).

Airports, motorways, rivers and harbours give the most to see.

## What you need

- **One radio** for the simple speed-only mode: an RTL-SDR, a Mini SDR or a HackRF.
- **An antenna for the band:** an FM antenna for FM, or one for about 950 MHz for GSM. Outdoors, with a view of the area you watch, is best.
- **For distance as well as speed:** two receivers that share one clock, each with its own antenna. One antenna points at the transmitter, the other at the area to watch. That is a **KrakenSDR** (five tuners on one clock), or **two RTL-SDRs** fed from one clock.
- **For checking aircraft:** your location set on the Map tab, the transmitter's position, and the ADS-B decoder running in the same tab.

## What you will see in RustSDR

Open the 📡 Radar tab. Under **Start with one radio**, pick the kind of transmitter (FM or GSM) and press **Start radar with this radio (speeds only)**. RustSDR steps your radio across the band (FM 87.5–108 MHz, GSM 935–960 MHz), picks the strongest station and listens to it live. A station must be at least 15 dB above the noise. If a receiver is already tuned to a station in that band, that station is used instead.

With one radio the view is **Speed only (no distance)**, also called "Doppler only": speed across, time downwards, newest at the top. The middle is standing still; the station itself and echoes from buildings and hills are removed there. Something moving draws a trace beside the middle: right means coming closer, left means moving away, and further out means faster. Cyan marks the strongest movers. Below, RustSDR lists them in words with a plain guess at what moves, for example "Something coming closer at 60 km/h: probably a car, a train or a boat". The **❓ How to read it** page beside the radar view shows in pictures where echoes come from, what the speed view shows and what the radar leaves out.

These speeds are how fast the echo's path changes, not the object's own speed. It is about twice the object's speed when it heads straight at you with the station behind you, and less when it moves sideways.

Lines that stay at one speed for about 5 seconds or more are set apart and left out of the list: they are interference, a spur, or the transmitter's own pattern (GSM's time slots, for example), not something moving.

Every setting is explained under it in the app: listening time per picture (0.5 s suits cars and aircraft, 1–2 s ships), how much of the station's own signal to remove, the fastest speed shown, and how sure RustSDR must be before marking a mover.

Under **Two receivers, or a recording (advanced)**, a KrakenSDR or two clock-shared RTL-SDRs give a map of distance (km of extra path) against speed, with echoes marked and followed as tracks. With your location and the transmitter's position set, aircraft from the ADS-B decoder are marked green where their echoes should appear, so you can check what the radar sees. The same section plays a two-receiver recording made with `rustsdr record --coherent`. On the command line, `rustsdr radar` processes such recordings; add `--doppler-only` for the speed-only view.

The one-radio mode has not yet been tried on a real GSM mast, and the two-receiver mode still needs testing on real aircraft.

## Scan

**Available now:** Start radar steps the radio across the FM or GSM band and picks the strongest station by itself. To use a particular station, tune a receiver to it first.

## Nothing decodes?

- With one radio you only get speeds, never distances. That is normal: the station drowns the distance information on a single antenna.
- "Nothing moving right now" is common. Point the antenna at a road, an airport or a flight path, and wait.
- Make the listening time longer (1–2 s) to find weaker or slower echoes.
- If the middle shows a bright smear, raise the station removal.
- If the list fills with things that come and go at random, raise "How sure before marking".
- If no GSM station is found, 2G may be switched off where you are: use FM.
- Do not retune the radio while the radar runs: it stops, and you must press Start again.
- With two receivers, check that both share one clock and that the one at the transmitter comes first.

## Legal and privacy

Passive radar is receive only: RustSDR never transmits, so it causes no interference. It uses public broadcast signals and decodes no content: from a GSM mast it uses only the shape of the signal, never calls or messages. It shows that something moves and how fast, not who or what it is. Do not use it to watch or follow people. This is not legal advice.

## Links

- [Wikipedia: Passive radar](https://en.wikipedia.org/wiki/Passive_radar)
- [Wikipedia: Bistatic radar](https://en.wikipedia.org/wiki/Bistatic_radar)
- [Wikipedia: Doppler effect](https://en.wikipedia.org/wiki/Doppler_effect)
- [KrakenSDR documentation](https://github.com/krakenrf/krakensdr_docs/wiki): the five-channel coherent receiver.
