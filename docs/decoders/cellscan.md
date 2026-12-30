# Calibrate (clock error from GSM cells)

Mobile phone masts keep their frequency extremely accurate, and RustSDR uses them to measure and correct your radio's clock error. Start it in 📡 Radio › *Calibrate…* › *Measure on a phone mast*, next to the other ways to calibrate (FM stations, a known signal, GPS).

## What it is

Every SDR has a crystal that sets its frequency. Cheap crystals are often off by a few parts per million (ppm). At 1 GHz, 10 ppm means 10 kHz: enough to break narrow digital modes. GSM (2G) base stations hold their carrier to within 0.05 ppm. Each cell sends an always-on beacon carrier; measuring where it really appears tells RustSDR how far off your radio is.

This decoder only reads the cell's public broadcast: the network code, area code, cell number and base station code. It never reads calls, text messages, paging or anything that identifies a phone user.

## Where and when to hear it

GSM 900 beacon carriers sit between **925 and 960 MHz** (the downlink: from the mast to the phone):

- **E-GSM, 925.2–934.8 MHz** (channels 975–1023)
- **GSM 900, 935.2–959.8 MHz** (channels 1–124)

Masts send day and night. Look in the spectrum for a strong, steady carrier about 200 kHz wide and pick the nearest channel. Several European operators are switching their 2G networks off. If there is no GSM near you, `rustsdr calibrate --band LTE --freq <MHz>` measures against an LTE carrier instead, or use *Calibrate…* with any steady signal whose exact frequency you know.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **Any antenna** that works around 900 MHz. The small dongle antenna is usually fine, because masts are strong.

## What you will see in RustSDR

A table of cells with their channel, the offset at which they are heard, the error in ppm, the base station code, network, area and cell number. When the measurement is steady, the result shows the error and its spread. **Apply** sets the correction for this one dongle (by driver and serial number), keeps it, and measures again. The correction is then applied every time that dongle is opened.

Each `cell` event also carries `rx_time_us`: when the cell's frames start by the receiver's own clock, modulo the frame (4.615 ms on GSM, 10 ms on LTE), with `rx_at_s` (that time in seconds since the decoder started), and on GSM `power_dbfs`, for position finding from timing differences between cells: the 🎯 Position tab uses them, against a calibration you make at a known place, and the power as a rough distance; see [Your own position](../guide.md#your-own-position--position).

## Scan

**Available now:** `rustsdr calibrate` on the command line scans a whole band (E-GSM by default; also GSM900, GSM850, DCS and PCS), measures the strongest carriers and recommends a correction. In the app, you pick one channel on the card.

**4G, 3G and 5G cells:** *Scan cells* on the GSM cell info page sweeps the common European bands (LTE B1, B3, B7, B8, B20, B28; UMTS B1, B8; 5G n1, n3, n7, n8, n20, n28, n78) and lists every cell it can synchronise to:

- **LTE:** the cell number (PCI), the reference signal level (RSRP) and, from the Master Information Block, the bandwidth, the number of transmit antennas and the frame number. When the radio's sample rate covers the whole cell, also System Information Block 1: the network (MCC-MNC, every one if the cell is shared), the tracking area code, the cell identity (eNodeB and cell number), the band and whether the cell is barred. A cell too weak (or too overlapped) for its Master Information Block is still listed from its sync signals alone, with its PCI, RSRP and frequency offset, marked *no MIB*.
- **UMTS:** the primary scrambling code, the pilot level (RSCP) and its share of the channel (Ec/No).
- **5G NR:** the cell number (PCI), the sync block level (SS-RSRP) and, from the Master Information Block, the frame number, whether the cell is barred, the block index and where its SIB1 is scheduled (CORESET 0 and search space 0).

Levels are relative to the radio's full scale, not calibrated dBm. The scan takes several minutes and needs 1.92 MS/s or more; UMTS and 5G n78 want 3.84 MS/s. SIB1 needs the cell's whole bandwidth: 1.92 MS/s for a 1.4 MHz cell, 3.84 for 3 MHz, 5.76 for 5 MHz, 9.6 for 10 MHz, 15.36 for 15 MHz and 19.2 for 20 MHz, so in practice a HackRF (the scan runs it at 20 MS/s). An RTL-SDR reaches the 800 and 900 MHz bands only.

The cell scanner also runs as live channels for other programs and the API: `cellscan_lte` (with SIB1 when the rate allows), `cellscan_umts` and `cellscan_nr` (`scs_khz` 15 or 30), each reporting its cell and the clock error it measures. `cellscan_lte` takes the radio's full rate up to 20 MS/s, so a HackRF at 16 or 20 MS/s gets SIB1 live too; this was checked on a real 10 MHz cell with two antennas.

`cellscan_nr` searches ±100 kHz around the frequency you give it, enough for a radio off by 25 ppm at 3.8 GHz, and looks once every half second so it keeps up at 8 MS/s. Tune it to the block's GSCN raster frequency. A 5G sync block is 3.6 MHz (15 kHz spacing) or 7.2 MHz (30 kHz) wide and comes in short bursts, so it barely shows in an averaged sweep; narrow peaks a sweep shows are not sync blocks.

## Nothing decodes?

- Pick a channel with a strong, always-on 200 kHz carrier. Many channels are empty or used by 4G/5G.
- A very large clock error can put the carrier outside the window. Check in the spectrum that the carrier sits near the channel you picked.
- Lower the gain if the spectrum shows many copies of strong masts.
- Let a cold dongle warm up for a few minutes first.
- There may be no 2G left in your area. Use LTE or a known signal instead.

## Legal and privacy

Receiving the broadcast part of a mobile network is generally allowed in Denmark and the rest of the EU. RustSDR deliberately reads only the cell information every phone sees before it connects, and never calls, messages, paging or subscriber identities. This is not legal advice.

## Links

- [3GPP TS 45.002](https://www.3gpp.org/DynaReport/45002.htm): how GSM organises its channels in time.
- [Wikipedia: GSM](https://en.wikipedia.org/wiki/GSM)
- [Signal Identification Wiki: 2G (GSM)](https://www.sigidwiki.com/wiki/2G_%28GSM%29_Global_System_for_Mobile_Communications)
