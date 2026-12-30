# Decoders

Background pages for every decoder and signal tool in RustSDR: what the signal is, where and when to hear it in Denmark and the rest of Europe, what you need, what RustSDR shows, what to check when nothing decodes, and legal and privacy notes. Each file is named after the decoder's id; the decoder's page in the app (click its name in the Decode tab) shows this text.

Every decoder's list shows when each message came, as your local clock time. "Save every decode to a daily log file" on any decoder's card writes each decoded message as one JSON line (`{"time", "kind", "data"}`) to `Recordings/Decoded/<decoder>-<date>.jsonl`, one file per decoder and day; the switch is the same for all of them. Drones have their own log switch, which hides operator IDs and rounds positions (see [Remote ID](remote_id.md)).

The APRS, ISM, pager, RTTY, AIS, DTMF & selective call and weather-satellite cards have 🔀 Open as flowgraph: the decoder's signal processing as blocks in the Flowgraph tab, ending in its protocol block, so you can watch and change each step. In a flowgraph every decoder is also a block of its own, behind any filter you like.

## Aviation

- [Aircraft map (ADS-B)](adsb.md): airliners' positions, height and speed on 1090 MHz.
- [ACARS & VDL2](acars.md): text messages between airliners and their airlines, also by Inmarsat satellite.
- [UAT aircraft (978 MHz)](uat.md): small aircraft in the USA on their own ADS-B link, on the same map.
- [HFDL](hfdl.md): aircraft messages and positions on shortwave, one frequency or a whole band at once.
- [VOR & ILS](vor.md): the radial you are on from a VOR beacon, and how far off an ILS approach course you are, with the station's Morse ident.

## Marine

- [Ships (AIS)](ais.md): ship names, positions and courses on a map.
- [NAVTEX](navtex.md): navigation and weather warnings for ships, on 518 and 490 kHz.
- [DSC](dsc.md): digital calls between ships and coast stations, including distress alerts.
- [Distress beacons (COSPAS-SARSAT)](sarsat.md): emergency beacons of ships, aircraft and hikers on 406 MHz, with their identity and position.
- [Inmarsat STD-C EGC](stdc.md): maritime safety broadcasts from satellites on 1.54 GHz.

## Amateur radio

- [APRS](aprs.md): positions, weather and messages on 144.800 MHz.
- [FT8 / FT4](ft8.md): weak-signal contacts on shortwave.
- [WSPR](wspr.md): low-power propagation beacons.
- [JS8 chat](js8.md): keyboard chat on shortwave.
- [RTTY](rtty.md): radioteletype from amateurs and the German weather service.
- [PSK31](psk.md): keyboard chat between radio amateurs, every signal in the passband at once.
- [Skimmer](skimmer.md): every CW or RTTY station in a band segment at once, by callsign and frequency.
- [Morse code (CW)](cw.md): Morse to text.
- [Pictures (SSTV, weather fax)](sstv.md): slow-scan TV and radiofax.

## Digital voice

- [Digital voice (DMR, dPMR, NXDN, P25, YSF, D-Star, M17)](digital.md): who is talking, and the speech when it is not encrypted.
- [FreeDV](freedv.md): digital voice of radio amateurs on shortwave (RADE V1 and V2), with transcription; the decoder is built on your computer on request.
- [TETRA](tetra.md): professional and emergency-service radio; cell info and unencrypted calls and messages.
- [DECT cordless phones](dect.md): home and office cordless-phone base stations (no speech).

## Broadcast and TV

- [FM radio text (RDS)](rds.md): station names and radio text on FM.
- [DAB+ digital radio](dab.md): digital radio stations in Band III.
- [Digital TV (DVB-T)](dvbt.md): finding TV multiplexes and their settings.
- [Amateur digital TV (DVB-S/S2)](datv.md): QO-100 and 70/23 cm DATV, station names and .ts recording.
- [Analog TV and FPV video](atv.md): drone FPV cameras and amateur TV.
- [DRM](drm.md): digital shortwave broadcasting.
- [Time signals (DCF77, MSF, TDF, WWVB)](timesig.md): the date and time that longwave stations send to radio-controlled clocks.

## Smart home, meters and mesh radio

- [433 / 868 MHz devices](ism.md): weather stations, remotes, doorbells and other gadgets.
- [Z-Wave smart home](zwave.md): Z-Wave switches, sensors and locks.
- [Utility meters (Wireless M-Bus)](wmbus.md): water, heat, gas and electricity meters.
- [868 MHz home automation](homeauto.md): MAX! and Homematic thermostats, KNX RF switches and sensors, PCA 301 energy plugs.
- [Zigbee](zigbee.md): Zigbee lights and sensors on 2.4 GHz.
- [Z-Wave Long Range](zwave_lr.md): Z-Wave LR devices on 912 / 920 MHz (North America).
- [Sigfox](sigfox.md): Sigfox sensors and trackers on 868.13 MHz.
- [Wi-Fi beacons](wifi_beacon.md): the Wi-Fi networks around, from their 802.11b beacons on 2.4 GHz.
- [Zigbee on 868 / 915 MHz](zigbee_subghz.md): Zigbee and IEEE 802.15.4 devices on the older sub-GHz BPSK radio.
- [Wi-SUN](wisun.md): smart electricity meters and street lights on 868 MHz.
- [Badger ORION water meters (915 MHz)](badger_orion.md): North American water meters of the fast GIF2020 kind.
- [Bluetooth LE adverts](ble_adv.md): phones, watches, trackers and beacons announcing themselves.
- [nRF24 links (2.4 GHz)](nrf24.md): MySensors home sensors, DIY sensor nodes and wireless keyboards and mice.
- [ANT+ sports sensors](ant.md): heart-rate straps and bike speed, cadence and power sensors.
- [LoRa · Meshtastic · MeshCore](lora.md): off-grid text messages and positions, LoRa APRS, and LoRaWAN frame headers.

## Weather and satellites

- [Weather satellite pictures](wxsat.md): cloud pictures from Meteor-M satellites.
- [Amateur satellites](cubesat.md): telemetry packets from cubesats as they pass overhead.
- [Falcon 9 telemetry](falcon9.md): a Falcon 9 second stage's GPS lines and onboard video on 2232.5 MHz.
- [Radiosondes](sonde.md): weather balloons' position, height and readings.
- [Satellite navigation](gnss.md): GPS, Galileo and GLONASS satellites in view and a position fix.
- [Iridium satellites (ring alerts)](iridium.md): which Iridium satellite and spot beam is overhead, with the satellite's position and the beam's centre on the map, on 1626.27 MHz.
- [Satellite Doppler](../guide.md#satellite-doppler-your-position-from-satellite-passes): your own position from the Doppler slide of a few satellite passes, with one radio.

## Pagers and tones

- [Pagers (POCSAG / FLEX)](pager.md): pager messages, also GSC (Golay) at 600 baud.
- [DTMF & selective call](tones.md): tone signalling on FM channels, also end-of-train telemetry from freight trains.

## Drones

- [Drones (Remote ID)](remote_id.md): drones' electronic number plates.
- [DJI DroneID (opt-in)](remote_id.md#dji-droneid-opt-in): position and pilot position from older DJI drones' own broadcast; off until you switch it on in Settings › Tuning.
- See also [Analog TV and FPV video](atv.md) and the drone-links mode of the [📶 Band monitor](activity.md).

## Mobile networks

- [Calibrate (clock error from GSM cells)](cellscan.md): correcting your radio's frequency with a phone mast.
- [GSM cell info](gsm.md): what nearby GSM cells broadcast about themselves (no calls, no texts).

## Tools

- [What is this signal?](analysis.md): measuring an unknown signal, with an optional AI explanation.
- [Signal analyser](analyser.md): every transmission in a recording found, its modulation named with the evidence, its bits read, and transmissions from one sender grouped.
- [Monitor](activity.md): logging when and where signals appear in a range, or nearby Bluetooth and Wi-Fi devices.
- [Passive radar](radar.md): aircraft and cars seen by the echoes of broadcast transmitters.
