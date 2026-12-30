# Analog TV and FPV video

Some video is still sent the old analog way, mainly from drone cameras and by radio amateurs, and RustSDR shows the picture.

## What it is

Analog television sends a picture as a signal that traces it line by line, with short sync pulses that mark where each line and each picture starts. Colour is added on top, using the PAL or NTSC system. Broadcast TV in Europe stopped using analog long ago, but the technique lives on:

- **FPV drones** ("first-person view") send live video from a small camera to the pilot's goggles. Many cheap analog FPV systems use FM video around 5.8 GHz.
- **Amateur TV (ATV):** radio amateurs send live video, mostly FM on 23 cm (1.2–1.3 GHz) and sometimes AM on 70 cm.

RustSDR finds PAL or NTSC, and colour or black-and-white, by itself. A SECAM picture shows in black and white.

## Where and when to hear it

- **FPV 5.8 GHz:** Raceband 1 (5658 MHz), Raceband 4 (5769 MHz), Raceband 8 (5917 MHz), band A1 (5865 MHz) and many more channels. Heard only while someone is flying nearby, typically within a few hundred metres.
- **Amateur TV:** 1255 MHz (FM) and 434.25 MHz (AM). Only when an amateur is transmitting; some areas have ATV repeaters.

## What you need

- **For a sharp colour picture:** a HackRF at 10–20 MS/s. FM video is 10–20 MHz wide.
- **For 5.8 GHz:** a HackRF; an RTL-SDR cannot tune this high. A 5.8 GHz antenna (from FPV gear) helps a lot.
- **With an RTL-SDR:** only a blurry black-and-white picture of AM signals, such as 434.25 MHz, because 2.4 MS/s is too narrow for full video.
- Line of sight to the transmitter.

## What you will see in RustSDR

The moving picture, up to 10 frames per second, with the format it found. If the signal carries an FM sound subcarrier, you hear it. Weak pictures are helped by keeping lines from the previous frame where sync is missing. You can save the current picture as a PNG in Pictures/RustSDR in your home folder, or press *Record video* to save every picture as a PNG in a new folder under Movies/RustSDR.

Settings on the card: the sound carrier (off, 5.5, 6.0 or 6.5 MHz; it needs a sample rate above twice that), noise reduction (each pixel averaged over 1–4 pictures), de-emphasis (off for most FPV cameras) and FM deviation (5 MHz suits most FPV cameras).

## Scan

**Available now:** *Scan FPV channels* on this card sweeps the 5.8 GHz bands R, A, B, E, F and L and the 1.2/1.3 GHz channels once, and marks each busy channel as analog or digital. It listens to each step for one video field (20 ms), so an analog channel is recognised whatever part of the picture is on air. Click a channel to watch it. 5.8 GHz needs a HackRF.

## Nothing decodes?

- Tune exactly onto the signal. FM drone video looks like a wide, flat block about 10–20 MHz wide.
- Use the right modulation: FM for FPV and 23 cm ATV, AM for 70 cm ATV.
- Raise the sample rate to 10–20 MS/s on a HackRF.
- If the scan marks a channel as digital, it is a digital video link (such as OFDM), which this decoder does not show.
- Lower the gain if the picture tears or rolls with a strong nearby transmitter.

## Legal and privacy

Receiving analog video is generally allowed in Denmark and the rest of the EU. FPV pictures can show people and private property; do not share or use them. RustSDR only receives and never interferes with a drone's link. Amateur TV is open by rule. This is not legal advice.

## Links

- [ITU-R BT.1700](https://www.itu.int/rec/R-REC-BT.1700): analog composite video (PAL and NTSC).
- [ITU-R BT.470](https://www.itu.int/rec/R-REC-BT.470): conventional television systems, including SECAM colour.
- [Wikipedia: First-person view (remote control)](https://en.wikipedia.org/wiki/First-person_view_%28remote_control%29)
- [Wikipedia: Amateur television](https://en.wikipedia.org/wiki/Amateur_television)
- [Signal Identification Wiki: PAL Broadcast](https://www.sigidwiki.com/wiki/PAL_Broadcast)
