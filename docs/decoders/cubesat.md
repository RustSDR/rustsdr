# Amateur satellites (cubesat telemetry)

Small satellites built by universities and radio amateurs send telemetry packets on the amateur bands, and RustSDR shows each packet as it comes down.

## What it is

A cubesat is a satellite the size of a milk carton or a shoebox. Most send a beacon every few seconds to a minute: battery voltage, temperatures, solar panel currents, sometimes a short text. They pass over at about 7.5 km/s, so each one is heard for about 10 minutes, a few times a day.

RustSDR decodes the most common packet formats:

- **AX.25 at 1200 baud, AFSK.** The same packets as APRS: two audio tones on FM.
- **AX.25 at 9600 or 4800 baud, G3RUH FSK.** The bits are scrambled so the signal has no long runs of one tone.
- **GOMspace AX100 frames (ASM + Golay).** Many cubesats use this radio. Each frame has a sync word, a length field that corrects 3 bit errors, and Reed-Solomon error correction that fixes up to 16 wrong bytes. Frames that also carry a convolutional code are decoded too.
- **GOMspace AX100 "Reed-Solomon mode".** The same radio's other framing: G3RUH-scrambled bits, a length byte and Reed-Solomon, at 4800 or 9600 baud.
- **GOMspace U482C at 4800 baud AFSK** (GOMX-1, AU02, AU03 and others): tones of 2400 and 4800 Hz on FM, the ASM + Golay framing with its own sync word.
- **CCSDS frames** at 4800 or 9600 baud FSK or BPSK: a sync word, scrambling, Reed-Solomon (in either of its two byte forms, up to five codewords interleaved), and for "concatenated" frames a convolutional code in any of its four conventions, with or without differential coding. The frame sizes are the ones satellites use (114, 128, 223, 892 and 1115 bytes).
- **BPSK at 1200, 2400, 4800 and 9600 baud.** AX.25 with or without the G3RUH scrambler, CCSDS concatenated frames, and at 1200 baud FUNcube's differential BPSK with **AO-40 FEC** (a spread-out sync vector, interleaving, a convolutional code and two Reed-Solomon codewords for 256 bytes of telemetry).
- **FSK at 1200, 1250, 2400, 2500, 4800, 5000, 9600, 12500 and 19200 baud.** 19200 baud needs the radio at 96 kS/s or more.
- **USP** (the SPUTNIX satellites, 1200 to 19200 baud FSK): a long sync word, a code for the frame length, a convolutional code and Reed-Solomon around an AX.25 frame.
- **GEOSCAN** (Geoscan-Edelveis and the Geoscan satellites, 9600 baud FSK): fixed-length frames with whitening and a CRC.
- **Mobitex and Mobitex-NX** (BEESAT, TechnoSat and other TU Berlin satellites, 4800 and 9600 baud FSK): a header with the callsign, then blocks of 18 bytes, each with its own small error-correcting code and CRC. A block checks when each of its small codes can be corrected and its CRC holds. A frame is shown when at least one block checks; the last bytes mark the blocks that failed. BEESAT-1 sends no callsign (shown as `BEESAT-1`, and only when its header's code and its first block check); BEESAT-9 always sends 32 blocks, which RustSDR knows from its callsign DP0BEM even when the block count in the header is damaged.
- **SMOG-P, SMOG-1, ATL-1 and MRC-100** (1250, 2500, 5000 and 12500 baud FSK): AO-40 FEC frames, long (256 bytes) and short (128 bytes), repeat-accumulate (RA) coded frames, and SMOG-P's signalling frames (64 bytes with no check of their own, so a few wrong bytes are possible).
- **AX5043 FEC frames** (CAPE-3, 1200 baud FSK): a repeated sync word, a short interleaver, a convolutional code and HDLC with a CRC.
- **Swiatowid's image packets** (9600 baud FSK): each packet is cut into 58-byte pieces, each with Reed-Solomon that fixes up to 5 wrong bytes; every piece that checks is shown as one entry (a block number and 46 bytes of a JPEG picture).
- **BPSK at 400 baud with Manchester coding and AO-40 FEC**: the old AO-40 beacon and today's QO-100 beacon (on 10 GHz, through an LNB and in SSB). AO-40's uncoded frames (512 bytes and a CRC) on the same signal are decoded too, for old recordings.

## Where and when to hear it

- **70 cm, 435–438 MHz:** where most cubesats send.
- **2 m, 145.800–146.000 MHz:** some satellites, and the space station's packet digipeater on 145.825 MHz.

Look up the satellite's downlink frequency (gr-satellites and SatNOGS list them) and when it passes over you (the Map's Satellites view, Gpredict or heavens-above.com). Tune that frequency yourself.

**Tuning BPSK:** the BPSK receivers follow up to about a fifth of the baud rate off the tuned frequency (±250 Hz at 1200 baud, ±2 kHz at 9600 baud), so keep a BPSK satellite closer to the dial than an FM one.

**Doppler:** the satellite's frequency moves by up to ±10 kHz on 70 cm (±3.5 kHz on 2 m) during a pass. Pick the satellite in the Map's Satellites view (add it to `satellites.json` if it is not listed) and set your location, then use one of these:

- *Correct the Doppler shift in the decoder* on the decoder's page: the radio stays on the downlink and the decoder takes the shift out itself, from the satellite's orbit (TLE) and your location. Tune the downlink before you turn it on; after retuning, turn it off and on again.
- *Track Doppler* in the Map: the receiver's tuning follows the satellite once a second.

Use one, not both. An outside tracker such as Gpredict can steer the frequency through the rigctl server instead.

The same Doppler slide can also tell where you are: the 🎯 Position tab's *Satellite Doppler* section measures a cubesat beacon's carrier through a pass and works out your position from it. See [Satellite Doppler](../guide.md#satellite-doppler-your-position-from-satellite-passes).

## What you need

- An RTL-SDR or another receiver for 145 and 435 MHz.
- An antenna outdoors with a clear view of the sky. A simple vertical or a turnstile works for strong satellites; a small handheld Yagi pointed at the satellite works much better.

## What you will see in RustSDR

One entry per packet, newest first: the satellite name you typed, the format (for example `G3RUH 9600`, `AX100 RS 4800`, `U482C 4800`, `CCSDS 9600`, `USP 9600 AX.25`, `Mobitex 4800`, `BEESAT-1 4800`, `SMOG RA 1250`, `SMOG signalling 1250`, `AX5043 1200`, `Swiatowid 9600`, `BPSK 1200 AO-40` or `BPSK 400 AO-40 uncoded`), the sender and destination callsigns for AX.25 (the callsign for Mobitex), the number of bytes, the bytes as text (dots for bytes that are not letters) and as hex. Hover an entry for all its fields; the copy button copies them as JSON.

Type the satellite's name in the **Satellite** field before a pass: it is put on every packet received after that.

Telemetry values (volts, degrees): each satellite has its own layout, and the SatNOGS project describes many of them. Type the layout's name in **Telemetry layout** (empty uses the satellite name, e.g. `bugsat1`) and click **Download**: RustSDR fetches it from the SatNOGS decoders list once, keeps it, and shows the values under every packet received after that. Nothing is downloaded until you click.

## Scan

There is no scan: a satellite is only on the air while it passes over.

## Nothing decodes?

- Check the pass times: outside a pass there is nothing to hear.
- Follow the Doppler shift: a 9600 baud signal needs to be within a few kHz.
- Many satellites use their own framing, or baud rates other than those above: those are not decoded.
- AX100 and U482C frames without Reed-Solomon are skipped: nothing tells them from noise.
- BPSK needs the satellite within a few hundred Hz at 1200 baud: let the decoder or *Track Doppler* follow it.

## Legal and privacy

Amateur satellite downlinks are meant for anyone to receive. This is not legal advice.

## Links

- [gr-satellites](https://github.com/daniestevez/gr-satellites): decoders for hundreds of satellites.
- [SatNOGS](https://satnogs.org/): a network of ground stations and a database of satellite frequencies.
- [AMSAT](https://www.amsat.org/): the amateur satellite organisation.
