# 868 MHz home automation

Radiator thermostats, window contacts, switches and energy plugs from several European home-automation systems, and what they report.

## What it is

One decoder listens for four systems at once:

- **eQ-3 MAX!**: radiator thermostats, wall thermostats, window contacts and push buttons. They report the set temperature, the measured temperature, how far the radiator valve is open, the mode (auto, manual, temporary, boost), whether a window is open, and a low battery.
- **Homematic (BidCoS)**: the classic Homematic system. RustSDR shows the kind of message (status, button, weather, valve, power meter…) and the plain values in it: switch and dimmer levels, temperature and humidity, valve opening, power and energy. The bytes are scrambled by a fixed, published rule, not by a key. Messages signed with AES are shown as signing messages; their content is not checked.
- **KNX RF**: the radio version of the KNX building bus. A group telegram switches or reports one function (a light, a blind, a room temperature) by its group address, such as 1/2/3. RustSDR shows the group address and the value. The telegram does not say what kind of value it is, so RustSDR reads it by size: one bit as on or off, one byte as a percentage, two bytes as a number such as a temperature.
- **ELV PCA 301**: energy-measuring plugs. They report power in watts, total energy in kWh and whether they are on.

## Where and when to hear it

- **868.30 MHz:** MAX!, Homematic and KNX RF.
- **868.95 MHz:** PCA 301 plugs.

Thermostats report every few minutes and when someone turns the knob. Window contacts send when the window opens or closes. PCA 301 plugs send when their base station asks for a reading.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An antenna for 868 MHz.** A quarter-wave whip is about 8.6 cm.

## What you will see in RustSDR

Each device appears in the device table as "device #N" with its system and its latest values. Device addresses are never shown: each device gets a number that lasts only this session. KNX group addresses are shown, because they name a function, not a device.

## Nothing decodes?

- Try the other frequency: PCA 301 is on 868.95 MHz, everything else on 868.30 MHz.
- Turn a thermostat's knob or open a window with a contact on it to make it send.
- Correct the frequency error (ppm); these devices use narrow channels.
- Lower the gain if a strong device nearby overloads the radio.

## Not decoded

- **Homematic IP** encrypts its messages and its frame layout is not published, so it is not shown.

## Legal and privacy

Receiving the 868 MHz band is generally allowed in Denmark and the rest of the EU. Heating and energy readings say when people are at home. Your own devices are yours to look at; other people's readings are not yours to share or use. RustSDR only receives. This is not legal advice.
