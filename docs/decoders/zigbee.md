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

Each frame shows the network (PAN ID), the short addresses of sender and receiver, and the frame type (beacon, data, acknowledgement, command). When the network layer is not encrypted, the cluster is shown too, for example on/off, level or temperature. Encrypted frames are marked as encrypted. Frames whose checksum fails are listed without content. Under the device table, the **Network map** lists per network which devices exchange frames with each other over one radio hop and how many (broadcasts left out).

## Thread

Thread is the other IEEE 802.15.4 network in homes: Matter-over-Thread lights, plugs and sensors, Apple, Google and Amazon hubs as border routers, tado° X, Nanoleaf, Eve and others. It shares Zigbee's radio and channels, and this decoder shows both.

- **Without a key:** each Thread frame shows "Thread", the network (PAN ID), the key index, the frame type and the sender: a short address, or "device #N" for a long one. Everything else is encrypted.
- **With your network key:** enter the Thread network key of your own network with **Key** on a Thread row, or under **Decryption keys › Thread network** (32 hex digits, or the whole active dataset in hex). An OpenThread border router, such as Home Assistant's OpenThread Border Router add-on, prints it with `ot-ctl networkkey`. RustSDR then shows what the frames carry: MLE messages (advertisements, parent and child requests, how many routers there are and which is the leader) and the network's own management messages (CoAP, by their path such as `a/as`), plus the UDP ports of everything else.
- **Matter stays encrypted.** Matter messages (UDP port 5540) are encrypted again with keys made between each controller and device, not with the network key. RustSDR shows them as "Matter, encrypted session" and does not try further.
- **What it cannot open:** networks whose key you do not have. Apple, Google and Amazon border routers do not show the key; tado° X keeps it inside its Bridge X.

Long addresses and the IPv6 addresses made from them are never shown. The key is kept in the secrets file and used only for the decoding.

## Scan

*🔍 Scan bands* on the card listens 8 s on each band in its list and every other Zigbee channel, 11 to 26 (bands close together at once) and lists those where something was decoded; click one to start the decoder there. The radio is busy until it is done.

## Nothing decodes?

- Find the right channel. Your hub's app often shows which one it uses.
- Check that the radio runs at 4 MS/s or more on 2.4 GHz. An RTL-SDR does not reach 2.4 GHz.
- Operate a device (switch a light) to make it send.
- Lower the gain or move away from a Wi-Fi router.
- If everything shows as encrypted, that is normal.

## Legal and privacy

Receiving 2.4 GHz is generally allowed in Denmark and the rest of the EU. What smart homes report is private. RustSDR never decrypts Zigbee traffic, decrypts Thread only with the network key of your own network, and never shows the long (64-bit) device addresses: they become "device #N", numbered for this session only. This is not legal advice.

## Links

- [Connectivity Standards Alliance: Zigbee](https://csa-iot.org/all-solutions/zigbee/)
- [Wikipedia: IEEE 802.15.4](https://en.wikipedia.org/wiki/IEEE_802.15.4)
- [Wikipedia: Zigbee](https://en.wikipedia.org/wiki/Zigbee)
- [Thread Group: what Thread is](https://www.threadgroup.org/What-is-Thread)
- [OpenThread](https://openthread.io/)
- [Signal Identification Wiki: Zigbee](https://www.sigidwiki.com/wiki/Zigbee)
