# 868 MHz home automation

Radiator thermostats, window contacts, switches and energy plugs from several European home-automation systems, and what they report.

## What it is

One decoder listens for five systems at once:

- **eQ-3 MAX!**: radiator thermostats, wall thermostats, window contacts and push buttons. They report the set temperature, the measured temperature, how far the radiator valve is open, the mode (auto, manual, temporary, boost), whether a window is open, and a low battery.
- **Homematic (BidCoS)**: the classic Homematic system. RustSDR shows the kind of message (status, button, weather, valve, power meter…) and the plain values in it: switch and dimmer levels, temperature and humidity, valve opening, power and energy. The bytes are scrambled by a fixed, published rule, not by a key. Messages signed with AES are shown as signing messages; their content is not checked.
- **KNX RF**: the radio version of the KNX building bus. A group telegram switches or reports one function (a light, a blind, a room temperature) by its group address, such as 1/2/3. RustSDR shows the group address and the value. The telegram does not say what kind of value it is, so RustSDR reads it by size: one bit as on or off, one byte as a percentage, two bytes as a number such as a temperature.
- **ELV PCA 301**: energy-measuring plugs. They report power in watts, total energy in kWh and whether they are on.
- **tado° V3+**: smart radiator thermostats, wall thermostats and the Internet Bridge. tado encrypts every reading with the network key of each home's system, which the bridge and tado's cloud keep and do not show, so without it RustSDR shows the traffic, not the temperatures: wake-up calls (the bridge wakes a sleeping thermostat with a train of short frames once a second), encrypted data frames and their size, broadcasts, and acknowledgements (which also say that a device listens once a second). Each device gets a number. The radio is a 50 kBaud GFSK signal on 868.32 MHz carrying IEEE 802.15.4-style frames; it was checked against a recording of a real V3+ system, in which every frame but one passed its check.

## Where and when to hear it

- **868.30 MHz:** MAX!, Homematic and KNX RF.
- **868.95 MHz:** PCA 301 plugs.
- **868.32 MHz:** tado° V3+. tado calls this channel 26; other homes may use a neighbouring 200 kHz channel. The decoder reads each burst's frequency and retunes to it, so a radio whose frequency is up to about 100 kHz off still hears it; each row says the offset it measured. "Resume all rooms" or turning a thermostat in the tado app makes every device talk.

Thermostats report every few minutes and when someone turns the knob. Window contacts send when the window opens or closes. PCA 301 plugs send when their base station asks for a reading.

The demo radio has a MAX! radiator thermostat and a Homematic weather sensor on 868.30 MHz.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An antenna for 868 MHz.** A quarter-wave whip is about 8.6 cm.

## What you will see in RustSDR

Each device appears in the device table as "device #N" with its system and its latest values. Device addresses are never shown: each device gets a number that lasts only this session. KNX group addresses are shown, because they name a function, not a device. A PCA 301 frame is only taken after at least two preamble bytes, so plain noise no longer shows up as PCA 301 frames that fail their check.

## Nothing decodes?

- Try the other frequency: PCA 301 is on 868.95 MHz, tado° on 868.32 MHz, everything else on 868.30 MHz.
- Turn a thermostat's knob or open a window with a contact on it to make it send.
- Correct the frequency error (ppm); these devices use narrow channels.
- Lower the gain if a strong device nearby overloads the radio.

## Your own tado° network key

If you have your own system's 16-byte network key, click **Key** on any tado° row and enter it. It opens every device of that system: data frames then show the measured and room temperature, the set point, humidity, heat demand (percent), battery voltage and an open window, and broadcasts show as decrypted. A key that does not open the frames of the device it was entered on shows "wrong key"; frames of a neighbour's system just stay encrypted. The key is kept by the device's stable ID, never by its address, and listed under Decryption keys. RustSDR does not find or recover the key; frame addresses, serial numbers and the home number in the messages are not shown. A large message split over several frames is put back together: its last frame to arrive shows the readings and how many frames it came in (a message still missing a frame after a minute is dropped).

## Not decoded

- **Homematic IP** encrypts its messages and its frame layout is not published, so it is not shown.
- **tado° readings** without your system's network key, and schedules and settings with it. tado° X uses Thread on 2.4 GHz instead: see the Zigbee decoder.

## Legal and privacy

Receiving the 868 MHz band is generally allowed in Denmark and the rest of the EU. Heating and energy readings say when people are at home. Your own devices are yours to look at; other people's readings are not yours to share or use. RustSDR only receives. This is not legal advice.
