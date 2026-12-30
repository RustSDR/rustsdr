# Sigfox sensors

Sigfox is a low-power network for sensors and trackers, and RustSDR shows the messages its devices send in Europe.

## What it is

A Sigfox device (a parcel tracker, a smoke or water alarm, a meter, a bin sensor) sends a few bytes at a time, a few times an hour or a day. Each message is an ultra-narrow signal of about 100 Hz at 100 bit/s, so it takes 1–2 seconds, and goes out up to three times on different frequencies anywhere in the 192 kHz band. Base stations kilometres away pick it up. The device's ID, a message counter and the payload are sent in the clear; many devices encrypt the payload itself, and a code (MAC) made with the device's secret key proves who sent it.

## Where and when to hear it

- **868.13 MHz** (868.034–868.226 MHz), zone RC1: Europe, the Middle East and Africa.

Other zones (902.2 MHz in the Americas, 920.8 MHz in Asia-Pacific at 600 bit/s, and others) are not decoded.

## What you need

- **Any RTL-SDR or HackRF** at 250 kS/s or more.
- **An antenna for 868 MHz.** A quarter-wave whip is about 8.6 cm.
- A correct frequency (ppm) helps the receiver stay inside the band; the bursts themselves are found anywhere in it.

## What you will see in RustSDR

Each device appears in the device table with its ID (8 hex digits), and each message with its sequence number, payload bytes, the MAC as sent (not checked: it needs the device's key), whether the device asks for an answer (downlink), the frequency it was heard on and its strength. The three copies of one message count as one. Payloads are shown as bytes and never decrypted.

## Nothing decodes?

- Give it time: a Sigfox device may send only a few times a day.
- Lower the gain if a nearby device swamps the band; raise it for distant ones.
- Correct the frequency error (ppm): the band is only 192 kHz wide.

## Legal and privacy

Receiving this band is generally allowed. What devices send is private; RustSDR does not decrypt Sigfox payloads and does not check their MAC. This is not legal advice.

## Links

- [Wikipedia: Sigfox](https://en.wikipedia.org/wiki/Sigfox)
