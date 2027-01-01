# Skimmer (CW / RTTY)

A skimmer listens to a whole band segment at once and lists every Morse (CW) or RTTY station it hears, by callsign and frequency.

## What it is

On a busy band there are dozens of stations side by side, each a few hundred hertz apart. A normal decoder follows one of them. A skimmer finds them all in the spectrum, gives each its own narrow receiver and decoder, and picks the callsigns out of what they send. Radio amateurs use skimmers to see who is on the air and where, and the Reverse Beacon Network is built from them. RustSDR's skimmer runs the same Morse and RTTY decoders as the single-signal views, once per signal.

## Where and when to hear it

Listen in USB with a wide channel; the presets set it up.

- **CW, 40 m, 7.000–7.040 MHz:** evenings across Europe.
- **CW, 20 m, 14.000–14.060 MHz:** daytime worldwide; packed during contests.
- **RTTY, 20 m, 14.075–14.095 MHz** and **40 m, 7.030–7.050 MHz:** busiest in RTTY contests at weekends.

## What you need

- **Shortwave reception.** An RTL-SDR needs direct sampling (up to about 14 MHz) or an upconverter. A HackRF also covers shortwave.
- **An HF antenna.** A wire of 10–20 m outdoors.
- **A wide channel.** The presets ask for 48 or 96 kS/s so the whole segment fits.

## What you will see in RustSDR

One line per station spotted: the mode, the frequency in kHz, the callsign, the speed (words per minute for CW, baud for RTTY) and what it sent so far. A callsign counts once it follows DE (as in `CQ CQ DE OZ1ABC`) or has been sent twice (as in contests: `TEST OZ1ABC OZ1ABC`). The same callsign near the same frequency is listed once every two minutes.

A signal is found when it stands about 10 dB over the noise. New signals are decoded from two seconds before they were found, so a short CQ is not lost. Weaker sidebands right beside a strong station (key clicks) are not counted as stations. RTTY is decoded at the amateur standard of 170 Hz shift; speed and polarity are found per signal.

### NCDXF beacons

Eighteen beacons of the NCDXF/IARU International Beacon Project take turns on 14.100, 18.110, 21.150, 24.930 and 28.200 MHz, each for 10 s: its callsign in Morse at 100 W, then four 1 s dashes at 100, 10, 1 and 0.1 W. With the CW skimmer on one of those frequencies, each signal's level over every 10 s UTC slot is compared with each beacon's keying. A beacon is named only when its callsign fits clearly (a correlation of 0.55) and better than every other beacon's, so other Morse, RTTY or a carrier is not taken for one, and a computer clock up to a second off still works. The line says which dashes stood over the noise, and a chart above the list shows, for each beacon and band, the weakest power step heard: how well the band is open towards that beacon.

## Nothing decodes?

- Check the mode: the CW presets skim Morse, the RTTY presets skim RTTY.
- On an RTL-SDR, check that direct sampling or the converter setting is on.
- Lower the gain if strong stations show up all over the waterfall.
- A station that sends no callsign (a reply such as `UR 599 BK`) is not listed.

## Links

- [Reverse Beacon Network](https://www.reversebeacon.net/): skimmers around the world spotting CW and RTTY stations.
