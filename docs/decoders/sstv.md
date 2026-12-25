# Pictures (SSTV, weather fax)

Slow-scan TV and radiofax send still pictures as sound, and RustSDR draws them line by line.

## What it is

**Slow-scan television (SSTV)** lets radio amateurs send pictures over a normal voice channel. Each picture takes from about half a minute to a few minutes. Brightness and colour become audio tones. A short code at the start (the VIS code) says which of the many SSTV modes follows. The International Space Station sometimes sends SSTV pictures during special events.

**Radiofax (weather fax)** is older and slower. Weather services send weather maps and forecasts to ships as black-and-white pictures, one line at a time. The German weather service (DWD) still does this from Pinneberg near Hamburg.

RustSDR decodes Robot 36/72, Martin M1/M2, Scottie S1/S2/DX, PD 50/90/120/180 and Wraase SC2-180, and weather fax at 120 lines per minute.

## Where and when to hear it

- **SSTV 20 m, 14.230 and 14.233 MHz** (USB): the busiest, daytime, mostly at weekends.
- **SSTV 40 m, 7.171 MHz** (USB): afternoons and evenings across Europe.
- **SSTV 80 m, 3.735 MHz** (USB): evenings and nights, nearby countries.
- **SSTV 2 m:** 144.500 MHz (USB) and local FM on 145.500 MHz.
- **ISS, 145.800 MHz** (FM): only during announced SSTV events, and only while it is above your horizon. RustSDR's map shows the station and its next passes.
- **DWD weather fax:** 3.855 MHz (best at night), 7.880 MHz (day and night) and 13.8825 MHz (daytime). The buttons tune 1.9 kHz below the carrier, in USB. Pinneberg is only a few hundred kilometres from Denmark.

## What you need

- **For shortwave:** an RTL-SDR with direct sampling (up to about 14 MHz) or an upconverter, or a HackRF; and a wire antenna of 10–20 m outdoors.
- **For 2 m and the ISS:** any RTL-SDR. A simple vertical antenna works; for the ISS an outdoor antenna with a clear view of the sky is best.
- No special sample rate is needed.

## What you will see in RustSDR

When a picture starts, it appears and grows line by line, with its mode and size. Finished pictures stay in a list, and you can save each one as a PNG in Pictures/RustSDR in your home folder.

## Scan

*🔍 Scan bands* on the card hops round the bands in its list, 120 s on each, until you stop it, and lists what was decoded on each band in the latest round; click one to start the decoder there. Only the dial changes: nothing is sent. The radio is busy meanwhile. For the ISS, use the map's next passes instead.

## Nothing decodes?

- Wait for the start: SSTV needs the opening code, and fax needs its start tone. A picture you join halfway is not shown.
- Use USB on shortwave and 2 m SSB, and FM on 145.500 and 145.800 MHz.
- A slanted picture means a frequency or clock error in the radio. Calibrate the radio.
- On an RTL-SDR, check direct sampling or the converter setting for shortwave.
- Check that the ISS has an SSTV event running and is actually overhead.
- Lower the gain if the picture is full of noise bars from overload.

## Legal and privacy

Amateur SSTV and weather fax for ships are open broadcasts. Listening is fine. Transmitting SSTV needs an amateur radio licence. This is not legal advice.

## Links

- [ARISS](https://www.ariss.org/): amateur radio on the ISS, including SSTV event announcements.
- [DWD broadcasts for shipping](https://www.dwd.de/EN/specialusers/shipping/broadcast_en/_node.html): the radiofax schedule.
- [Wikipedia: Slow-scan television](https://en.wikipedia.org/wiki/Slow-scan_television)
- [Wikipedia: Radiofax](https://en.wikipedia.org/wiki/Radiofax)
- [Signal Identification Wiki: Slow-Scan Television (SSTV)](https://www.sigidwiki.com/wiki/Slow-Scan_Television_%28SSTV%29)
- [Signal Identification Wiki: WEFAX](https://www.sigidwiki.com/wiki/WEFAX)
