# Weather satellite pictures

Russian Meteor-M weather satellites send cloud pictures as they pass overhead, and RustSDR builds the picture while you listen.

## What it is

Weather satellites in low, polar orbits photograph the Earth in strips as they fly from pole to pole. Some send their pictures straight down to anyone who listens. The Russian **Meteor-M** satellites use LRPT (Low Rate Picture Transmission): a digital signal at 72,000 symbols per second (80,000 on some passes) with error correction, carrying several camera channels, visible light and infrared. The picture is about 1 km per pixel, enough to see clouds, coastlines and snow.

For decades the American **NOAA** satellites sent analog APT pictures on 137 MHz. They have been switched off, but RustSDR still decodes APT from old recordings.

With a dish there is more, on 1.7 GHz. The European **MetOp** satellites send AHRPT: the full AVHRR camera, five channels at 1 km, 2.33 million symbols per second. The NOAA satellites sent the same camera as **HRPT** (665.4 kbit/s); RustSDR decodes it from recordings. The American geostationary **GOES** satellites send **HRIT**: image files of the whole Earth disk, regions and weather charts, from a satellite that stays in one place in the sky.

## Where and when to hear it

- **Meteor-M LRPT, 137.100 or 137.900 MHz:** the operator sometimes changes which satellite uses which frequency, so try both. RustSDR has buttons for Meteor-M N2-3 and N2-4, and one for the 80k mode that some passes use. N2-3 and N2-4 code their data differentially; RustSDR finds out by itself whether a signal is coded that way, so older recordings still decode. Once locked, every frame's sync marker is looked for again, so a slip of the carrier or the symbol clock costs one frame instead of several. Once locked, the demodulator also stops searching for the carrier frequency, as that search's noise could slip the symbol clock; a real N2-4 recording decodes all 20 frames that SatDump finds in it.

- **MetOp-B and MetOp-C AHRPT, 1701.3 MHz.** A dish of 60–100 cm that follows the pass (by hand or with a rotator), an LNA at the feed, and a radio at 6 MS/s or more (HackRF, Airspy). Choose the *ahrpt* button.
- **NOAA HRPT, 1698, 1702.5 or 1707 MHz (recordings).** Play a recording at 3 MS/s and choose *hrpt*.
- **GOES HRIT, 1694.1 MHz.** GOES-East and GOES-West are visible from the Americas, the Atlantic and the Pacific, not from Denmark. A fixed dish of about 1 m, an LNA and 2.4 MS/s. Choose *hrit*.

Each satellite passes over Denmark a few times a day, at roughly the same local times each day. A good pass lasts about 10–15 minutes from horizon to horizon. Passes high in the sky give the best pictures. A pass predictor website or app tells you when and how high.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An outdoor antenna for 137 MHz.** A V-dipole is cheap and works well: two legs of about 53 cm each, 120° apart, lying flat, with the V opening towards the south (in Denmark). A QFH or turnstile antenna is better still.
- **A clear view of the sky**, away from buildings and trees. Indoors rarely works.
- **Low noise.** An FM broadcast filter helps if strong FM stations are nearby.

## What you will see in RustSDR

While a satellite passes, the picture appears line by line. AHRPT and HRPT give AVHRR channels 1 to 5: 1 and 2 visible and near infrared, 3 to 5 infrared. HRIT shows each image file as it completes, with Save PNG; other files are counted in the status.

*Show on the map* opens the Map on its Satellites tab and lays the picture over the ground it shows: pick the satellite that sent it there. Each line goes where the satellite was when the line was scanned: Meteor-M N2-3 and N2-4 send that time with the picture, so a recording played back later lands in the right place too. For the other satellites the time is when the line came, so a recording played back later lands where the satellite is now. The status shows lock, signal-to-noise ratio and how many frames passed their checks. You can switch between the camera channels: visible light gives the familiar picture, and infrared also works at night. For Meteor, *RGB 123* (channels 1, 2 and 3 as red, green and blue) and *RGB 125* (1, 2 and 5) show false-colour pictures once those channels have come; the channels are lined up by their scan time, even when one started later or lost a strip, and infrared is used as sent. A pass going north comes upside down: *Turn 180°* puts north up, and is ticked by itself once the satellite's orbit (downloaded in the Map's satellite view) shows the pass went north. *Save PNG* saves the picture shown, turned or not, in Pictures/RustSDR in your home folder.

For Meteor LRPT, *Save soft symbols* writes what the demodulator hears to a `.s` file in the recordings folder (signed bytes, I and Q in turn, as SDR++'s Meteor demodulator writes them), so SatDump or another decoder can work on the pass later.

A Meteor pass can also tell where you are: the 🎯 Position tab's *Satellite Doppler* section measures the LRPT carrier's Doppler slide through a pass and works out your position from it. See [Satellite Doppler](../guide.md#satellite-doppler-your-position-from-satellite-passes).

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

- **AHRPT or HRPT:** the dish must point within a few degrees all through the pass. Lock first appears near the highest point.

## Legal and privacy

Weather satellite pictures are broadcast for anyone to receive, and receiving them is allowed. This is not legal advice.

## Links

- [Heavens-Above](https://www.heavens-above.com/): satellite pass predictions for your location.
- [Wikipedia: Low-rate picture transmission](https://en.wikipedia.org/wiki/Low-rate_picture_transmission)
- [Wikipedia: Meteor (satellite)](https://en.wikipedia.org/wiki/Meteor_%28satellite%29)
- [Wikipedia: Automatic picture transmission](https://en.wikipedia.org/wiki/Automatic_picture_transmission)
- [Signal Identification Wiki: Low Rate Picture Transmission (LRPT)](https://www.sigidwiki.com/wiki/Low_Rate_Picture_Transmission_%28LRPT%29)
- [Signal Identification Wiki: Automatic Picture Transmission (APT)](https://www.sigidwiki.com/wiki/Automatic_Picture_Transmission_%28APT%29)
