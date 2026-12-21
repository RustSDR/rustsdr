# Amateur satellites (cubesat telemetry)

Small satellites built by universities and radio amateurs send telemetry packets on the amateur bands, and RustSDR shows each packet as it comes down.

## What it is

A cubesat is a satellite the size of a milk carton or a shoebox. Most send a beacon every few seconds to a minute: battery voltage, temperatures, solar panel currents, sometimes a short text. They pass over at about 7.5 km/s, so each one is heard for about 10 minutes, a few times a day.

RustSDR decodes the most common packet formats:

- **AX.25 at 1200 baud, AFSK.** The same packets as APRS: two audio tones on FM.
- **AX.25 at 9600 or 4800 baud, G3RUH FSK.** The bits are scrambled so the signal has no long runs of one tone.
- **GOMspace AX100 frames (ASM + Golay).** Many cubesats use this radio. Each frame has a sync word, a length field that corrects 3 bit errors, and Reed-Solomon error correction that fixes up to 16 wrong bytes.

## Where and when to hear it

- **70 cm, 435–438 MHz:** where most cubesats send.
- **2 m, 145.800–146.000 MHz:** some satellites, and the space station's packet digipeater on 145.825 MHz.

Look up the satellite's downlink frequency (gr-satellites and SatNOGS list them) and when it passes over you (the Map's Satellites view, Gpredict or heavens-above.com). Tune that frequency yourself.

**Doppler:** the satellite's frequency moves by up to ±10 kHz on 70 cm (±3.5 kHz on 2 m) during a pass. The decoder does not follow it by itself. Start the decoder on the downlink, then pick the satellite in the Map's Satellites view and turn on *Track Doppler* (add the satellite to `satellites.json` if it is not listed). An outside tracker such as Gpredict can steer the frequency through the rigctl server instead.

## What you need

- An RTL-SDR or another receiver for 145 and 435 MHz.
- An antenna outdoors with a clear view of the sky. A simple vertical or a turnstile works for strong satellites; a small handheld Yagi pointed at the satellite works much better.

## What you will see in RustSDR

One entry per packet, newest first: the satellite name you typed, the format (for example `G3RUH 9600` or `AX100 9600`), the sender and destination callsigns for AX.25, the number of bytes, the bytes as text (dots for bytes that are not letters) and as hex. Hover an entry for all its fields; the copy button copies them as JSON.

Type the satellite's name in the **Satellite** field before a pass: it is put on every packet received after that.

Telemetry values (volts, degrees) are not decoded: each satellite has its own layout. The SatNOGS project describes many of them; reading those layouts would need a download on request and is not done yet.

## Scan

There is no scan: a satellite is only on the air while it passes over.

## Nothing decodes?

- Check the pass times: outside a pass there is nothing to hear.
- Follow the Doppler shift: a 9600 baud signal needs to be within a few kHz.
- Many satellites use other formats (BPSK, AO-40 FEC, CCSDS, their own framing): those are not decoded yet.
- AX100 frames with a convolutional code, and AX100 "Reed-Solomon mode" frames, are not decoded.

## Legal and privacy

Amateur satellite downlinks are meant for anyone to receive. This is not legal advice.

## Links

- [gr-satellites](https://github.com/daniestevez/gr-satellites): decoders for hundreds of satellites.
- [SatNOGS](https://satnogs.org/): a network of ground stations and a database of satellite frequencies.
- [AMSAT](https://www.amsat.org/): the amateur satellite organisation.
