# APRS (radio amateur positions)

APRS is a radio network where radio amateurs share positions, weather and short messages on one 2 m frequency, and RustSDR puts the stations on a map.

## What it is

The Automatic Packet Reporting System was created by Bob Bruninga (WB4APR) in the early 1990s. Stations send short data packets: a position from a car or a hiker, a reading from a home weather station, or a short text message. The packets use AX.25, an old packet-radio format, sent as 1200 baud audio tones over FM. Relay stations called digipeaters repeat packets so they travel further. Internet gateways (iGates) copy them to the internet.

## Where and when to hear it

- **Europe, 144.800 MHz (FM):** the APRS frequency across Europe. Packets come every few minutes from fixed stations and more often from moving ones.
- **North America, 144.390 MHz:** for listeners there.
- **ISS digipeater, 145.825 MHz:** the space station relays packets while it passes over. Expect a burst of activity for a few minutes per pass.
- **LoRa APRS, 433.775 MHz:** APRS packets sent with LoRa instead of FM tones. Decode these with the LoRa decoder and its *LoRa APRS* band (see [lora.md](lora.md)); they show in the same way, on the map too.

Activity is usually higher near cities and along main roads, and wherever a digipeater on a high site relays traffic.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **A 2 m antenna.** A simple vertical works. A quarter-wave whip for 2 m is about 50 cm. Outdoors and high up helps a lot: APRS is mostly line of sight.
- For the ISS, an outdoor antenna with a clear view of the sky.

## What you will see in RustSDR

The decoder hears 1200 baud (the usual APRS) and 9600 baud G3RUH packets on the same channel, with
no setting; 9600 baud needs a 25 kHz wide channel. It only receives.

To get more out of weak or badly filtered signals, the 1200 baud decoder listens with several
slicers at once, each tuned to a different balance between the two tones (radios that over- or
under-filter the audio tilt it), and reports each packet once. A packet with one wrong bit, or
two neighbouring ones, is repaired when the result is still a well-formed packet. Packets sent
with FX.25 (error-correction code added in front of a normal packet, as some modern TNCs do) are
corrected first, so they get through with several damaged bytes.

Each packet appears in the list with the sender's call sign and what it carried: a position, a weather report or a message. Weather reports show as values in metric units (temperature, humidity, pressure, wind, rain), and telemetry with the names, units and scaling the station sends for it. The card counts the stations heard. Stations that send a position appear on the map (*Show on the map*).

### Passing packets on to the internet (iGate)

In Settings › Network, *APRS-IS iGate* passes every packet the APRS and LoRa APRS decoders hear on to the APRS internet system (aprs.fi and other maps), as a receive-only iGate does. It needs your callsign (usually with SSID -10) and your APRS-IS passcode, which is kept with the other secrets on this computer. It is off until you click Connect, and nothing comes back from the internet or goes out by radio. Packets marked to stay on the air (NOGATE, RFONLY, or already from the internet), queries and third-party packets are not passed on, nor anything from the demo radio, a recording or someone else's shared radio (KiwiSDR, SDR++ Server). The same packet heard twice within 30 seconds goes once.

## Scan

No scan is needed: APRS uses one frequency per region. For the ISS, the map shows the next passes over you.

## Nothing decodes?

- Check that you are on 144.800 MHz in FM, and that a 12.5 kHz channel is used.
- Look at the waterfall for short bursts every few seconds to minutes. No bursts means no signal at your antenna.
- Move the antenna outdoors or higher. Indoors at street level you may hear nothing.
- Lower the gain if strong nearby transmitters (pagers, broadcast) overload the dongle.
- Correct the frequency error (ppm) if the bursts sit off-centre.
- For the ISS, check that it is overhead now and that its digipeater is active.

## Legal and privacy

APRS is amateur radio: open and unencrypted, and the network itself publishes positions on the internet. Listening and showing them is fine. Transmitting needs an amateur radio licence. Remember that positions belong to real people; avoid using them to follow anyone. This is not legal advice.

## Links

- [Wikipedia: Automatic Packet Reporting System](https://en.wikipedia.org/wiki/Automatic_Packet_Reporting_System)
- [Signal Identification Wiki: Automatic Packet Reporting System (APRS)](https://www.sigidwiki.com/wiki/Automatic_Packet_Reporting_System_%28APRS%29)
- [ARISS](https://www.ariss.org/): amateur radio on the ISS.
- [IARU Region 1 band plans](https://www.iaru-r1.org/on-the-air/band-plans/)
