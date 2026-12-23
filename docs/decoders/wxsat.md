# Weather satellite pictures

Russian Meteor-M weather satellites send cloud pictures as they pass overhead, and RustSDR builds the picture while you listen.

## What it is

Weather satellites in low, polar orbits photograph the Earth in strips as they fly from pole to pole. Some send their pictures straight down to anyone who listens. The Russian **Meteor-M** satellites use LRPT (Low Rate Picture Transmission): a digital signal at 72,000 symbols per second (80,000 on some passes) with error correction, carrying several camera channels, visible light and infrared. The picture is about 1 km per pixel, enough to see clouds, coastlines and snow.

For decades the American **NOAA** satellites sent analog APT pictures on 137 MHz. They have been switched off, but RustSDR still decodes APT from old recordings.

## Where and when to hear it

- **Meteor-M LRPT, 137.100 or 137.900 MHz:** the operator sometimes changes which satellite uses which frequency, so try both. RustSDR has buttons for Meteor-M N2-3 and N2-4, and one for the 80k mode that some passes use. N2-3 and N2-4 code their data differentially; RustSDR finds out by itself whether a signal is coded that way, so older recordings still decode. Once locked, every frame's sync marker is looked for again, so a slip of the carrier or the symbol clock costs one frame instead of several.

Each satellite passes over Denmark a few times a day, at roughly the same local times each day. A good pass lasts about 10–15 minutes from horizon to horizon. Passes high in the sky give the best pictures. A pass predictor website or app tells you when and how high.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An outdoor antenna for 137 MHz.** A V-dipole is cheap and works well: two legs of about 53 cm each, 120° apart, lying flat, with the V opening towards the south (in Denmark). A QFH or turnstile antenna is better still.
- **A clear view of the sky**, away from buildings and trees. Indoors rarely works.
- **Low noise.** An FM broadcast filter helps if strong FM stations are nearby.

## What you will see in RustSDR

While a satellite passes, the picture appears line by line. The status shows lock, signal-to-noise ratio and how many frames passed their checks. You can switch between the camera channels: visible light gives the familiar picture, and infrared also works at night. Save a picture as a PNG in Pictures/RustSDR in your home folder.

## Scan

A scan does not fit satellites. Instead, the 🗺 Map's satellite panel shows the next passes over you once you have set your location and fetched the satellite's orbit (*Update orbit*; nothing is downloaded until you click). During a pass, *Track Doppler* there keeps correcting the tuning for the satellite's Doppler shift. The 🕑 Schedule tab can start this decoder by itself during every pass of a satellite above a height you choose, and put your tuning back afterwards.

## Nothing decodes?

- Check the pass time and its maximum height. Passes low on the horizon often fail.
- Try the other frequency (137.1 or 137.9 MHz).
- Put the antenna outdoors with a clear view of the sky.
- Lower the gain if FM broadcast or pager signals overload the dongle.
- Correct the frequency error (ppm).
- If the status stays at *searching* during a strong pass, try the 80k button: the satellite may be sending its 80k mode.
- A signal with no lock in the middle of a pass is often too weak: improve the antenna before anything else.

## Legal and privacy

Weather satellite pictures are broadcast for anyone to receive, and receiving them is allowed. This is not legal advice.

## Links

- [Heavens-Above](https://www.heavens-above.com/): satellite pass predictions for your location.
- [Wikipedia: Low-rate picture transmission](https://en.wikipedia.org/wiki/Low-rate_picture_transmission)
- [Wikipedia: Meteor (satellite)](https://en.wikipedia.org/wiki/Meteor_%28satellite%29)
- [Wikipedia: Automatic picture transmission](https://en.wikipedia.org/wiki/Automatic_picture_transmission)
- [Signal Identification Wiki: Low Rate Picture Transmission (LRPT)](https://www.sigidwiki.com/wiki/Low_Rate_Picture_Transmission_%28LRPT%29)
- [Signal Identification Wiki: Automatic Picture Transmission (APT)](https://www.sigidwiki.com/wiki/Automatic_Picture_Transmission_%28APT%29)
