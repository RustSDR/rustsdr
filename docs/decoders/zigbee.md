# Zigbee (IEEE 802.15.4)

Zigbee is a low-power radio network for smart lights, switches and sensors, and RustSDR shows its traffic, most of it as encrypted.

## What it is

Zigbee connects smart-home devices to a hub or bridge. Many smart bulbs, wireless switches, motion and door sensors and some smart plugs use it. Its radio layer is IEEE 802.15.4, a low-power standard in the 2.4 GHz band. On top of that, Zigbee adds a network layer where devices pass messages on for each other, and an application layer with "clusters" for common functions: on/off, dimming, temperature and so on. Each network has a PAN ID, and each device a short 16-bit address and a long 64-bit one. Most Zigbee traffic is encrypted at the network layer.

## Where and when to hear it

Zigbee uses 16 channels, numbered 11 to 26, from 2405 to 2480 MHz in 5 MHz steps:

- **Channel 11, 2405 MHz:** a common default.
- **Channel 15, 2425 MHz** and **channel 20, 2450 MHz:** between busy Wi-Fi channels.
- **Channel 25, 2475 MHz** and **channel 26, 2480 MHz:** above Wi-Fi channel 11.

A network stays on one channel. Devices send when used and report every so often. Range is tens of metres, extended by mains-powered devices that relay.

## What you need

- **A HackRF** (or another radio that reaches 2.4 GHz at 4 MS/s or more). An RTL-SDR cannot tune this high.
- **A 2.4 GHz antenna.** A Wi-Fi antenna works well.

## What you will see in RustSDR

Each frame shows the network (PAN ID), the short addresses of sender and receiver, and the frame type (beacon, data, acknowledgement, command). When the network layer is not encrypted, the cluster is shown too, for example on/off, level or temperature. Encrypted frames are marked as encrypted. Frames whose checksum fails are listed without content.

## Scan

There is no scan for Zigbee yet. Stepping through channels 11–26 is planned. For now, try the listed channels one by one.

## Nothing decodes?

- Find the right channel. Your hub's app often shows which one it uses.
- Check that the radio runs at 4 MS/s or more on 2.4 GHz. An RTL-SDR does not reach 2.4 GHz.
- Operate a device (switch a light) to make it send.
- Lower the gain or move away from a Wi-Fi router.
- If everything shows as encrypted, that is normal.

## Legal and privacy

Receiving 2.4 GHz is generally allowed in Denmark and the rest of the EU. What smart homes report is private. RustSDR never decrypts Zigbee traffic, and never shows the long (64-bit) device addresses: they become "device #N", numbered for this session only. This is not legal advice.

## Links

- [Connectivity Standards Alliance: Zigbee](https://csa-iot.org/all-solutions/zigbee/)
- [Wikipedia: IEEE 802.15.4](https://en.wikipedia.org/wiki/IEEE_802.15.4)
- [Wikipedia: Zigbee](https://en.wikipedia.org/wiki/Zigbee)
- [Signal Identification Wiki: Zigbee](https://www.sigidwiki.com/wiki/Zigbee)
