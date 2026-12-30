# Utility meters (Wireless M-Bus)

Many water, heat, gas and electricity meters report their readings by radio, and RustSDR lists the meters it hears.

## What it is

Wireless M-Bus is a European standard (EN 13757-4) for meters that send readings by radio, so nobody has to visit the house to read them. A meter sends a short frame now and then, from every few seconds to every 15 minutes. The frame says who made the meter, its number and type, and usually its readings: volume of water, heat energy, flow and return temperatures, and so on. The Open Metering System (OMS) group adds rules on top of the standard. Many modern meters encrypt their readings, so that only the utility can read them.

## Where and when to hear it

- **868.95 MHz, modes T1 and C1:** most meters that send on their own.
- **868.30 MHz, mode S1:** meters in the older S mode.
- **169.4 MHz, mode N:** gas and water meters in Italy, France and elsewhere, on 12.5 kHz channels: 169.40625, 169.41875, 169.45625 and 169.46875 MHz at 4.8 kbit/s (shown as "N"), and 169.43125 and 169.44375 MHz at 2.4 kbit/s (shown as "F2", the same radio). Tune to the channel itself. The fast 4-level channel g on 169.4375 MHz (19.2 kbit/s, 50 kHz wide) is decoded too and shown as "N" with channel g.

Radio-read water and heat meters are common in Denmark, so in many streets you will hear some. Meters in basements and in the walls of apartment blocks can be weak.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An antenna for 868 MHz.** A quarter-wave whip is about 8.6 cm. Indoors is fine for meters in your own building.

## What you will see in RustSDR

Each meter appears in the device table with its maker (a three-letter code), meter number, type (water, heat, gas, electricity, heat cost allocator…) and how often it was heard. When a meter does not encrypt, its readings are shown: volume, energy, power, flow and temperatures. Encrypted meters are only listed, with no readings, until you enter your own meter's key: click **Key** on its row, or use Decryption keys.

## Scan

*🔍 Scan bands* on the card listens 13 s on each band in its list (bands close together at once) and lists those where something was decoded; click one to start the decoder there. The radio is busy until it is done. Without a scan, start with 868.95 MHz.

## Nothing decodes?

- Wait up to 15 minutes. Some meters send rarely.
- Try both frequencies: T1/C1 meters on 868.95 MHz, S1 meters on 868.30 MHz.
- Move the antenna closer to the meters, for example near the meter cupboard.
- Lower the gain if other 868 MHz devices nearby are very strong.
- Correct the frequency error (ppm).
- If a meter is listed with no readings, it is encrypted. That is normal.

## Legal and privacy

Receiving the 868 MHz band is generally allowed in Denmark and the rest of the EU. Meter readings say a lot about a household, such as when people are home. Your own meter is yours to look at; other people's readings are not yours to share or use. RustSDR decrypts a meter only with the key you enter for it. This is not legal advice.

## Links

- [OMS Group](https://oms-group.org/): the Open Metering System specifications.
- [CEPT ERC Recommendation 70-03](https://docdb.cept.org/document/845): European short-range device rules for 868 MHz.
- [Wikipedia: Meter-Bus](https://en.wikipedia.org/wiki/Meter-Bus)
