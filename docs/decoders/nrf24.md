# nRF24 links (2.4 GHz)

The nRF24L01+ is a cheap 2.4 GHz radio chip used in hobby projects, home-made sensors and many wireless keyboards and mice. RustSDR receives its frames and shows which devices and channels are busy.

## What it is

The chip sends short bursts with a 3–5-byte address, a payload of up to 32 bytes and a checksum. Its usual mode is called Enhanced ShockBurst: the frame says how long the payload is. Older links use plain ShockBurst, where both sides agree on a fixed length. MySensors, an open home-automation project, builds its sensor network on this chip.

## Where and when to hear it

The chip has 126 channels, 1 MHz apart, from 2400 to 2525 MHz, and three speeds: 250 kbit/s, 1 Mbit/s and 2 Mbit/s. A link stays on one channel and speed.

- **Channel 76, 2476 MHz:** the default of MySensors (250 kbit/s) and of the RF24 Arduino library (1 Mbit/s).
- **Channel 2, 2402 MHz, 2 Mbit/s:** the chip's power-on default.

Sensors send when they have a reading; keyboards and mice send while used.

## What you need

- **A HackRF.** 2 Mbit/s needs 8 MS/s, 1 Mbit/s needs 4 MS/s.
- **Or an RTL-SDR behind a 2.4 GHz downconverter** (set its offset under Converter in the radio settings) for 250 kbit/s at 2 MS/s or more.
- **A 2.4 GHz antenna.** A Wi-Fi antenna works well.

## What you will see in RustSDR

Each device as "device #N", with its speed, address length, checksum type and channel. MySensors frames show the node, the sensor and the value (temperature, humidity, switch state, battery and so on). Other payloads are shown by their length only. Keyboards and mice (Logitech Unifying, Microsoft) are named by kind only. The card lists the channels where frames were heard. For old ShockBurst links, set their payload length on the card.

## Scan

*🔍 Scan bands* on the card steps the radio over all 126 nRF24 channels, 0 to 125 (2400–2525 MHz), 2 s on each: the card's own bands at their speeds, every other channel at the speed of the band picked on the card. It lists the channels where frames were heard; click one to tune there. It only receives, and takes about four and a half minutes; the radio is busy until it is done. A HackRF runs it at 8 MS/s, so every speed decodes; a slower radio hears 250 kbit/s. Each device found while the decoder runs shows its channel too.

## Nothing decodes?

- Try the other speed: a link at 250 kbit/s is not heard with the 1 Mbit/s choice.
- Check the sample rate: 8 MS/s for 2 Mbit/s.
- Make the device send (press a key, wait for a sensor report).
- Lower the gain or move away from a Wi-Fi router.

## Legal and privacy

Receiving 2.4 GHz is generally allowed in Denmark and the rest of the EU. The address of a device identifies it like a MAC address, so RustSDR never shows it: it becomes "device #N", numbered for this session only. Payloads are not shown, and keystrokes or mouse movements are never shown or kept. This is not legal advice.

## Links

- [Wikipedia: nRF24 series](https://en.wikipedia.org/wiki/NRF24_series)
- [MySensors serial API](https://www.mysensors.org/download/serial_api_20)
