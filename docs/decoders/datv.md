# Amateur digital TV (DVB-S/S2)

Radio amateurs send live digital TV through the QO-100 satellite and on their own UHF bands, and RustSDR receives it, names the stations and records the stream.

## What it is

DATV is amateur television sent the way satellite TV is: DVB-S (the first satellite standard, QPSK with a convolutional code and Reed-Solomon) or DVB-S2 (its successor, QPSK, 8PSK, 16APSK or 32APSK with much stronger LDPC and BCH codes). Hams use low symbol rates, from 66 000 to 2 million symbols a second, so a picture fits into a few hundred kilohertz. What comes out is an MPEG transport stream: the same container a TV broadcast uses, with the station's name in its service table.

RustSDR receives both standards. It finds by itself whether a signal is DVB-S or DVB-S2, its modulation and code rate (the MODCOD), the frame size and pilots, and the carrier phase. You pick the symbol rate. It shows the signal quality, the service names and the codecs, and records the whole transport stream as a `.ts` file that VLC or ffmpeg play. RustSDR does not show the picture itself.

## Where and when to hear it

- **QO-100 (Es'hail-2)**, the geostationary amateur satellite over 26° east, seen from Europe, Africa, the Middle East and India. Its wideband transponder sends on 10491–10499 MHz. A beacon at **10491.5 MHz** sends DVB-S2 (QPSK 4/5, 1.5 MS/s) all the time; stations use the channels above it, often at 333 or 500 kS/s.
- **70 cm**, around 437 MHz, and **23 cm**, around 1255 MHz: terrestrial DATV repeaters and stations, often at 333 kS/s. Frequencies vary by country.

## What you need

- **For QO-100:** a satellite dish (60 cm or more) pointed at 26° east with a 10 GHz LNB. The LNB moves the signal down to UHF: a common LNB with a 9750 MHz oscillator puts the beacon at 741.5 MHz. Set the LNB up as a converter in Settings to tune in 10 GHz figures, or use the "via 9750 MHz LNB" band. An RTL-SDR at 2.4 MS/s receives the beacon. Many LNBs need power from a bias tee, and a cheap LNB drifts by tens of kilohertz as it warms up.
- **For 70 and 23 cm:** a UHF antenna and any radio; 333 kS/s fits in an RTL-SDR at 1 MS/s.
- The radio must run at 1.5 times the symbol rate or more; the card sets the rate for its bands.

## What you will see in RustSDR

A DVB-S2 signal can carry several input streams, each with its number (ISI); RustSDR lists them, follows the first one it sees, and lets you pick another under Stream. A stream can also carry data instead of TV: GSE (Generic Stream Encapsulation), which packs IP packets. RustSDR then lists the latest packets under GSE packets with their protocol, label, length and, for IPv4 and IPv6, the source and destination address; it does not pass the packets on to your computer's network.

The standard, MODCOD and frame type ("DVB-S2 · QPSK 4/5 · short, pilots"), the symbol rate, the signal quality (MER) and the carrier offset; how many transport stream packets came through and how many were damaged; the services with their name, provider and codecs; and a button that records the transport stream to Movies/RustSDR. The demo radio has the QO-100 beacon at 741.5 MHz.

## Nothing decodes?

- Check the symbol rate: the receiver does not find it by itself. The QO-100 beacon is 1500 kS/s.
- Look at the spectrum: the signal should be a flat-topped block about 1.35 times the symbol rate wide, in the middle of the view.
- An LNB's oscillator can be off by a few hundred kilohertz: tune onto the block you see.
- MER under about 4 dB (QPSK), 8 dB (8PSK), 11 dB (16APSK) or 14 dB (32APSK) is too weak: point the dish more carefully or use a bigger one.
- DVB-S2X is not received, nor transport streams with ISSY or null-packet deletion (used in broadcasting, not by hams), nor generic streams of fixed-length packets.

## Legal and privacy

Amateur TV is sent for anyone to receive. Recordings are for your own use. This is not legal advice.

## Links

- [ETSI EN 300 421](https://www.etsi.org/deliver/etsi_en/300400_300499/300421/01.01.02_60/en_300421v010102p.pdf): the DVB-S standard.
- [ETSI EN 302 307-1](https://www.etsi.org/deliver/etsi_en/302300_302399/30230701/01.04.01_60/en_30230701v010401p.pdf): the DVB-S2 standard.
- ETSI TS 102 606-1: Generic Stream Encapsulation (GSE).
- [AMSAT-DL: QO-100](https://amsat-dl.org/en/p4-a-nb-transponder-bandplan-and-operating-guidelines/): band plan and operating guidelines.
- [BATC: QO-100 wideband](https://wiki.batc.org.uk/QO-100_WB_Bandplan): the wideband transponder's band plan.
