# Distress beacons (COSPAS-SARSAT 406 MHz)

Emergency beacons on ships, aircraft and hikers call the rescue satellites on 406 MHz, and RustSDR shows each beacon's identity, country and position.

## What it is

COSPAS-SARSAT is the international satellite system that hears emergency beacons. There are three kinds: EPIRBs on ships, ELTs on aircraft and PLBs that people carry. A beacon that is switched on sends a half-second burst every 50 seconds. Satellites pick it up, work out where it is and pass the alert to a rescue centre. The burst carries the beacon's 15-character identity (its "hex ID"), the country it is registered in and, from beacons with GPS, its position.

Beacons also have a **self-test** button. A self-test sends one burst with a different sync pattern, which satellites ignore. Self-tests are what you are most likely to hear: on boats in harbour, at aircraft maintenance sites and at beacon dealers.

RustSDR decodes the first-generation beacons, which are almost all beacons in use, and the newer second-generation beacons. A second-generation burst lasts one second and is spread over about 80 kHz around 406.050 MHz, so it looks like a faint wide block rather than a line. Its message has a 23-character identity, the beacon type and the GNSS position, with an error correction that fixes up to six wrong bits.

## Where and when to hear it

- **406.022–406.040 MHz:** the first-generation channels (406.025, 406.028, 406.031, 406.037 and 406.040 MHz are the common ones). The band button tunes 406.031 MHz and hears all of them at once.
- **406.050 MHz:** second-generation beacons, heard from the same 406.031 MHz setting. Keep the radio tuned there: the decoder looks for them 19 kHz above the centre.

A real alert is rare. Self-tests come at random, more often near harbours and airports. The signal from a beacon on the ground carries a few kilometres; from an aircraft, much further.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An antenna for 406 MHz.** A quarter-wave whip is about 18 cm. The antenna for weather balloons (400–406 MHz) works.
- **Correct frequency.** Correct the dongle's frequency error (ppm), so the channels land inside the decoder's view.

## What you will see in RustSDR

Each burst shows the hex ID (15 characters, or 23 for a second-generation beacon), the country code (the 3-digit maritime identification digits, 219 and 220 are Denmark), the protocol (for example *standard location PLB*), whether it was a self-test, and whether the two error checks (BCH) passed. The checks also correct errors: up to three wrong bits in the first part and two in the second, and the line says how many bits were fixed. Bursts whose first part cannot be corrected are not shown. A second-generation burst is shown only when its check passes after correction; its type reads *second-generation EPIRB*, *PLB* or *ELT*, and a beacon that was switched off sends a cancellation. A second-generation burst must stand out above the noise in the whole channel to be found, so weak ones are missed. Beacons that send a position appear on the map, rounded to about 1 km. The position from the second part of the message is used only when its check passes.

## Scan

No scan is needed: one setting covers all first-generation channels and the second-generation frequency.

## Nothing decodes?

- Wait. Without a beacon nearby there is nothing to hear; self-tests are rare and short.
- Look for a short line in the waterfall, half a second long, between 406.02 and 406.04 MHz.
- Correct the frequency error (ppm).
- Lower the gain if the 400 MHz band is crowded with strong nearby transmitters.

## Legal and privacy

Receiving 406 MHz beacons is generally allowed in Denmark and the rest of the EU. Never transmit on 406 MHz, and never trigger a beacon to test this decoder: a real alert starts a rescue. If you hear a burst that is not a self-test, the satellites will almost certainly have heard it too; if you are worried, contact the rescue centre (in Denmark JRCC Denmark). Beacons are registered to people and vessels; do not use the identities or positions to follow anyone. This is not legal advice.

## Links

- [COSPAS-SARSAT](https://www.cospas-sarsat.int/): the programme, and the specification C/S T.001 (under System Documents).
- [Wikipedia: International Cospas-Sarsat Programme](https://en.wikipedia.org/wiki/International_Cospas-Sarsat_Programme)
- [Wikipedia: Emergency position-indicating radiobeacon](https://en.wikipedia.org/wiki/Emergency_position-indicating_radiobeacon)
- [dec406](https://github.com/moricef/dec406): an open-source 406 MHz beacon decoder.
