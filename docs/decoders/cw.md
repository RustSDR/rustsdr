# Morse code (CW)

Morse code is text sent as short and long beeps, and RustSDR's CW receiver turns it into letters.

## What it is

Morse code is the oldest digital mode in radio, used since the late 19th century. Each letter is a pattern of short and long signals. On the radio this is called CW (continuous wave): a carrier switched on and off. A receiver in CW mode turns the carrier into an audible tone. Radio amateurs still use Morse every day, because it is simple and gets through when voice does not. Beacons on many bands also send their identity in Morse, including navigation beacons for aircraft on long and medium wave.

## Where and when to hear it

- **Amateur bands:** the bottom part of each band is for CW. Examples from the European band plan: 7.000–7.040 MHz on 40 m and 14.000–14.060 MHz on 20 m. 40 m is busy in the evening; 20 m in daytime.
- **International beacons:** a chain of beacons takes turns on 14.100, 18.110, 21.150, 24.930 and 28.200 MHz. Each sends its call sign in Morse, then tones at falling power. Useful to see which paths are open.
- **2 m:** CW is used for weak-signal contacts near the bottom of the band, 144.0–144.1 MHz.

## What you need

- **For shortwave:** an RTL-SDR with direct sampling (up to about 14 MHz) or an upconverter, or a HackRF, and a wire antenna of 10–20 m outdoors.
- **For VHF/UHF:** any RTL-SDR and an antenna for that band.
- No special sample rate is needed.

## What you will see in RustSDR

Start Morse/CW on the Decode tab. It switches the selected receiver to CW. Tune so the tone sits in the middle of the narrow filter. Decoded text appears in a panel at the bottom, with an estimate of the speed in words per minute.

## Scan

There is no scan for CW. The [Skimmer](skimmer.md) lists every CW station in a band segment at once. The 📶 Band monitor can show where signals are on a band, and HF band hopping on a schedule is planned.

## Nothing decodes?

- Tune carefully. The tone must sit in the middle of the filter; a few hundred Hz off and the decoder sees nothing.
- Pick one signal. If two stations share the filter, the text becomes mixed.
- Hand-sent Morse with uneven timing decodes worse than machine-sent Morse. Try a beacon first.
- Very fast contest Morse (above about 35 words per minute) is harder. Slower signals decode best.
- On an RTL-SDR, check direct sampling or the converter setting for shortwave.
- Lower the gain if the waterfall shows strong stations repeated across the band.

## Legal and privacy

Amateur Morse and beacons are open signals. Listening is fine. Morse from ships, military or other services may not be meant for you; in Denmark and the rest of the EU do not share or use such content. This is not legal advice.

## Links

- [ITU-R M.1677](https://www.itu.int/rec/R-REC-M.1677): the international Morse code.
- [IARU Region 1 band plans](https://www.iaru-r1.org/on-the-air/band-plans/): where CW is used on the amateur bands.
- [Wikipedia: Morse code](https://en.wikipedia.org/wiki/Morse_code)
- [Signal Identification Wiki: Morse Code (CW)](https://www.sigidwiki.com/wiki/Morse_Code_%28CW%29)
