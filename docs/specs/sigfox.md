# Spec: Sigfox uplink (receive only)

- **Sources:** (rows in `KNOWLEDGE.md` § Provenance)
  - The public Sigfox radio specification ("Sigfox Connected Objects: Radio Specifications", EP-SPECS
    rev. 1.3): zones, uplink bit rate, frame layout, length indicator table, frame types, convolution codes.
  - Florian Euchner's public write-up of the Sigfox protocol: facts only (preamble, frame types, CRC).
    The `renard` / `librenard` / `renard-phy` code has no licence and was not read.
  - `adswill/OnAir-SDR` `sigfox_proto.h/.cpp` (GPL-3.0-or-later): read for the tables above and the CRC
    start value only; no code taken (its section 7(b) attribution term would then apply).
- **Implemented in:** `plugins/channels/packets/src/sigfox.rs` (channel `sigfox`, events `sigfox`).
- **Tests:** `frame_layer_round_trip`, `frame_type_survives_one_bit_error`, `three_copies_in_noise_give_one_message`
  (`sigfox.rs`); demo `sigfox_sensor` (`plugins/devices/demo/src/tests.rs`).

## Radio (zone RC1)

- Uplink band 868.034–868.226 MHz (192 kHz around 868.130 MHz). Each message goes out as one frame or as
  three copies, one after the other, each on its own frequency chosen by the device anywhere in the band.
- D-BPSK at 100 bit/s; the signal is about 100 Hz wide. The specification does not say which bit value is
  the phase change: the transmitter here inverts the phase for a 0, the receiver tries both.
- Other zones (RC2/RC4 at 600 bit/s on 902.2 / 920.8 MHz, RC3/RC5/RC6) are not covered.

## Frame (bits MSB first)

| Field | Bits | Content |
|---|---|---|
| Preamble | 19 | 1010101010101010101 |
| Frame type | 13 | container size and copy number (table below) |
| Container | 8 × size | LI (2), BF (1, asks for a downlink), REP (1), sequence number (12), device ID (32, bytes in reverse order), payload, MAC |
| CRC | 16 | CRC-16 x^16 + x^12 + x^5 + 1 over the container, start 0, result inverted |

Container and CRC go through the copy's convolution code: copy 1 none, copy 2 1 + X + X², copy 3
1 + X² (one output bit per input bit, coder starting at 0; the receiver inverts it bit by bit).

| Container (bytes) | Copy 1 | Copy 2 | Copy 3 | Payload by LI 0 / 1 / 2 / 3 |
|---|---|---|---|---|
| 8 | 0x06B | 0x6E0 | 0x034 | 0 / – / bit 0 / bit 1 |
| 9 | 0x08D | 0x0D2 | 0x302 | 1 / – / – / – |
| 12 | 0x35F | 0x598 | 0x5A3 | 4 / 3 / 2 / – |
| 16 | 0x611 | 0x6BF | 0x72C | 8 / 7 / 6 / 5 |
| 20 | 0x94C | 0x971 | 0x997 | 12 / 11 / 10 / 9 |
| 16, control | 0xF67 | 0xFC9 | 0x11BE | as 16 |

The MAC fills the container after the payload (container − 6 − payload bytes). It needs the device's
secret key, so it is shown and never checked. Payloads are shown as bytes; many devices encrypt them and
nothing is decrypted.

## Receiver

1. Spectrogram of the channel (bins of about 60–100 Hz, half overlap, 8 frames averaged); a bin 3.1× over
   the median that is a local peak is a narrow carrier. Peaks within 350 Hz belong to one track.
2. A track that has been seen for 0.3 s or more and then is gone for 0.15 s is a burst; the last 3.5 s of
   IQ are kept, so its samples (with a little before and after) are cut out.
3. The burst is mixed to its frequency and summed to 20 samples a symbol; the square of the samples gives
   the carrier's fine frequency (a BPSK signal squared is a line at twice its frequency); the symbol timing
   is the alignment with the most energy per symbol.
4. Differential products of neighbouring symbols give the bits; a slow drift is taken out by the average
   turn of the squared products over 31 symbols.
5. Every start where 17 of the 19 preamble bits fit is tried, in both polarities: the frame type (one bit
   error allowed, when the nearest entry is unique), the convolution code inverted, the CRC checked.
6. Copies of one message (same device and sequence number within 20 s) give one event.

## Event `sigfox`

`{protocol: "Sigfox", id: device ID (8 hex digits), crc_ok: true, seq, frame_type, copy, payload (hex),
mac (hex), downlink_request, freq_hz (from the channel centre), rssi_db, summary}`; `bit` for a one-bit
message, `control: true` for control frames.
