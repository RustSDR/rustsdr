# Bluetooth LE adverts

Phones, watches, trackers and sensors constantly announce themselves over Bluetooth Low Energy, and RustSDR shows what they announce without showing their addresses.

## What it is

Bluetooth Low Energy (BLE) is the low-power side of Bluetooth, added in 2010. Before two BLE devices connect, one of them sends short "advertising" packets so that others can find it. Many devices never connect at all and only advertise: beacons, thermometers, item trackers and contact-tracing apps. An advert can carry a name, the maker (as a company code), the services the device offers, its transmit power and small pieces of data, such as a temperature reading.

Adverts are sent on three channels set aside for this: 37, 38 and 39.

## Where and when to hear it

- **Channel 37, 2402 MHz**
- **Channel 38, 2426 MHz**
- **Channel 39, 2480 MHz**

Devices send on all three in turn, so any one channel is enough. Newer devices may send an extended advert there that points to a second packet on one of the other 37 channels (2404–2478 MHz, except 2426), on the 2 Mbit/s or the long-range mode; placed on such a channel, the decoder reads those too, on all three modes (LE 1M, LE 2M and LE Coded at 500 or 125 kbit/s). Wherever there are people there are adverts: at home you will see your own devices, and in a café or on a train dozens. BLE is short range: usually tens of metres.

## What you need

- **A HackRF** (or another radio that reaches 2.4 GHz at 4 MS/s or more). An RTL-SDR cannot tune this high.
- **A 2.4 GHz antenna.** A Wi-Fi antenna works well.

## What you will see in RustSDR

Each device appears in the device table as "device #N", with its name if it sends one, the mode it was heard on (1M, 2M, Coded S=8 or S=2), for an extended advert the channel and mode of the packet it points to, the maker from the company code, the services it lists, and what kind of advert it is. iBeacons are recognised. Packets whose checksum fails are listed without content. Sensors that encrypt their adverts (Xiaomi MiBeacon v4/v5, BTHome and Shelly BLU in encrypted mode, Victron Instant Readout) show only their model and "encrypted" until you enter your own device's key: click **Key** on its row (the key is kept by the device's stable ID, not its address), or enter its address and key under Decryption keys, Bluetooth sensors; a key that does not open the advert shows "wrong key". Then their readings are shown, such as temperature, humidity, or a Victron charger's or battery monitor's voltages and currents. Drone Remote ID messages found in adverts are reported as well, as the Remote ID decoder does.

### Sensors read per model

Readings from these sensors are shown without connecting to them, straight from their adverts:

- **BTHome** (v1 and v2, Shelly BLU): every object; encrypted ones with your key.
- **Xiaomi MiBeacon**: about 100 models (thermometers, plant sensors, motion and door sensors, remotes, dimmers, cubes, locks, scales, the body thermometer); encrypted ones with your key.
- **Custom thermometer firmware** (ATC1441, PVVX), **b-parasite** and the pink **MiFlora**.
- **SwitchBot**: meters, hubs, contact, motion and presence sensors, leak detectors, plugs, relays, bots, curtains, blinds, roller shades, locks, keypads, the radiator thermostat, humidifiers, air purifiers, fans, vacuums, lights and art frames.
- **Govee**: thermometers and hygrometers, BBQ and meat probes with their alarm temperatures, presence sensors, and the H5121–H5126 and H5130 motion, door, vibration, pressure sensors and buttons.
- **ThermoPro**: TP34x/35x/39x/59x hygrometers and the TempSpike TP96x/TP97x meat probes.
- **Inkbird**: IBS-TH, IBS-P02B, ITH-11-B/13-B/21-B, IAM-T2 and the iBBQ probes.
- **Ruuvi**: RuuviTag (formats 3 and 5) and Ruuvi Air (formats 6 and E1: particles, CO2, VOC, NOx, light, sound).
- **Aranet**: Aranet4, Aranet2, Aranet Radiation and Aranet Radon (with "Smart Home integration" switched on).
- **Qingping**: thermometers, clocks, air monitors, the motion and light sensor and the door sensor.
- **Oral-B**: state, mode, pressure, brushing time and sector.
- **ThermoBeacon**, **Blue Maestro**, **SensorPush**, **Oria / SensorPro**, **Sensirion**, **Moat S2**, **Jaalee**, **April Brother** and **Sensor Easy** thermometers and hygrometers.
- **Mopeka** tank level sensors (propane; water for the Pro Check H2O).
- **Tilt** and **Tilt Pro** and the **RAPT Pill** hydrometers.
- **eufy** and **OKOK** scales, **Xiaomi** scales.
- **Chef iQ** CQ60 meat probe, **Kegtron** keg monitor and the **Fjäråskupan** cooker hood.
- **Victron** solar, AC and DC-DC chargers, battery monitors, Battery Protect, Orion XS, inverters,
  Smart Lithium batteries, Lynx Smart BMS, Multi RS, VE.Bus inverter/chargers and DC energy meters,
  with your key.

A device that sends part of its data in the scan response (SwitchBot) is read with its advert.

## Scan

*🔍 Scan bands* on the card listens 3 s on each band in its list (bands close together at once) and lists those where something was decoded; click one to start the decoder there. The radio is busy until it is done. One channel already shows nearly every device.

## Nothing decodes?

- Check that the radio runs at 4 MS/s or more on 2.4 GHz.
- An RTL-SDR does not reach 2.4 GHz. Use a HackRF.
- Lower the gain, or move the antenna away from your own Wi-Fi router. Strong Wi-Fi can overload the radio.
- Try another advertising channel. Wi-Fi traffic can hide one channel but rarely all three.

## Legal and privacy

Receiving Bluetooth adverts is generally allowed in Denmark and the rest of the EU, but they come from people's personal devices. RustSDR never shows Bluetooth addresses. Each device gets a number ("device #N") made from a keyed hash kept only in memory. The number lasts for this session only, so a device cannot be recognised the next time. While you send devices to Home Assistant (Settings › Network), adverts that name a sensor model, a local name or a known vendor also carry a salted hash that stays the same on this computer, and every advert carries its signal level, so tags, phones and watches show up in your Home Assistant by presence. Phones change their address every few minutes, so each change is a new device there. Do not use adverts to follow people. This is not legal advice.

## Links

- [Bluetooth Core Specification](https://www.bluetooth.com/specifications/specs/core-specification/): the standard, including advertising.
- [Bluetooth Assigned Numbers](https://www.bluetooth.com/specifications/assigned-numbers/): company codes and service numbers.
- [Wikipedia: Bluetooth Low Energy](https://en.wikipedia.org/wiki/Bluetooth_Low_Energy)
- [Wikipedia: Bluetooth advertising](https://en.wikipedia.org/wiki/Bluetooth_advertising)
- [Signal Identification Wiki: Bluetooth Low Energy](https://www.sigidwiki.com/wiki/Bluetooth_Low_Energy)
