# Zigbee on 868 and 915 MHz

Some Zigbee and other IEEE 802.15.4 devices use the original sub-GHz radio instead of 2.4 GHz, and RustSDR shows who talks to whom on it.

## What it is

The first IEEE 802.15.4 standard had, next to the 2.4 GHz radio, a slower BPSK radio below 1 GHz: one channel at 868.3 MHz in Europe at 20 kbit/s, and ten channels from 906 to 924 MHz in North America at 40 kbit/s. Each bit is spread over 15 chips, which makes it robust. The frames above the radio are the same as on 2.4 GHz: the IEEE 802.15.4 MAC (network, short and long addresses) and, for Zigbee, its network and application headers.

## Where and when to hear it

- **868.3 MHz** (channel 0), Europe: 300 kchip/s, 20 kbit/s.
- **906–924 MHz** (channels 1–10, 2 MHz apart), North America: 600 kchip/s, 40 kbit/s.

Both rates are decoded at once wherever the decoder is placed. Most Zigbee products today use 2.4 GHz; the sub-GHz radio is found in older or industrial devices and meters. Devices send when used or when they report.

## What you need

- **Any RTL-SDR or HackRF** at 2.4 MS/s or more.
- **An antenna for 868 or 915 MHz.** A quarter-wave whip is about 8.6 cm (868 MHz) or 8.2 cm (915 MHz).

## What you will see in RustSDR

Each device appears in the device table with its network (PAN ID), short address and, when not encrypted, the Zigbee cluster (on/off, level, temperature…), and the rate it was heard at. Most Zigbee traffic is encrypted and shown as such. Long (64-bit) addresses are never shown: each device gets a number that lasts only this session. Frames whose check fails are not listed, as each rate's receiver now and then locks on to the other rate's frames. Under the device table, the **Network map** lists per network which devices exchange frames with each other over one radio hop and how many (broadcasts left out).

## Nothing decodes?

- Correct the frequency error (ppm); the receiver pulls in a few tens of kHz.
- In North America, try the other channels from 906 to 924 MHz.
- Your devices may use 2.4 GHz instead: try the Zigbee (2.4 GHz) decoder.

## Legal and privacy

Receiving these bands is generally allowed. What devices send is private; RustSDR does not decrypt Zigbee and never shows long device addresses. This is not legal advice.

## Links

- [Wikipedia: IEEE 802.15.4](https://en.wikipedia.org/wiki/IEEE_802.15.4)
- [Wikipedia: Zigbee](https://en.wikipedia.org/wiki/Zigbee)
