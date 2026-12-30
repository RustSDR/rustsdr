# Spec: smart-home and metering packets (Z-Wave, Wireless M-Bus, Bluetooth LE advertising, IEEE 802.15.4 / Zigbee, nRF24, ANT+)

- **Spec author:** a spec author, from public specifications only (no implementation of any of these protocols was read). These are open standards, so the same agent also implemented them (`plugins/channels/packets`).
- **Sources:** (rows in `KNOWLEDGE.md` § Provenance)
  - ITU-T G.9959 (01/2015), freely downloadable from itu.int: PHY clause 7.1 (rates, modulation, symbol mapping, preamble, SOF, EOF), MAC clause 8.1.3 (MPDU fields, frame control, header types, multicast mask, checksum, CRC-16).
  - EN 13757-4 as profiled by the OMS specification (Open Metering System, volume 2), general knowledge of the published documents: mode T/C/S chip rates, headers and sync words, 3-out-of-6 table, frame formats A and B, CRC polynomial; EN 13757-3 DIF/VIF coding for the data records. Not re-read for this spec; see open questions.
  - Bluetooth Core Specification (Vol 6 Part B: air interface packets, whitening, CRC; Vol 3 Part C / Core Specification Supplement: AD types) and the Bluetooth SIG Assigned Numbers (company identifiers, 16-bit UUIDs).
  - IEEE 802.15.4 (2.4 GHz O-QPSK PHY: chip table, half-sine shaping, PPDU; MAC frame format and FCS); Zigbee specification (NWK frame control and header, APS data frame header); Zigbee Cluster Library (cluster ids).
  - The Z-Wave Alliance application command class specification (command class ids and the Set/Get/Report numbers used).
  - Black-box observation: a 40 s RTL-SDR recording at 868.3 MHz of a working Z-Wave network (not committed). It confirmed the R1/R2 PHY and MAC and showed the layout of the routing header that G.9959 leaves out of scope (below).
- **Checks** come from the CRC catalogue check values of the named algorithms ("123456789") and from round trips through our own transmitters.

## Implementation status
- **Implemented in:** `plugins/channels/packets/src/` (`phy.rs` common receiver, `zwave.rs`, `wmbus.rs`, `ble.rs`, `zigbee.rs`, `nrf24.rs`, `ant.rs`, `homeauto.rs`, `wisun.rs`, `zigbee_subghz.rs`; `thread.rs` reads Thread frames from the 802.15.4 receiver); the layers above the link layer are in `wmbus/` (`app.rs`, `records.rs`, `crypto.rs`, spec `wmbus-application.md`) and `zwave_cc.rs`, `zwave_sec.rs` (spec `zwave-commands.md`). Per-session "device #N" numbering is the shared `Labels` in `crates/sdr-plugin-api/src/lib.rs`. CRC-16 for Z-Wave R3, wM-Bus (0x3D65, inverted) and the 802.15.4 FCS comes from `crates/sdr-dsp/src/crc.rs` (`crc16`, `crc16_lsb`).
- **Done:** every section below: common receiver, Z-Wave R1/R2/R3 with multicast mask and the observed routing header, wM-Bus T1/C1 (formats A and B)/S1, BLE advertising on 37/38/39 and extended advertising on the secondary channels, on LE 1M, LE 2M and LE Coded, 802.15.4 O-QPSK and the 868/915 MHz BPSK PHYs with MAC (frame version 2 too: PAN ID rules, header and payload IEs), Zigbee NWK and unsecured APS headers.
- **Partial:** Z-Wave R3 routed frames (header type 8) are not unpacked.
- **Not implemented:** MiLight, Living Colors, Ansluta (other radios); Z-Wave Long Range.
- **Tests:** `check_values` (CRC check values) in `zwave.rs`, `wmbus.rs`, `ble.rs`; `round_trip_all_rates`, `recorded_r1_frame_round_trip`, `routed_frames_from_a_recording`, `multicast_mask` (`zwave.rs`); `round_trip_all_modes`, `records_and_header` (`wmbus.rs`); `round_trip_each_channel`, `decodes_ad_structures_without_addresses`, `extended_adverts_on_each_phy` (`ble.rs`); `chip_table`, `decodes_mac_nwk_aps`, `frame_version_2_with_header_ies`, `round_trip_with_noise_and_offset` (`zigbee.rs`); `round_trip_both_phys`, `chip_sequence` (`zigbee_subghz.rs`), demo `zigbee_bpsk_switches`; `fsk_round_trip`, `grab_finds_inverted_sync` (`phy.rs`); `conformance`, `labels_number_devices_without_keeping_addresses` (`lib.rs`); `check_values` in `crates/sdr-dsp/src/crc.rs`; demo radio `smart_home_packets` (`plugins/devices/demo/src/tests.rs`).
- **Deviations from this spec:** wM-Bus and Z-Wave are no longer only "shown as encrypted": they decrypt with a key the user entered per device (per meter, or per Z-Wave HomeID); everything else stays opaque. The common receiver does not freeze the slicer threshold during an 802.15.4 frame.
- **`shortcut:` limits in the code:**
  - `zwave.rs`: routing header layout read from recordings, not G.9959; R3 routed frames not unpacked.
  - `zigbee.rs`: slicer threshold not frozen during a frame (MSK chips are balanced enough).
  - `wmbus/app.rs`: two limits, listed in `wmbus-application.md`.
  - `crates/sdr-plugin-api/src/lib.rs` (`Labels`): forgets every device after 50 000 in one session.

## Behaviour

### Common receiver
One 2-FSK receiver per data rate: mix to the carrier, low-pass (cutoff deviation + 0.8 × symbol rate), FM discriminator, moving average over 0.6 symbol, symbol clock pulled 15 % towards each zero crossing, slicing threshold halfway between the tracked high and low levels at the symbol centres (frozen during a frame). When the signal power (averaged over one symbol) jumps above 10× its 32-symbol average, a burst has started: the threshold restarts centred and the first two symbols do not move it, because noise between bursts leaves it anywhere and BLE's 8-bit preamble is too short to pull it back. A sync pattern (preamble tail + sync word, 32 symbols, exact, either polarity) starts a frame; the protocol's length field says how many symbols follow.

### Z-Wave (G.9959)
| Rate | Bit rate | Coding | Modulation | Separation | Carrier |
|---|---|---|---|---|---|
| R1 | 9.6 kbit/s (19.2 kbaud) | Manchester | FSK | 40 kHz | channel + 20 kHz |
| R2 | 40 kbit/s | NRZ | FSK | 40 kHz | channel |
| R3 | 100 kbit/s | NRZ | GFSK BT 0.6 | 58 kHz | channel |

- EU channel B 868.40 MHz (R1 at 868.42), channel A 869.85 MHz (R3); US 908.40 / 916.00 MHz. Data rate accuracy and carrier error ±27 ppm.
- NRZ: symbol 0 = centre + separation/2, symbol 1 = centre − separation/2. Manchester: 0 = low-to-high frequency step, 1 = high-to-low.
- Preamble bytes 0x55, at least 10 (R1/R2), 24 or 40 (R3); SOF 0xF0; R1 ends with 8 symbols without transition (EOF). Bits MSB first.
- MPDU (channel configurations 1/2, R1/R2): HomeID (4), source node (1), frame control (2), length (1: whole MPDU incl. checksum), destination node (1), payload, checksum (1).
- Channel configuration 3 (R3): the same, but a sequence-number byte follows the length; CRC-16 (2) at the end.
- Frame control byte 1: bit 7 routed (R1/R2), bit 6 ack request, bit 5 low power, bit 4 speed modified, bits 3–0 header type (1 singlecast, 2 multicast, 3 ack, 8 routed (R3)). Byte 2 (R1/R2): bits 6–5 beaming, bits 3–0 sequence number.
- Destination 0xFF = broadcast. Multicast: control byte (bits 7–5 address offset × 32, bits 4–0 mask length) and mask bytes; bit k of mask byte i = node offset + 8i + k + 1.
- Checksum R1/R2: XOR of every byte from HomeID to payload, starting from 0xFF. R3: CRC-16 x^16+x^12+x^5+1, initial 0x1D0F, sent high byte first.
- Length limits used: 10–64 (R1/R2), 12–170 (R3).
- Routing header (observed, R1/R2 routed frames): status byte, then a byte whose high nibble is the number of repeaters (low nibble: hop index), then the repeaters' node ids; the command follows. Routed acknowledgements have nothing after the repeaters.
- Command classes shown by name (0x20 Basic, 0x25 Switch Binary, 0x26 Switch Multilevel, 0x30/0x31 Sensor Binary/Multilevel, 0x32 Meter, 0x71 Notification, 0x80 Battery, 0x84 Wake Up, 0x98/0x9F Security S0/S2 = encrypted, …); Set (1) / Get (2) / Report (3) for Basic, Switch Binary/Multilevel and Battery with their value.
  - Superseded by `zwave-commands.md`: `zwave_cc.rs` decodes every command class listed there, and S0/S2 frames are decrypted with network keys the user entered for their own HomeID. Without such a key they are still shown as encrypted.

### Wireless M-Bus (EN 13757-4, OMS)
| Mode | Frequency | Chip rate | Coding | Deviation |
|---|---|---|---|---|
| T1 | 868.95 MHz | 100 kchip/s | 3-out-of-6 | ±50 kHz |
| C1 | 868.95 MHz | 100 kchip/s | NRZ | ±45 kHz |
| S1 | 868.30 MHz | 32.768 kchip/s | Manchester | ±50 kHz |
| N (a, b, e, f) | 169.40625–169.46875 MHz, 12.5 kHz channels | 4.8 kbit/s GFSK | NRZ | ±2.4 kHz |
| N (c, d) | 169.43125, 169.44375 MHz | 2.4 kbit/s GFSK | NRZ | ±2.4 kHz |

- T and C header: preamble (01)×n then 0000111101; the last 16 chips form 0x543D. C follows with 0x54CD (frame format A) or 0x543D (format B). T data are 3-out-of-6 code words (high nibble first): 0→010110, 1→001101, 2→001110, 3→001011, 4→011100, 5→011001, 6→011010, 7→010011, 8→101100, 9→100101, A→100110, B→100011, C→110100, D→110001, E→110010, F→101001.
- N header and framing are F2's: preamble (01)×n, F6, then 8D (frame format A) or 72 (format B). The 2.4 kbit/s channels are read by the F2 receiver and reported as F2.
- N channel g (169.4375 MHz, 50 kHz): 4-GFSK, BT 0.5, 9.6 ksym/s (19.2 kbit/s), frequencies −7.2, −2.4, +2.4, +7.2 kHz (inner ±2.4, outer ±7.2, 70–130 % allowed), preamble and sync 16 symbols each. Preamble (01…), F6 and the format byte (8D / 72) go on the outer frequencies as 2-FSK (1 high); then two bits per symbol, the first sent first: 11 +7.2, 10 +2.4, 00 −2.4, 01 −7.2 kHz (Gray). Framing and block CRCs are F2's. Sources: the N-mode tables of EN 13757-4 as reproduced in TI application note AN121 (SWRA423: frequencies, deviation, BT, lengths); the symbol mapping is TI CC112x's default 4-FSK mapping (user's guide SWRU295, table 13), which AN121 uses for N, and agrees with Silicon Labs' public radio-configurator settings for N2g (same 16-bit sync as the 2-FSK N channels, its default mapping). The standard itself was not read; no recording of a channel g meter checks it. Receiver: the shared 2-FSK receiver at the outer deviation finds the sync; inside the frame its clock stays put (4-level zero crossings sit off the symbol boundaries) and the format byte's four high and four low symbols set the four decision levels, which then follow the data. Events: protocol "wM-Bus N", `channel` "g".
- S header: preamble (01)×n then 000111011010010110, then Manchester data. The Manchester convention is not assumed: the receiver uses the one under which the first block's CRC passes.
- Frame format A: block 1 = L, C, M (2, little endian), A (ID 4 bytes BCD little endian, version, device type) + CRC; then blocks of 16 bytes + CRC, the last shorter. L counts the bytes after L without CRCs. Format B: L counts the CRCs too; one CRC ends block 2 (frame ≤ 128 bytes from L), a longer frame has block 3 with its own CRC.
- CRC: x^16+x^13+x^12+x^11+x^10+x^8+x^6+x^5+x^2+1 (0x3D65), initial 0, result inverted, sent high byte first.
- Manufacturer: three letters of 5 bits each (bits 14–10, 9–5, 4–0), value + 64.
- CI 0x7A: short transport layer (access number, status, configuration 2 bytes); 0x72: long (ID, M, version, type, then the same 4 bytes); 0x78: no transport layer; 0x8C: short extended link layer (2 bytes), then the next CI; 0x8D: extended link layer with encryption. Configuration bits 12–8 = security mode; non-zero = encrypted (was: "shown, never decrypted"; the implementation decrypts modes 5 and 7 and ELL AES-CTR with a key the owner entered for that meter, per `wmbus-application.md` §4; other frames stay opaque).
- Records (EN 13757-3): DIF bits 3–0 data coding (0 none, 1–4 int 8–32, 5 real32, 6 int48, 7 int64, 9–C BCD 2–8 digits, E BCD 12 digits, D variable), bits 5–4 function, bit 6 storage LSB, bit 7 DIFE follows; 0x2F idle filler; 0x0F/0x1F manufacturer data ends the records. VIF bit 7 = VIFE follows. Shown: storage 0, instantaneous, no DIFE, with VIF energy Wh (E000 0nnn, 10^(nnn−3) Wh), energy J, volume (E001 0nnn, 10^(nnn−6) m³), mass, power, volume flow, flow/return/external temperature (10^(nn−3) °C), temperature difference, pressure, heat cost allocator units.
  - The "Shown:" subset is superseded: `wmbus/records.rs` walks every record with all data codings, DIFEs, VIF/VIFE tables and storage numbers as `wmbus-application.md` §5 describes.

### Bluetooth LE advertising (Core Spec Vol 6 Part B)
- 1 Mbit/s GFSK, BT 0.5, modulation index 0.5 (±250 kHz); binary 1 = positive deviation. Channels 37/38/39 = 2402/2426/2480 MHz.
- Packet: preamble 8 bits (alternating, first bit equals the access address LSB), access address 0x8E89BED6, PDU (header 2 bytes + payload), CRC 3 bytes. Everything LSB first; the CRC is sent from register position 23 down.
- Whitening of PDU and CRC: 7-bit LFSR x^7+x^4+1; position 0 preset to 1, positions 1–6 to the channel index (MSB in position 1); output = position 6, fed back to position 0 and XORed into position 4.
- CRC-24 x^24+x^10+x^9+x^6+x^4+x^3+x+1 over the PDU, register preset 0x555555 (position 0 = LSB).
- The receiver does not need to know the channel: the 40 seeds give 40 lengths; the frame ends at the first whose CRC passes.
- Extended advertising (PDU type 7: ADV_EXT_IND on 37–39, AUX_ADV_IND on 0–36 with the same access address and CRC preset): payload = extended header length (bits 5–0) and AdvMode (bits 7–6), then, when the length is not 0, a flags byte whose bits 0–6 say which fields follow in this order: AdvA 6, TargetA 6, CTEInfo 1, ADI 2 (DID bits 11–0, SID bits 15–12), AuxPtr 3 (channel index bits 5–0, CA, offset units; 13-bit offset, aux PHY bits 23–21: 0 1M, 1 2M, 2 Coded), SyncInfo 18, TxPower 1; ACAD fills the rest of the header; AdvData (AD structures) follows it.
- LE 2M: 2 Mbit/s GFSK, BT 0.5, ±500 kHz, preamble 16 alternating bits; packet otherwise as LE 1M. Used on the secondary channels only.
- LE Coded: 1 Msym/s GFSK as LE 1M. Preamble 80 symbols, 00111100 ten times, uncoded. FEC block 1: access address (32), CI (2: 0 = block 2 at S=8, 1 = S=2), TERM1 (3 zeros), always S=8. FEC block 2: whitened PDU and CRC, TERM2 (3 zeros), at the CI's S. Bits LSB first as everywhere. Whitening comes before the FEC. FEC encoder: non-recursive, non-systematic, rate 1/2, K=4, G0 = 1 + D + D² + D³, G1 = 1 + D² + D³, from the zero state over both blocks, G0's bit first. Pattern mapper: S=8 sends coded 0 as 0011 and 1 as 1100; S=2 sends each coded bit as it is. So S=8 is 8 symbols per bit (125 kbit/s), S=2 is 2 (500 kbit/s).
- The receiver runs a second FSK receiver at 2 Mbit/s for LE 2M, and on the LE 1M symbols a second sync hunter for LE Coded: the coded access address's last 64 symbols with up to 6 wrong, then the CI whose 40 coded CI and TERM1 symbols are closest (at most 8 wrong), then block 2 by Viterbi (8 states, the shared `sdr_dsp::viterbi::Trellis`; a coded bit's soft value counts its symbols that fit 0's pattern less those that fit 1's). The header is decoded from its first 24 bits, which gives each channel's frame length; the frame ends at the first length whose CRC passes.
- Header byte 0: bits 3–0 PDU type (ADV_IND, ADV_DIRECT_IND, ADV_NONCONN_IND, SCAN_REQ, SCAN_RSP, CONNECT_IND, ADV_SCAN_IND, ADV_EXT_IND), bit 6 TxAdd (random address), bit 7 RxAdd; byte 1 length. Payload: AdvA (6) + AD structures (length, type, data): 0x01 flags, 0x02/0x03 16-bit UUIDs, 0x06/0x07 128-bit UUIDs, 0x08/0x09 name, 0x0A TX power, 0x16 service data, 0xFF manufacturer data (company id, little endian). Apple data starting 02 15 = iBeacon.
- Project privacy rule: addresses are replaced by "device #N", numbered per channel in order of first appearance, from a keyed hash kept in memory only.

### nRF24L01+ (Enhanced) ShockBurst
- GFSK, 250 kbit/s (±160 kHz), 1 Mbit/s (±160 kHz) or 2 Mbit/s (±320 kHz); channel k at 2400 + k MHz (0–125). Everything MSB first.
- Preamble 0xAA or 0x55: its last bit differs from the address's first, so nine alternating bits end on the address's first bit. Address 3–5 bytes; packet control field (Enhanced ShockBurst only): 6-bit payload length (0–32), 2-bit PID, no-ack flag; payload; CRC-16 (0x1021 from 0xFFFF) or CRC-8 (0x07 from 0xFF) over address, control field and payload, bit-aligned.
- No sync word is known, so `phy::Hunt` tries every point after a preamble heard 6 dB over the noise floor; widths 5, 4, 3 and CRC-16 before CRC-8, the first whose CRC passes. ShockBurst (no control field) only with the payload length the user sets. A CRC-8 frame counts from its address's second sighting.
- MySensors (protocol 2): last, sender, destination, version (bits 1–0) | signed | length << 3, command (bits 2–0) | echo flags | payload type << 5, value type, sensor, value (types: string, byte, int16, uint16, int32, uint32, custom, float32 + precision byte; little endian). Logitech Unifying: 5, 10 or 22 bytes summing to 0, frame type in byte 1 (0xC2 mouse, 0xC1/0xD3 keystrokes, 0x40/0x4F keep-alive). Microsoft mouse: 19 bytes, 08 90, XOR of all bytes 0xFF.

### ANT / ANT+
- GFSK 1 Mbit/s, ±160 kHz; ANT+ on 2457 MHz. Preamble 0xAA or 0x55, then 17 bytes MSB first: network key (LE; 0xC5A6 = ANT+), device number (LE), device type (bit 7 pairing), transmission type, length, 8-byte data page, CRC-16 (0x1021 from 0xFFFF; 0 over all 17 bytes).
- Pages read: heart rate (120: byte 6 beat count, byte 7 heart rate), speed and cadence (121: cadence time, cadence revolutions, speed time, speed revolutions, 16-bit LE each), cadence (122) and speed (123) (bytes 4–5 event time in 1/1024 s, 6–7 revolutions), temperature (25, page 1: bytes 6–7 signed 0.01 °C), power (11, page 0x10: byte 3 cadence, bytes 6–7 power in W). Rates come from two messages of one device. Other devices: type, page and the page in hex, except pages carrying a serial number (81, and heart-rate page 2).

### 868 MHz home automation (`homeauto.rs`)
- Sources: the FHEM, culfw, Homegear, PCA 301 sketch and thelsing/knx rows in `KNOWLEDGE.md` § Provenance (facts only).
- MAX! and Homematic BidCoS: CC1101 2-FSK 10 kbit/s, ±19 kHz on 868.3 MHz; sync C626C626 (MAX!) or E9CAE9CA (BidCoS); PN9 whitening over length, data and CRC; CRC-16 0x8005 from FFFF over length and data. MAX!: length, counter, flags, type, source (3), destination (3), group, payload. BidCoS: length, counter, flags, type, source (3), destination (3), payload, scrambled: d1 = ¬e1 ⊕ 0x89, di = (e(i−1) + 0xDC) ⊕ ei, last = e(last) ⊕ d2.
- KNX RF 1.1: the wM-Bus S1 radio and format A blocks; first block C 0x44, Esc 0xFF (the `wmbus` channel skips these frames). Group values read by size: 6-bit value, 1 byte (percent), 2 bytes (KNX float).
- ELV PCA 301: 2-FSK 6.631 kbit/s, ±45 kHz on 868.95 MHz; sync 2DD4; 10 bytes and CRC-16 0x8005 from 0, MSB first.
- Addresses become "device #N"; KNX group addresses are shown. Homematic IP is not recognised.

### IEEE 802.15.4 2.4 GHz / Zigbee
- 250 kbit/s, 4 bits per symbol (low nibble of each byte first), 32 chips per symbol, 2 Mchip/s O-QPSK: even chips on I, odd chips on Q delayed by one chip, half-sine pulses sin(πt/2Tc) over 2Tc. Channel k (11–26) at 2405 + 5(k − 11) MHz.
- Symbol 0 chips c0…c31 = 11011001110000110101001000101110; symbols 1–7 rotate it right by 4k chips; 8–15 are 0–7 with odd-indexed chips inverted.
- Equivalent to MSK: each chip interval turns the phase ±90°, its sign set by two neighbouring chips. The receiver demodulates frequency, matches 31 of 32 interval signs per symbol (the first depends on the previous symbol), and finds the SFD as the 64 intervals of symbols 7, A after the zero preamble (≤ 8 mismatches).
- PPDU: preamble 4 zero bytes, SFD 0xA7, PHR (bits 6–0 frame length), PSDU. FCS: CRC-16 x^16+x^12+x^5+1, initial 0, bits LSB first (CRC-16/KERMIT), low byte first.
- MAC frame control: bits 2–0 type (beacon, data, ack, command), bit 3 security, bit 6 PAN ID compression, bits 11–10 destination address mode, bits 15–14 source mode (2 short, 3 extended). Sequence number, destination PAN + address, source PAN (absent when compressed) + address.
- Zigbee NWK frame control: bits 1–0 type (data, command), bits 5–2 protocol version (2), bit 8 multicast, bit 9 security, bit 10 source route, bit 11 destination IEEE address present, bit 12 source IEEE present; then destination, source (2 each), radius, sequence number, optional IEEE addresses, multicast control, source route (count, index, relays). Secured NWK frames are shown as encrypted.
- APS data frame (unsecured only): control (bits 1–0 type, 3–2 delivery mode, bit 5 security), destination endpoint (or group address when delivery = 3), cluster, profile, source endpoint, counter.
- Extended addresses become "device #N" like Bluetooth addresses; short addresses are shown.

### IEEE 802.15.4 868/915 MHz BPSK (`zigbee_subghz.rs`)
- IEEE 802.15.4-2006 § 6.6 (-2015 § 11): channel 0 at 868.3 MHz, 300 kchip/s, 20 kbit/s; channels 1–10 at 906 + 2(k − 1) MHz, 600 kchip/s, 40 kbit/s. One bit per symbol, 15 chips per bit.
- Differential encoding E_n = R_n ⊕ E_(n−1), E_(−1) = 0 at the start of the PPDU; E_n = 0 › chips 111101011001000 (c0 first), 1 › the inverse. BPSK with raised-cosine pulses, roll-off 1.
- PPDU as on 2.4 GHz: preamble 32 zero bits, SFD 0xA7, PHR (bits 6–0 frame length, bit 7 reserved), PSDU and FCS; LSB first.
- Receiver: both PHYs at once, each the shared BPSK demodulator (RRC matched filter, roll-off 1; Gardner timing; Costas loop) at the chip rate. Every chip closes a 15-chip correlation with E = 0's chips for one of 15 chip phases; the bit is the sign of its product with that phase's previous correlation (no carrier ambiguity). A phase whose last 24 bits are 16 zeros and the SFD starts a frame; of the phases matching within 15 chips, the one with the largest |correlation| is taken (the phases one chip early or late see the same bits a symbol off, at about 1/15 of the level). A later sync at least half as loud takes over a frame. PHRs over 127 or under 5 end the hunt. Frames whose FCS fails are not reported (each PHY now and then syncs on the other's frames).

### IEEE 802.15.4g SUN-FSK / Wi-SUN (`wisun.rs`)
- 2-FSK at 50, 100 and 150 kbit/s (modulation index 0.5 or 1), 863–870 MHz. Preamble octets 01010101, SFD 0x904E (phySunFskSfd 0) or 0x7A0E (1), sent MSB first; coded frames (FEC) have SFD 0x6F4E (0) or 0x632D (1).
- PHR, 16 bits in the order sent: mode switch, 2 reserved, FCS type (1: 2-byte CRC-16, 0: 4-byte CRC-32), data whitening, 11-bit frame length (PSDU including the FCS, at most 2047).
- PSDU bytes LSB first; whitening XORs PN9 (x^9 + x^5 + 1 from all ones, the CC1101 sequence) onto the PSDU only. FCS: the 802.15.4 CRC-16 above, or the IEEE 802.3 CRC-32; low byte first.
- The MPDU goes to the 802.15.4 MAC decoder. Wi-SUN FAN frames carry header IE 0x2A whose sub-ID 1 (UTT-IE) holds the frame type in its low 4 bits: 0 PAN advertisement, 1 PAN advertisement solicit, 2 PAN configuration, 3 PAN configuration solicit, 4 data, 5 acknowledgement, 6 EAPOL. Wi-SUN group keys come from the network's own key exchange; nothing is decrypted.
- FEC (802.15.4-2020 § 19.2): PHR, PSDU, 3 tail bits (back to state 0) and pad bits up to a multiple of 16 bits go through a rate-1/2 K=4 code, two code bits per input bit. NRNSC: b0 = NOT(u ⊕ M1 ⊕ M2), b1 = NOT(u ⊕ M0 ⊕ M1 ⊕ M2), tail 000, then pad 01011…. RSC: w = u ⊕ M0 ⊕ M1 ⊕ M2 enters the register and the pair is (w ⊕ M1 ⊕ M2, u); the tail bits make w = 0. Interleaver (always with NRNSC, optional with RSC): per block of 16 code-bit pairs, pair k moves to 15 − 4·(k mod 4) − ⌊k/4⌋. The PHR's 32 code bits are a block of their own and never whitened; whitening XORs PN9 onto the code bits after them. The scheme is not signalled: the receiver decodes the PHR under NRNSC, RSC interleaved and RSC, keeps those whose re-encoding is closest to the 32 code bits (at most 2 off), and decodes the frame (hard-decision Viterbi ending in state 0 after the tail) under each until the FCS holds; the event names the scheme in `fec`. The encoder is checked bit for bit against the annex examples M.7, M.9 and M.11 of the 802.15.4g draft annex (IEEE 802.15-11-0759); that annex's whitened examples start PN9 nine bits later than the uncoded convention used here, and its FCS bytes are not a valid CRC-32.
- Mode switch PHR (first bit set): Wi-SUN form: 2 bits zero, the 8-bit PhyModeId of the next frame (PHY type in the high nibble: 0 FSK, 1 FSK with FEC, 2–5 OFDM options 1–4; operating mode in the low nibble), BCH(15,11) checksum, parity. 802.15.4 form (the two bits not zero): parameter entry (2 bits), new-mode FEC, page, modulation (FSK, OFDM, O-QPSK, additional), mode (4 bits), checksum, parity. Checksum: the remainder of the first 11 bits × x^4 divided by x^4 + x + 1 (first bit sent = highest power); parity: even over all 16 bits. A failing check drops the PHR like noise. The event (`protocol` 802.15.4g, empty `id`) gives the mode in `new_mode`; the next frame is decoded if it comes at one of the three rates.

## Test vectors
- CRC check values for "123456789": Z-Wave R3 CRC-16 (initial 0x1D0F) 0xE5CC; wM-Bus CRC 0xC2B7; BLE CRC-24 0xC25A56 (reflected form); 802.15.4 FCS 0x2189. All four are asserted in tests: `check_values` in `zwave.rs`, `wmbus.rs`, `ble.rs`, and `chip_table` in `zigbee.rs` (which also checks the three chip rows below); 0x2189 (KERMIT) also by `check_values` in `crates/sdr-dsp/src/crc.rs`. The BLE whitening outputs are asserted in `ble.rs` `check_values`.
- IEEE 802.3 CRC-32 of "123456789": 0xCBF43926 (`check_values` in `wisun.rs`, with the PN9 start FF E1).
- SUN-FSK FEC: the coded examples M.7 (NRNSC), M.9 (RSC) and M.11 (RSC interleaved) of IEEE 802.15-11-0759 (`annex_fec_examples` in `wisun.rs`). Mode switch PHR for Wi-SUN PhyModeId 3: 0x8079 in the order sent (`mode_switch_names_the_new_mode`).
- 802.15.4 chips: symbol 1 = 11101101100111000011010100100010, symbol 8 = 10001100100101100000011101111011, symbol 15 = 11001001011000000111011110111000.
- BLE whitening, channel 37, first 7 outputs worked by hand from the register description: 1 0 1 1 0 0 0.
- Z-Wave R1 frame from the recording: C4 2E E6 CA 01 81 04 0D 18 03 10 22 99 = home C42EE6CA, node 1, routed singlecast to node 24 via repeater 34 (checksum 0x99 verified).

## Open questions
- wM-Bus facts (3-out-of-6 table, sync words, format B block split, Manchester convention of S mode) are from memory of the published documents and have only been checked against our own transmitter, not a real meter.
  Still open: the link-layer facts are still checked only by `round_trip_all_modes`. The layers above them now pass the published OMS Annex N frames (`oms_mode5`, `oms_mode7`, `oms_mode5_partly_encrypted_via_adapter` in `wmbus/app.rs`), but those start after the CRCs, so they do not test the PHY.
- The Z-Wave routing header layout is inferred from one recording; some frames show more repeaters than plausible, so a header extension probably exists.
  Still open: `routed_frames_from_a_recording` (`zwave.rs`) covers the observed layout only; R3 routed frames are not unpacked.
- Z-Wave Long Range is not implemented. The 868/915 MHz BPSK PHY is checked only against our own transmitter. (Frame version 2 addressing and header IEs are now read: `frame_version_2_with_header_ies` in `zigbee.rs`.)
- BLE has not been tested on air (needs a HackRF). The LE Coded output order (G0's bit before G1's) and the CI's bit order (LSB first) are from memory of the Core Specification and checked only against our own transmitter.
