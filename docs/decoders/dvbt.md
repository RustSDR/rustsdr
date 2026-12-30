# Digital TV (DVB-T)

Terrestrial digital TV is sent in wide "multiplexes" that each carry several channels, and RustSDR finds them and reads their settings.

## What it is

DVB-T is the European standard for digital TV from masts on the ground, used since the late 1990s. A single 7 or 8 MHz channel, called a multiplex, carries several TV and radio programmes at once. The signal uses thousands of closely spaced carriers (OFDM), which makes it robust against echoes from buildings and hills. DVB-T2 is the newer, more efficient version.

RustSDR has two parts:

- **The finder** works with any radio, from about 1 MS/s. It looks at part of the channel and tells you whether it is DVB-T or DVB-T2, the number of carriers, the guard interval, and for DVB-T also the modulation, code rate, cell ID and signal quality.
- **The receiver** needs a wideband radio such as a HackRF (9.2 MS/s or more). On a DVB-T multiplex it lists the programmes and can record one as a `.ts` file, which VLC plays. RustSDR does not show the picture itself.

## Where and when to hear it

TV channels in Europe are numbered:

- **VHF Band III, channels 5–12** (7 MHz wide, 174–230 MHz).
- **UHF, channels 21–48** (8 MHz wide, 470–694 MHz). The channels above 48 now belong to mobile networks.

**Denmark has switched all terrestrial TV to DVB-T2.** The finder recognises these multiplexes, but the receiver can only open DVB-T, so in Denmark you can find multiplexes and read their type but not list programmes. Some multiplexes elsewhere in Europe still use DVB-T. TV masts send day and night.

## What you need

- **Any RTL-SDR** for finding multiplexes. **A HackRF** to list and record programmes on DVB-T.
- **A TV antenna.** A rooftop UHF antenna pointed at your nearest mast is best. A simple indoor antenna works near a mast.
- No special settings: the card chooses the sample rate.

## What you will see in RustSDR

After a scan, a list of channels found, each with its frequency, power and settings (DVB-T or DVB-T2, carriers, guard interval, modulation, code rate, cell ID, signal quality). Click one to tune there. With a HackRF on a DVB-T multiplex, you also see the programme list and a record button. Programme names with accented letters (æ, ø, å and others) come out right in every character set DVB-T uses for Latin, Cyrillic, Greek, Arabic, Hebrew and Thai names; the Chinese and Korean sets are not read yet.

With a wideband radio the receiver also measures the echoes in the channel. In a single-frequency network, where several masts send the same multiplex on the same channel, each mast arrives as its own path, a few to a hundred microseconds apart. The 🎯 Position tab can turn these delays into a position, but the signal does not say which mast is which: add each mast under Transmitters as a DVB-T transmitter with the id *MHz-path*, for example `546-2` for the second path to arrive on 546 MHz. Reflections from hills and buildings show as paths too.

With a wideband radio, tick **🔬 Probes inside** on the card to see the constellation of the
equalised cells (QPSK, 16-QAM or 64-QAM) as the receiver demaps them.


## Scan

**Available now:** *Scan channels* sweeps VHF 5–12 and UHF 21–48, then looks closely at every channel that looks like a multiplex. The radio is busy for 10–60 seconds while it scans.

## Nothing decodes?

- Run the scan first, and pick a channel it marks as found.
- Remember that Danish multiplexes are DVB-T2: the finder shows them, but programmes are only listed for DVB-T.
- Programmes need a wideband radio (HackRF at 9.2 MS/s or more). An RTL-SDR sees only part of the channel.
- Lower the gain. TV masts are strong, and overload hides the carriers.
- Point or move the antenna. Low signal quality means too weak a signal.

## Legal and privacy

Free-to-air TV is broadcast for the public, and receiving it is allowed. Encrypted pay-TV services are listed but not decrypted. Recordings are for your own use. This is not legal advice.

## Links

- [ETSI EN 300 744](https://www.etsi.org/deliver/etsi_en/300700_300799/300744/01.06.02_60/en_300744v010602p.pdf): the DVB-T standard.
- [ETSI EN 302 755](https://www.etsi.org/deliver/etsi_en/302700_302799/302755/01.04.01_60/en_302755v010401p.pdf): the DVB-T2 standard.
- [Wikipedia: Digital terrestrial television in Denmark](https://en.wikipedia.org/wiki/Digital_terrestrial_television_in_Denmark)
- [Wikipedia: DVB-T](https://en.wikipedia.org/wiki/DVB-T)
- [Signal Identification Wiki: DVB-T](https://www.sigidwiki.com/wiki/Digital_Video_Broadcasting_%E2%80%94_Terrestrial_%28DVB-T%29)
