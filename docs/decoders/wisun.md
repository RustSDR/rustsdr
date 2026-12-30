# Wi-SUN smart meters and street lights

Wi-SUN is a mesh network for smart electricity meters, street lights and other utility devices, and RustSDR shows its traffic, which is encrypted.

## What it is

Wi-SUN FAN (Field Area Network) links a utility's meters and street lights to collectors on poles and walls, each device passing messages on for the others. Its radio is IEEE 802.15.4g SUN-FSK: two-tone FSK at 50, 100 or 150 kbit/s with frames of up to 2047 bytes, a check (CRC-16 or CRC-32) and optional whitening. Above it sits the IEEE 802.15.4 MAC, as in Zigbee, with Wi-SUN's own header that names the frame type: PAN advertisements and configurations (how a network announces itself), data, acknowledgements and EAPOL (how a device joins and gets its keys).

## Where and when to hear it

- **863–870 MHz in Europe**, on 100 or 200 kHz channels. A Wi-SUN network hops over all of them, so any channel hears each device now and then. The preset is 866.30 MHz; any other channel in the band works too.
- Networks announce themselves every few seconds to minutes; meters report a few times an hour.

## What you need

- **Any RTL-SDR or HackRF** at 0.6 MS/s or more.
- **An antenna for 868 MHz.** A quarter-wave whip is about 8.6 cm.

## What you will see in RustSDR

Each frame shows the network (PAN ID, when the frame carries it), the frame type, the rate and who sends to whom. Long (64-bit) addresses are never shown: each device gets a number that lasts only this session. Wi-SUN encrypts its data with keys the network hands out to its members, which no owner is given, so payloads are shown as encrypted. Plain IEEE 802.15.4g frames (not Wi-SUN) and Zigbee frames sent over SUN-FSK are shown as such. Frames whose check fails are listed without content. A frame is only taken after at least two preamble bytes and a header with its reserved bits clear: before, plain noise passed for a frame every minute or two, always failing its check. Frames with forward error correction (either code, interleaved or not) are decoded too, a few wrong bits put right, and show which code they used. A mode switch frame announces that the next frame comes in another mode; it is shown as *mode switch* with that mode (for example *FSK with FEC #2a, 100 ksym/s*). Under the device table, the **Network map** lists per network which devices exchange frames with each other over one radio hop and how many (broadcasts left out).

## Nothing decodes?

- Try another channel in 863–870 MHz, or wait: the network hops.
- Correct the frequency error (ppm).
- Not every country uses Wi-SUN for meters; many use Wireless M-Bus instead (see the meters decoder).

## Legal and privacy

Receiving 868 MHz is generally allowed in Denmark and the rest of the EU. What a meter reports is private; RustSDR does not decrypt Wi-SUN and never shows device addresses. This is not legal advice.

## Links

- [Wi-SUN Alliance](https://wi-sun.org/)
- [Wikipedia: IEEE 802.15.4 (SUN PHYs)](https://en.wikipedia.org/wiki/IEEE_802.15.4)
