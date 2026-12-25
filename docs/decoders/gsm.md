# GSM cell info

Every GSM (2G) mobile mast broadcasts who it is and how phones should use it, and RustSDR decodes that public broadcast into a cell-info panel.

## What it is

GSM is the second-generation mobile phone system, in use since the early 1990s. Each cell has a beacon carrier, 200 kHz wide, that is always on at full power. On it the mast sends a pure tone (so phones can find the carrier), a sync burst with the frame number and the base station code (BSIC), and System Information. That tells every phone the country and operator (MCC and MNC), the location area (LAC), the cell number (cell ID), the rules for access, and the list of neighbour cells. Phones read this before they connect.

RustSDR decodes only this broadcast. It has no path for calls, text messages or encryption, and it never shows a subscriber identity (IMSI or TMSI).

## Where and when to hear it

Beacon carriers sit in the downlink bands (from the mast to the phone):

- **GSM 900:** 935–960 MHz.
- **E-GSM:** 925–935 MHz.
- **DCS 1800:** 1805–1880 MHz.

Masts send day and night. Denmark's country code is 238. Several European operators have switched 2G off or are doing so, and many 900 and 1800 MHz channels now carry 4G or 5G instead. Look in the spectrum for a strong, steady carrier about 200 kHz wide.

## What you need

- **An RTL-SDR or a HackRF.** Any normal sample rate works. Most RTL-SDRs stop around 1.7 GHz, so DCS 1800 needs a HackRF or similar.
- **Any antenna** that works around 900 MHz. Masts are strong, so the small dongle antenna is usually fine.

## What you will see in RustSDR

A list of cells, each with its channel number (ARFCN), location area and cell ID, the network (MCC-MNC), the BSIC and the band. Click a cell to open its panel:

- **Identity:** ARFCN and band, MCC / MNC, LAC and cell ID (also in hex), BSIC.
- **Access:** the lowest signal level a phone needs to use the cell, the highest power a phone may send, and the periodic location update timer (T3212).
- **Layout:** whether the control channels are combined, and the neighbour channels (ARFCN list).
- **Power:** the received level.

Each cell event also carries `power_dbfs` (the level against the radio's full scale) and `rx_time_us`: when the cell's frames start by the receiver's own clock, modulo the 4.615 ms frame (with `rx_at_s`, that time in seconds since the decoder started), for position finding from timing differences between cells: the 🎯 Position tab uses them, against a calibration you make at a known place, and the power as a rough distance; see [Your own position](../guide.md#your-own-position--position).

Under **Export** you can save the decoded System Information as a Wireshark `.pcap` file (GSMTAP), or stream it live to Wireshark on `127.0.0.1:4729`. A button copies the Wireshark command to run. Only broadcast System Information is written; paging is never exported. Saving and streaming work in the desktop app.

## Scan

There is no scan in this decoder: pick a channel from the list, or a strong carrier you see in the spectrum. On the command line, `rustsdr calibrate` scans a whole band and lists the strongest cells it finds.

## Nothing decodes?

- Pick a strong, always-on 200 kHz carrier. Other carriers of a cell may switch on and off with traffic.
- The channel may carry 4G or 5G instead. Those look like wide, flat blocks, not 200 kHz carriers.
- Correct the clock error first (the Calibrate decoder). A large error puts the carrier off the channel.
- Lower the gain if the spectrum shows copies of strong masts.
- There may be no 2G left in your area.

## Legal and privacy

Receiving the broadcast part of a mobile network is generally allowed in Denmark and the rest of the EU. RustSDR deliberately reads only the cell information every phone sees before it connects, and never calls, messages or subscriber identities. Listening to radio not meant for you, and passing on what you heard, can be unlawful. This is not legal advice.

## Links

- [3GPP TS 44.018](https://www.3gpp.org/DynaReport/44018.htm): the GSM System Information messages.
- [Wikipedia: GSM](https://en.wikipedia.org/wiki/GSM)
- [Wikipedia: Cell ID](https://en.wikipedia.org/wiki/Cell_ID)
- [Signal Identification Wiki: 2G (GSM)](https://www.sigidwiki.com/wiki/2G_%28GSM%29_Global_System_for_Mobile_Communications)
