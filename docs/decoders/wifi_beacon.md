# Wi-Fi beacons

Every Wi-Fi access point announces its network about ten times a second, and RustSDR lists the networks around from those announcements without showing the access points' addresses.

## What it is

A Wi-Fi access point sends a short "beacon" frame every 102.4 ms with the network's name (SSID), the channel it is on and what it supports, so that phones and laptops can find it. On 2.4 GHz most access points still send their beacons with the oldest radio Wi-Fi has, 802.11b: 1 Mbit/s, each bit spread over 11 chips (the Barker code) at 11 Mchip/s, about 22 MHz wide. That is what this decoder reads.

Newer Wi-Fi frames (802.11g/n/ac/ax) use OFDM and are not decoded. A network whose access point has the 802.11b rates turned off sends its beacons in OFDM too, so it is not listed. Hidden networks appear as "(hidden)".

## Where and when to hear it

- **Channel 1, 2412 MHz**
- **Channel 6, 2437 MHz**
- **Channel 11, 2462 MHz**

Most networks use one of these three; channels 2–5, 7–10, 12 and 13 (2417–2472 MHz in 5 MHz steps) work too. Each access point sends on its own channel only. Wherever there are buildings there are beacons.

## What you need

- **A HackRF**, or any radio that runs at 11 MS/s or more. 20 MS/s is best: the signal is 22 MHz wide. An RTL-SDR is too slow.
- **A 2.4 GHz antenna.** A quarter-wave whip is about 3 cm; a Wi-Fi antenna works well.

## What you will see in RustSDR

Each network appears in the device table with its name and its access point as a number ("access point #3"), and each beacon with the channel the access point states and the signal level in dBFS. The access point's address (BSSID) is never shown or stored: the numbers start again with each session, as for the other packet decoders.

## Nothing decodes?

- Use 20 MS/s if the radio has it.
- Lower the gain: an access point in the same room easily overloads the radio.
- Try another channel; an access point that sends only OFDM does not appear on any.

## Legal and privacy

Receiving beacons is generally allowed; they are broadcast for anyone to pick up, and the networks' traffic is not decoded. RustSDR hides the access points' addresses. This is not legal advice.

## Links

- [Wikipedia: IEEE 802.11b-1999](https://en.wikipedia.org/wiki/IEEE_802.11b-1999)
- [Wikipedia: Beacon frame](https://en.wikipedia.org/wiki/Beacon_frame)
