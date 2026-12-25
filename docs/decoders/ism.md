# 433 / 868 MHz devices

Weather stations, remote controls, doorbells and many other small gadgets talk on the 433 and 868 MHz bands, and RustSDR shows what they send.

## What it is

The 433 MHz and 868 MHz bands are open to "short-range devices": cheap transmitters that anyone may use without a licence, within power and duty-cycle limits. Thermometers report to a display indoors; remotes switch sockets and open gates, garages and blinds. Each maker uses its own simple data format, usually a short burst of on-off pulses (OOK) or two-tone FSK, repeated a few times.

## Where and when to hear it

- **433.92 MHz:** the busiest frequency. Most remotes, sockets and weather sensors sold in Denmark and the rest of Europe.
- **433.30, 433.42 and 434.42 MHz:** other parts of the 433 MHz band, used by some gate, garage and alarm remotes and by motorised blinds. KeeLoq remotes (Microchip HCS chips, in many gate and garage openers and alarms) show their serial number, the button pressed and a low battery; the changing part of their code is encrypted and is neither shown nor kept.
- **868.30 MHz:** newer sensors, alarms and smart-home devices.
- **868.42 MHz:** Z-Wave, shown here as FSK frames (the Z-Wave decoder shows more). Tick **Hide Z-Wave** to leave them out.
- **868.45 MHz:** Wavin AHC 8000 wireless room thermostats. Each shows up as *setting changed* when its dial is turned (it sends three packets then, and nothing in between). What it sends is different every time, even for the same setting, so the temperature and setting cannot be read.
- **915 and 315 MHz:** for devices from outside Europe.

Sensors send every 30–60 seconds; remotes only when someone presses a button.

## What you need

- **Any RTL-SDR or HackRF.** Each choice listens about ±120 kHz around its frequency.
- **An antenna.** For 433 MHz a quarter-wave whip is about 17 cm; for 868 MHz about 8.6 cm (315 MHz: about 24 cm). The length in cm is 7500 divided by the frequency in MHz. A whip works best straight up over a metal plate or with a few wires of the same length spreading down from its base. The small antenna that comes with a dongle often works for devices in your own house.

## What you will see in RustSDR

Each device appears once in a table: its protocol (the chip or brand), its ID, its last readings (such as temperature, humidity, low battery or the button pressed), how many times it was heard and the time since it was last heard. Repeats of the same transmission are folded into one line. Unknown transmissions are grouped by kind: pulse patterns, or FSK frames with their bit rate and bytes. Click a row to see its pulses; *Ask the AI to decode this* sends the bits (no ID of yours) to the AI provider you set up and shows its guess.

The **presence counter** on this card shows how many different devices are around per minute and per hour (sensors, remotes, and also ships and aircraft from those decoders), never which ones.

## Weather sensors

RustSDR reads the full readings of the most common European weather sensors: temperature, humidity, wind speed and direction, rain, battery and channel, and light and UV where the sensor sends them.

- **868 MHz (FSK):** LaCrosse IT+ (TX29, TX35), Bresser 5-in-1, 6-in-1 and 7-in-1, Fine Offset / Ecowitt WH1080, WH24, WH65 and WH31E/WH31B/WH40 (also sold as Froggit and Ambient Weather).
- **433 MHz (OOK):** Oregon Scientific (v2.1 and v3 sensors), Hideki / Cresta, LaCrosse TX141 and TX141W (also TFA 30.3221.02), Rubicson, Nexus, Prologue, TFA Twin Plus and the TFA pool thermometer, and the Auriol HG02832, AFW2A1, AHFL and AFT77B2 from Lidl.

Each frame must pass its checksum, or come several times the same, before it is shown. Many sensors pick a new ID when their batteries are changed; the ID tells your sensors apart, nothing more.

## Gates, garages, doorbells and pagers

RustSDR also reads many gate and garage remotes (CAME, Nice, FAAC, Hörmann, Marantec, Chamberlain, Linear, Kinggates and more), Magellan alarm sensors, restaurant pagers (restaurant and pager number), Novy cooker hoods, Harbor Breeze fans, Pilota Casa sockets, Honeywell string lights and the Wendox W6726 thermometer. Fixed-code remotes show their code; rolling-code remotes show only their fixed serial number and the button, never the changing part. Chamberlain/LiftMaster Security+ 1.0 and 2.0 send their fixed ID in two packets: once both of a press are heard, the remote's ID (and on 1.0 the button) is shown; a keypad shows only its own ID, never the PIN. Linear Delta-3 remotes (8 DIP switches) show their code, marked unchecked because the frame has no check. Nice FLOR-S, Hörmann BiSecur and StarLine are encrypted and shown by name only. Unencrypted car-alarm remotes that send a counter (about 41 bits with no preamble on 433.92 MHz) are also named only, as `car_alarm_remote` with ID `-`: their bits are never shown or kept. This match is built from the published timing and not yet checked on a real remote. For a remote no decoder reads, press its button twice: the Workbench's Bursts page (last two bursts of a group) and its level-trigger captures on the ISM bands say whether the code is fixed or rolling; the flag names the kind only.

## Tools on the card

- **Decode only** runs a single protocol, for a device that is taken for the wrong make. **Ignore bursts weaker than** leaves out distant devices and noise below a level in dBFS.
- **Check a pulse train** decodes a pasted burst, or lists the protocols whose timing is closest, and shows its bits.
- A decoded device's detail shows its **bits as the decoder times them**: short = 0, long = 1 (some makes use the opposite), `?` for a width that fits neither, `|` at a pause.
- **Copy pulses as text** copies a burst as one line, for example `RSP1 320,960,10000 1011…02`: the tag, the distinct widths in µs, then one symbol per mark or gap (mark first) giving its width by position (0–9, then a–z). Widths within 15 % of each other share one value. Check a pulse train reads this line, or a plain list of µs values.

## Smoke alarms, alarm remotes, blinds and energy monitors

These send no checksum, so RustSDR only shows a frame whose timing and length match exactly, and marks it *unchecked*.

- **Flamingo FA20RF / FA21RF smoke alarms (433.92 MHz):** the alarm's code, shown when it sounds.
- **Atlantic / Meiantech alarm keyfobs (also Aidebao, PB-403R; 433.92 MHz):** the keyfob's code and the button (arm, disarm, home, panic, group 1–3).
- **Rohrmotor24 and Romotec blind remotes (433.92 MHz):** remote ID, channel (0 = all) and up, down, stop or program. Both send the same frame and show as *rohrmotor24*.
- **OWL CM180i three-phase energy monitor (433.92 MHz):** the power on each phase, the total energy and a low battery.

Remotes built on the Motorola MC145026 encoder chip show their 9-symbol code (0, 1 or F per switch); the chip sends each code twice, and both copies must match.

Some devices use a frame RustSDR already knows and show under that name: SelectPlus doorbells as *quhwa*, Byron SX doorbells as *came* or *holtek_ht12x* (8-bit address and chime number), Chuango and Kerui sensors as *ev1527*, KlikAanKlikUit ASUN-650 and ACDB 6500BC and Intertechno CMR/ITL as *arc*, and the TFA 30.3222.02 as *lacrosse_tx141*.

## Tyre sensors (TPMS)

Every car sold in the EU since 2014 has a pressure sensor in each tyre valve, sending pressure, temperature and a few status bits on 433.92 MHz (315 MHz in the US) about once a minute while the car moves. RustSDR decodes about 30 kinds (VDO/Continental as used by Citroën, Peugeot, Hyundai, Renault, Ford and Mazda; Toyota, Kia, BMW, Porsche, Schrader, and several aftermarket kits) and shows each as "Tyre sensor · 230 kPa · 21 °C". A sensor's ID never changes and could be used to follow a car, so RustSDR never shows, logs or stores it: you see only a short code made from it with a random key that is new each time the receiver starts. The four wheels of one car can be told apart during a session, but the codes mean nothing in the next one, and no pulse pattern is kept for these transmissions.

## Scan

*🔍 Scan bands* on the card listens 20 s on each band in its list (bands close together at once) and lists those where something was decoded; click one to start the decoder there. The radio is busy until it is done. The 📶 Band monitor can show where in the band signals appear.

## Nothing decodes?

- Press a remote or wait a minute for a sensor. Nothing sends all the time.
- Make sure the device is within the ±120 kHz the receiver listens to. Look for bursts in the waterfall and pick the nearest frequency.
- Lower the gain. Devices in your own home are very strong and can overload the dongle.
- Correct the frequency error (ppm) if bursts sit near the edge of the view.
- A device listed only as a pulse pattern uses a format RustSDR does not know yet.

## Legal and privacy

Receiving these bands is generally allowed in Denmark and the rest of the EU. Your neighbours' devices are their business: do not use what you receive to track people or to replay remote-control codes. The presence counter hashes each ID in memory with a random salt that changes every UTC midnight, keeps only counts, and stores, shows or sends no ID. This is not legal advice.

## Links

- [CEPT ERC Recommendation 70-03](https://docdb.cept.org/document/845): the European rules for short-range devices on 433 and 868 MHz.
- [Wikipedia: ISM radio band](https://en.wikipedia.org/wiki/ISM_radio_band)
