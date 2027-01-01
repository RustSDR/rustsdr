# ACARS & VDL2 (aircraft messages)

ACARS and VDL2 carry short text messages between airliners and their airlines, and RustSDR shows those messages. Over the oceans the same messages go by Inmarsat satellite (Classic Aero), and RustSDR reads those too.

## What it is

ACARS (Aircraft Communications Addressing and Reporting System) dates from the late 1970s. It lets an aircraft and its airline exchange short messages without a voice call: departure and arrival times, fuel, weather, delays, technical reports and much more. The classic signal is AM at 2400 bit/s; you can hear it as a short, harsh buzz. VDL Mode 2 (VDL2) is the faster digital successor (31.5 kbit/s). It carries the same kind of messages, and also the aircraft's 24-bit ICAO address. In Europe, much of the traffic has moved to VDL2.

Far from land, aircraft send and receive ACARS through Inmarsat satellites. The satellite sends the ground-to-aircraft traffic on narrow P-channels at 600 or 1200 bit/s near 1545 MHz, and anyone under the satellite can receive them. The messages carry the aircraft's 24-bit address and the ground earth station. The 1200 bit/s setting also reads the aircraft's own short T-channel bursts (aircraft to ground), which a dish hears on the satellite's C-band feeder downlink; they often carry ADS-C position reports.

## Where and when to hear it

Both live just above the voice airband:

- **ACARS:** 131.525, 131.725 (the main European channel) and 131.825 MHz.
- **VDL2:** 136.975 MHz (the common channel every aircraft listens to, and the busiest), plus 136.725, 136.775 and 136.875 MHz.
- **Inmarsat aero:** P-channels between 1545 and 1547 MHz, for example 1545.035 MHz (1200 bit/s, the satellite at 54° W). They send all day, every few seconds.

In Denmark you hear aircraft around Copenhagen Airport (Kastrup) and Billund, and the steady stream of flights crossing Danish airspace. Traffic follows the flight schedule: busy from early morning to late evening, quiet in the small hours. Aircraft high up are heard from far away; aircraft on the ground only from close by.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An airband antenna.** A vertical for 118–137 MHz is best. A quarter-wave whip for 131 MHz is about 57 cm. A 2 m amateur antenna also works.
- **Outdoors and high** if you can. A view towards the airport helps for ground traffic.
- **For Inmarsat aero:** the same L-band patch antenna and LNA as for STD-C, pointed at the satellite.

## What you will see in RustSDR

Each message shows whether it came by ACARS, VDL2 or AERO (satellite), the aircraft registration, flight number, message label and the text. Messages that span several blocks are joined; damaged ones are marked. VDL2 and aero messages also carry the aircraft's ICAO address, and a filter box shows only messages for one registration, flight or address. If ADS-B runs in another tab, the aircraft list on the map shows the latest ACARS messages for each plane. An ADS-C position report (the automatic reports aircraft send over the oceans) puts the plane on the map, marked as relayed by its ground station. The satellite P-channel carries only ground-to-aircraft traffic, so ADS-C positions mostly come from VDL2 and ACARS.

The same message heard by several of your receivers within a minute (ACARS in one radio tab and VDL2 in another, or a Pi node beside the desktop) is listed once, with "heard by" naming each receiver and mode. Copies are matched on the registration (else flight or address), the label and the text. HFDL messages are merged the same way.

## Scan

*🔍 Scan bands* on the card listens 21 s on each band in its list (bands close together at once) and lists those where something was decoded; click one to start the decoder there. The radio is busy until it is done. Without a scan, pick 131.725 MHz for ACARS or 136.975 MHz for VDL2 to start.

## Nothing decodes?

- Pick the right mode: ACARS channels need the ACARS setting, VDL2 channels the VDL2 setting and aero channels the right speed (600 or 1200 bit/s). The band buttons set this for you.
- Aero: put the narrow carrier within about 200 Hz of the centre and correct the dongle's ppm; the decoder needs a clean signal (about 9 dB Eb/N0). The 10500 bit/s carriers, the voice channels and the R-channel access bursts are not decoded.
- Correct the frequency error (ppm). VDL2 is sensitive to a dongle that is a few kHz off.
- Lower the gain. Strong FM broadcast and pager signals can overload the dongle; an FM band-stop filter helps.
- Try during the day. At night there are few flights.
- Messages marked damaged mean the signal is weak: improve the antenna before anything else.

## Legal and privacy

ACARS and VDL2 messages are sent unencrypted, but they are company communications, not broadcasts for the public. In Denmark and the rest of the EU, you may generally receive them, but you should not publish or use their content. Some messages mention crew or passengers. This is not legal advice.

## Links

- [Wikipedia: ACARS](https://en.wikipedia.org/wiki/ACARS)
- [Wikipedia: VHF Data Link](https://en.wikipedia.org/wiki/VHF_Data_Link)
- [Signal Identification Wiki: ACARS](https://www.sigidwiki.com/wiki/Aircraft_Communications_Addressing_and_Reporting_System_%28ACARS%29)
- [Signal Identification Wiki: Inmarsat Aero](https://www.sigidwiki.com/wiki/Inmarsat_Aero)
- [Signal Identification Wiki: VDL Mode 2](https://www.sigidwiki.com/wiki/VHF_Data_Link_-_Mode_2_%28VDL-M2%29)
