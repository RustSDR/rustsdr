# Drones (Remote ID)

Many drones must broadcast an electronic "number plate" with their position, and RustSDR lists the drones it hears and shows them on the map.

## What it is

Remote ID is a short broadcast from a drone that tells anyone nearby what it is and where it is: a serial number, the drone type, its position, height, speed and direction, and where the pilot is or where it took off. In the EU it also carries the operator's registration number; these numbers begin with a three-letter country code. The EU rules require Remote ID on drones with a class label (such as C1, C2 and C3) and in several other cases. The messages follow ASTM F3411 and ASD-STAN EN 4709-002 and are sent over Bluetooth and Wi-Fi.

## Where and when to hear it

- **Bluetooth LE channel 37, 2402 MHz:** where most drones send. Channels 38 (2426 MHz) and 39 (2480 MHz) also carry them.
- **Wi-Fi:** some drones send Remote ID in Wi-Fi beacons or Wi-Fi NAN frames.

You hear drones when they fly near you, typically within a few hundred metres for Bluetooth, sometimes further. Remote ID is sent all the time while the drone is on.

## What you need

RustSDR can listen in three ways, alone or together:

- **A HackRF** on Bluetooth LE channel 37 at 4 MS/s. An RTL-SDR cannot reach 2.4 GHz.
- **This computer's own Bluetooth**, with no radio at all (*Use this computer's Bluetooth*). This also receives the newer long-range Bluetooth 5 adverts where the operating system reports them.
- **On Linux, a Wi-Fi dongle in monitor mode**, for Wi-Fi beacons and NAN.

## What you will see in RustSDR

Each drone appears in a list with its serial number, type, height, speed, heading and distance from you, and its track is drawn on the map. A drone that reports an emergency is listed first in red and drawn in red with its path on the map. Test broadcasts (a drone whose description or ID says test or simulation; the standards have no test flag) are listed apart under *Test broadcasts* and drawn faint on the map. The Wi-Fi sensor adds hints such as known drone makers, drone network names, Wi-Fi FPV video links and channel use. The demo radio has a drone flying a circle over Copenhagen.

## DJI DroneID (opt-in)

DJI drones of the OcuSync 2 generation (Mini 2, Air 2, Air 2S, Mavic 3 and others) also send DroneID, DJI's own broadcast, a few times a second: position, height, take-off point, model and where the pilot's phone is. It is a 9 MHz wide burst on one of the drone's channels around 2.4 or 5.8 GHz, so it needs a HackRF at 15.36 MS/s. The demo radio has a DJI drone on 2414.5 and 5741.5 MHz. The decoder is off by default: switch on *Allow the DJI DroneID decoder* in Settings › Tuning, then start the *DJI DroneID (opt-in)* card and pick a channel (2414.5 MHz is a good first try). Drones appear in the same list and map as Remote ID. The serial number is never shown: each drone gets a number for this session. The pilot's phone and the take-off point are rounded to about 1 km unless you switch on *Show operator positions*. Older drones (Mavic Pro, Mavic 2) send a shorter burst this decoder does not read, and newer ones encrypt DroneID.

## Scan

There is no Remote ID scan; channel 37 or the computer's Bluetooth is enough. To see other drone radio links (control and video), use the 📶 Band monitor's *Drone links* mode or the analog TV card's FPV scan.

## Nothing decodes?

- Check that a drone is flying nearby and that it is a model that sends Remote ID. Many older and home-built drones do not.
- With a HackRF, check that it runs at 4 MS/s on 2402 MHz.
- Try the computer's Bluetooth; it may hear drones the SDR path does not (long-range adverts).
- On macOS, allow Bluetooth access for the terminal or app running RustSDR.

## Legal and privacy

Remote ID is meant to be received by the public, and receiving it is allowed. RustSDR is receive only. Pilots are real people, so their positions are shown rounded to about 1 km unless you switch on *Show operator positions* for the session. Nothing is logged unless you switch logging on; logs keep operator IDs only as hashes and positions only rounded, for 30 days. Bluetooth and Wi-Fi addresses are never shown. This is not legal advice.

## Links

- [ASTM F3411](https://www.astm.org/f3411-22a.html): the Remote ID standard (paid).
- [EU Regulation 2019/945](https://eur-lex.europa.eu/eli/reg_del/2019/945/oj): drone classes and their Remote ID requirement.
- [EASA: drones](https://www.easa.europa.eu/en/domains/drones-air-mobility): EU drone rules explained.
- [Wikipedia: Remote ID](https://en.wikipedia.org/wiki/Remote_ID)
- [Drone Security and the Mysterious Case of DJI's DroneID](https://www.ndss-symposium.org/wp-content/uploads/2023/02/ndss2023_f217_paper.pdf): how DroneID was taken apart (NDSS 2023).
