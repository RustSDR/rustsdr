# Iridium satellites (ring alerts)

The 66 Iridium satellites call phones on 1626.27 MHz with "ring alerts", and RustSDR shows which satellite and spot beam sent each one, with the satellite's position and the beam's centre on the map.

## What it is

Iridium is a network of low satellites (780 km up) for satellite phones and pagers. Each satellite lights the ground with 48 spot beams. Every 90 ms it sends a ring alert into one of its beams on a fixed channel, 1626.270833 MHz. A ring alert says which satellite and beam sent it, gives a position, and lists the phones that have a call waiting. The position alternates between the satellite's own position and the point where the beam's centre meets the ground.

The bursts are short (3–18 ms), 25,000 symbols a second, DQPSK. A satellite moves fast, so the frequency shifts by up to ±36 kHz over a pass.

RustSDR decodes the satellite number (Iridium's internal number, not the name in the satellite catalogue), the beam, the position and how many phones were paged. The identities of the paged phones are temporary subscriber numbers: RustSDR drops them and never shows or saves them.

## Where and when to hear it

- **1626.270833 MHz:** the ring alert channel, the same everywhere in the world.

Several satellites are above the horizon at any time, so with a view of the sky ring alerts come all the time, day and night.

## What you need

- **An RTL-SDR** (it reaches 1.7 GHz) or a HackRF.
- **An L-band antenna with a view of the sky.** An active GPS patch antenna fed by the RTL-SDR's bias-tee, or an Inmarsat patch, works; a short whip works only outdoors. A window facing the sky helps a lot.
- **Correct frequency** is not critical: the decoder looks ±60 kHz around the channel.

## What you will see in RustSDR

One line per ring alert: satellite, beam, the position (a satellite's with its height, or a beam centre's on the ground) and how many phones it paged. **Show on the map** puts the satellites (white) and the beam centres (grey) on the map; watching for a minute shows the satellites moving and their beams sweeping across Europe. Positions are rough: the conversion uses a round Earth (up to 0.2° off in latitude).

Each ring alert also carries its measured carrier frequency and time, and the 🎯 Position tab's *Satellite Doppler* section uses them to find your position from the Iridium passes (download the Iridium orbits there).

## Scan

No scan is needed: there is one ring alert channel.

## Nothing decodes?

- Look for short bursts in the waterfall within ±40 kHz of 1626.27 MHz. No bursts: improve the antenna's view of the sky, switch on the bias-tee for an active antenna, raise the gain.
- Bursts but no decodes: lower the gain if the bursts look smeared, or move the antenna away from the computer.
- Use a sample rate of at least 250 kHz around the channel (the decoder asks for 125 kHz or more).

## Legal and privacy

Listening to Iridium's broadcast channels is generally allowed in Denmark and the rest of the EU, but what you hear is meant for subscribers: the phones' identities are not decoded at all, and calls and messages are not decoded. A beam position is where a beam points, not where any user is. Never transmit on these frequencies. This is not legal advice.

## Links

- [Wikipedia: Iridium satellite constellation](https://en.wikipedia.org/wiki/Iridium_satellite_constellation)
- [gr-iridium](https://github.com/muccc/gr-iridium) and [iridium-toolkit](https://github.com/muccc/iridium-toolkit): the open-source receiver and parser the frame layout comes from.
