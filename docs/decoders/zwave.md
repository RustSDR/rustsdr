# Z-Wave smart home

Z-Wave is a radio network for smart-home devices such as switches, plugs, sensors and locks, and RustSDR shows the frames they send.

## What it is

Z-Wave connects devices in a home to a central controller (a hub). A light switch reports that it was pressed, a door sensor that a door opened, a thermostat its temperature. Each home network has its own number, the home ID, and each device in it has a node number. Devices pass messages on for each other, so a frame may travel through other devices (repeaters) on its way. Z-Wave appeared in the early 2000s; its radio layer is published by the ITU as G.9959. Newer devices can protect their commands with encryption (Security S0 and S2).

## Where and when to hear it

In Europe Z-Wave uses the 868 MHz short-range band:

- **868.40 MHz:** 9.6 and 40 kbit/s. Almost every Z-Wave device in Europe.
- **869.85 MHz:** 100 kbit/s. Newer devices and controllers.
- **908.40 and 916.00 MHz:** the North American frequencies.

Z-Wave is common in smart homes, and you may hear your own and your neighbours' networks. Devices send when they are used, and sensors report every few minutes. Switching a light is a quick test.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An antenna for 868 MHz.** A quarter-wave whip is about 8.6 cm. The small dongle antenna is enough inside the house.

## What you will see in RustSDR

Each network (home ID) and node appears in the device table with the frame type (singlecast, multicast, acknowledgement, routed), the route through repeaters, and the command when it can be read: switch on or off, dim level, battery level, sensor and meter reports. Commands protected by Security S0 or S2 are shown as encrypted; with your own network's keys (click **Key** on the row, or Decryption keys) they are read too. Frames whose check fails are listed without content.

## Scan

*🔍 Scan bands* on the card listens 11 s on each band in its list (bands close together at once) and lists those where something was decoded; click one to start the decoder there. The radio is busy until it is done.

## Nothing decodes?

- Operate a device: switch a light or open a door with a sensor on it.
- Pick the right frequency: most devices use 868.40 MHz; some newer ones 869.85 MHz.
- Lower the gain. Devices in the same room are very strong.
- Correct the frequency error (ppm) if frames are seen but fail their check.
- Long Range Z-Wave (912 / 920 MHz) has its own decoder: [Z-Wave Long Range](zwave_lr.md).

## Legal and privacy

Receiving the 868 MHz band is generally allowed in Denmark and the rest of the EU. What other people's homes report (doors opening, people moving, locks) is private. Do not share or use it. RustSDR decrypts secured commands only with keys you enter for your own network; others it only shows as encrypted. This is not legal advice.

## Links

- [ITU-T G.9959](https://www.itu.int/rec/T-REC-G.9959): the Z-Wave radio and frame format.
- [Z-Wave Alliance](https://z-wavealliance.org/)
- [CEPT ERC Recommendation 70-03](https://docdb.cept.org/document/845): European short-range device rules for 868 MHz.
- [Wikipedia: Z-Wave](https://en.wikipedia.org/wiki/Z-Wave)
