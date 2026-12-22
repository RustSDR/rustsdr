# ANT+ sports sensors

ANT+ is the 2.4 GHz radio that heart-rate straps, bike speed and cadence sensors, power meters and some temperature sensors use to talk to sports watches and bike computers. RustSDR shows what they send.

## What it is

ANT is a low-power radio protocol for small sensors. ANT+ is its public network: devices of one kind (a heart-rate strap, a speed sensor) send the same published "data pages", so any watch can read them. Each sensor sends a short burst a few times a second with its device number, its type and one 8-byte data page.

## Where and when to hear it

All ANT+ sensors use **2457 MHz**. They send only while worn or moving: put on the strap or spin the wheel.

## What you need

- **A HackRF** (or another radio that reaches 2.4 GHz at 4 MS/s or more). An RTL-SDR cannot tune this high on its own.
- **A 2.4 GHz antenna.** A Wi-Fi antenna works well.

## What you will see in RustSDR

Each sensor as "device #N" with its kind and its values: heart rate and beat count, cadence, wheel revolutions per minute, power and temperature. Speeds and cadences appear from the second message of a sensor. Other ANT devices show their device type, page number and the page in hex.

## Nothing decodes?

- Wear or move the sensor: most stop sending when idle.
- Check that the radio runs at 4 MS/s or more on 2457 MHz.
- Lower the gain or move away from a Wi-Fi router.

## Legal and privacy

Receiving 2.4 GHz is generally allowed in Denmark and the rest of the EU. Heart rate is health data: it is shown only next to "device #N", never with the sensor's own device number, which is numbered for this session only. Pages that carry a serial number are never shown. This is not legal advice.

## Links

- [Wikipedia: ANT (network)](https://en.wikipedia.org/wiki/ANT_(network))
