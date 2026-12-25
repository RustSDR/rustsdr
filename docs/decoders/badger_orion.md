# Badger ORION water meters (915 MHz)

Badger Meter ORION Endpoint water meters in North America report their reading by radio. RustSDR reads the newer, fast kind.

## What it is

An ORION Endpoint sits on a water meter and sends the reading so the utility can read it from a passing car or a fixed network. This decoder reads the GIF2020 kind: 2-FSK at 200 kbit/s, too fast for the 433 / 868 MHz decoder. Each frame carries the meter number, a leak flag, the reading and the reading at the start of the day, with a CRC. The older, slower ORION meters (GIF2006B and GIF2014W) are read by the [433 / 868 MHz devices](ism.md) decoder.

## Where and when to hear it

ORION Endpoints are used in North America, in the 902–928 MHz band. A meter hops over **50 channels 400 kHz apart, from 904.56 to 924.56 MHz**, and moves to a new one every 150 seconds. The card offers the lowest, middle and highest channel. One channel hears a given meter only now and then, so leave it running.

The demo radio has a meter that stays on 904.56 MHz and reports every 6 seconds.

## What you need

- **A radio at 1.6 MS/s or more** that reaches 915 MHz. Any RTL-SDR or a HackRF works.
- **An antenna for about 915 MHz.** A quarter-wave whip is about 8 cm.

## What you will see in RustSDR

Each meter with its number, its model (worked out from the number's range), the reading in gallons, the day's starting reading in gallons when the meter sends it, and whether it reports a leak. Meters also go to Home Assistant over MQTT when that is on.

## Nothing decodes?

- Wait: a meter is on any one channel only part of the time.
- Try another of the channels.
- Check that the radio runs at 1.6 MS/s or more.
- Lower the gain if a strong signal nearby overloads the radio.

## Legal and privacy

Receiving 902–928 MHz is generally allowed. A meter's reading tells when a home uses water, so treat it as private and do not use it to watch other people. This is not legal advice.

## Links

- [Badger Meter: ORION Endpoints](https://www.badgermeter.com/)
