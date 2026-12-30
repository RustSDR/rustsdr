# Z-Wave Long Range

Z-Wave Long Range (LR) is the long-reach version of Z-Wave for North America, and RustSDR shows the frames its devices send.

## What it is

Z-Wave LR lets a sensor or lock talk straight to the home's controller from up to a kilometre or more away, without hopping through other devices. It uses a different radio from classic Z-Wave: 100 kbit/s spread over 800 kchip/s (O-QPSK with direct-sequence spreading, like Zigbee), which makes weak signals easier to pick out. A network can have up to 4000 nodes, so node numbers have 12 bits. Each frame says how strongly it was sent and how much noise the sender hears, so the controller can turn the power down.

## Where and when to hear it

- **912 MHz** (channel A) and **920 MHz** (channel B), North America. A network uses one of them at a time.

Devices send when used or when they report. Classic Z-Wave (908.4 / 916 MHz) is a separate decoder.

## What you need

- **Any RTL-SDR or HackRF** at 1.6 MS/s or more.
- **An antenna for 915 MHz.** A quarter-wave whip is about 8.2 cm.

## What you will see in RustSDR

Each device appears in the device table with its network (HomeID) and node number, and each frame with its destination, sequence number, the transmit power it states and, for acknowledgements, the signal strength the frame it confirms was heard at. When a frame is not encrypted the command is shown as for classic Z-Wave (switch, sensor level, battery…). LR frames are not decrypted, even with a network key entered for classic Z-Wave: encrypted frames are shown as such.

## Nothing decodes?

- Try the other channel: 912 or 920 MHz.
- Correct the frequency error (ppm); the receiver pulls in a few tens of kHz.
- Your devices may use classic Z-Wave: try the Z-Wave decoder on 908.4 MHz.

## Legal and privacy

Receiving this band is generally allowed. What devices send is private; RustSDR does not decrypt Z-Wave LR. This is not legal advice.

## Links

- [Z-Wave Alliance](https://z-wavealliance.org/)
- [Wikipedia: Z-Wave](https://en.wikipedia.org/wiki/Z-Wave)
