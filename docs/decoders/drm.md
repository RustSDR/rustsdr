# DRM (Digital Radio Mondiale, shortwave)

DRM is digital radio for shortwave and medium wave, and RustSDR plays it and shows what the station sends about itself.

## What it is

Digital Radio Mondiale was designed from the late 1990s by broadcasters and manufacturers as a digital replacement for AM broadcasting below 30 MHz. It fits into the same channels as AM: usually 10 kHz wide on shortwave, sometimes 4.5, 5, 9, 18 or 20 kHz. The signal is OFDM: many small carriers side by side, so it looks like a flat block on the waterfall rather than a carrier with sidebands. To cope with fading and echoes from the ionosphere, DRM has four **robustness modes**, A to D. Mode A is for ground wave and local medium wave. Mode B is the common shortwave mode. Modes C and D are for long, difficult paths and carry less data. Audio is AAC or HE-AAC, and newer stations use **xHE-AAC**. Each station also sends its name, country, language and a short list of services. DRM is an ETSI standard. Do not confuse it with DMR, the two-way radio voice system.

## Where and when to hear it

DRM is rare in Europe, and there is no DRM station in Denmark. You hear international broadcasters on shortwave, aimed at Europe for an hour or two at a time. Stations such as Radio Romania International and All India Radio have sent DRM towards Europe, and India runs many DRM transmitters at home. Schedules change twice a year, at the end of March and the end of October, so check a current DRM schedule before you listen.

RustSDR offers these frequencies as examples:

- **3.965 MHz:** a real DRM frequency in the 49 m band, and the demo radio's DRM station.
- **5.790 MHz** and **6.005 MHz:** DRM in the 49 m band.
- **9.670 MHz:** DRM in the 31 m band.
- **15.110 MHz:** DRM in the 19 m band.

Lower frequencies (49 m) work best in the evening and at night. Higher ones (19 m) work best in daytime.

## What you need

- **Reception below 30 MHz.** A plain RTL-SDR needs its direct-sampling mode (Settings › Device) or an upconverter. The RTL-SDR Blog V4 has an upconverter built in. A HackRF reaches down to 1 MHz, so it covers the shortwave bands.
- **A shortwave antenna.** A long wire outdoors, 10 m or more, or an active loop. The dongle's small antenna does not work here.
- **A strong, steady signal.** DRM needs a much cleaner signal than AM. Below about 15 dB SNR the audio breaks up.
- **The desktop app** for sound. The audio decoder is not available in the web version.

## What you will see in RustSDR

The Table tab shows a status line. While searching it says "Searching for a DRM signal…". Once locked it shows the robustness mode, the bandwidth in kHz, the SNR and the MER (both in dB). Below that come the station label, its country and language, and the list of services with their codec. Click a service to play it; otherwise the first audio service plays. If the station sends a text message with the audio (often the programme name, news headlines or the song playing), it appears below the service list and changes when the station sends a new one. A live constellation shows the received data points: tight dots mean a clean signal.

RustSDR plays AAC, HE-AAC and xHE-AAC audio (xHE-AAC through the libxaac decoder). It has played an xHE-AAC recording of FM Gold from start to end. The old CELP and HVXC speech codecs are not supported either. DRM+ (the VHF version, 100 kHz wide) is not supported.

The decoder has been tested on recordings of real broadcasts in modes A, B and C: it shows the station and plays the audio. A station that uses hierarchical modulation is not decoded; this is rare.

## Scan

There is no DRM scan. Pick one of the example frequencies, or tune to a frequency from a current schedule.

## Nothing decodes?

- Check the schedule. Most DRM broadcasts to Europe last only an hour or two, at fixed times.
- On an RTL-SDR, turn on direct sampling (or set the upconverter offset).
- Look at the waterfall: a DRM signal is a flat, even block about 10 kHz wide. Put the receiver in its middle.
- If it locks but there is no sound, look at the service list: a data service, or a CELP/HVXC one, is shown but not played.
- If the SNR stays below about 15 dB, improve the antenna or move it away from household noise.
- Lower the gain if strong broadcast stations overload the radio.
- Correct the frequency error (ppm) if the lock comes and goes.

## Legal and privacy

DRM is public broadcasting, meant for everyone. Listening is allowed in Denmark and the rest of the EU. This is not legal advice.

## Links

- [DRM Consortium](https://www.drm.org/): the organisation behind the standard, with news and schedules.
- [ETSI ES 201 980](https://www.etsi.org/deliver/etsi_es/201900_201999/201980/04.01.02_60/es_201980v040102p.pdf): the DRM system specification.
- [Wikipedia: Digital Radio Mondiale](https://en.wikipedia.org/wiki/Digital_Radio_Mondiale)
- [Signal Identification Wiki: Digital Radio Mondiale (DRM)](https://www.sigidwiki.com/wiki/Digital_Radio_Mondiale_%28DRM%29)
