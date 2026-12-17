# Spec: DECT / GAP base-station metadata

- **Spec author:** a spec author, from the public ETSI standards only (no DECT implementation was read: not gr-dect2, re-DECT, dect-cli or any other). DECT is an open standard, so the same agent implemented it (`plugins/channels/dect`).
- **Sources:** (rows in `KNOWLEDGE.md` § Provenance)
  - ETSI EN 300 175-2 V2.9.1 (2022-03), physical layer: §4.6 S-field, §4.7 D-field, §5.1 carriers, §5.4 GFSK and the "1"/"0" mapping.
  - ETSI EN 300 175-3 V2.9.1 (2022-03), MAC layer: §6.2.1.2 A-field map, §6.2.2.1 T-MUX, §6.2.5.2 R-CRC, §7.1 header (TA, BA), §7.2.2 NT, §7.2.3 QT (static system information, fixed part capabilities), §7.2.5.1 MT headers, §7.2.5.7 encryption control.
  - ETSI EN 300 175-5 V2.9.1 (2022-03), network layer: annex F.1 higher-layer capabilities ("GAP basic speech" and the rest).
  - ETSI EN 300 444 (GAP): a GAP fixed part broadcasts the "GAP basic speech" higher-layer capability.
  - ETSI EN 300 175-6 (identities): RFPI = E bit, PARI (access rights class first), RPN.
  All free from etsi.org.

## Implementation status
- **Implemented in:** `plugins/channels/dect/src/lib.rs` (receiver, bearers, slots, events) and `plugins/channels/dect/src/mac.rs` (S-field sync words, R-CRC, A-field header, NT/QT/MT tails, capabilities). The 2-FSK demodulator is the shared one from `sdr-ch-packets` (`phy::Fsk`).
- **Done:** every part of "Behaviour": physical layer, A-field and R-CRC, NT, QT (static system information and fixed part capabilities), MT encryption control, bearers, slots, handset count, encryption state, plugin settings and both events.
- **Not implemented (on purpose, see Scope):** B-field, CT, PT, handset identities, any decryption.
- **Tests:** `mac.rs`: `crc_round_trip_and_single_errors`, `header_and_identity`, `system_information`, `capabilities_and_gap`, `encryption_control`; `lib.rs`: `hunt_tells_base_from_handset`, `base_in_a_call_on_one_carrier`, `band_preset_finds_the_carrier`, `whole_band_at_20_msps`, `conformance`. All on synthetic GFSK bursts.
- **Deviations from this spec:** the plugin accepts input from 2.4 MS/s, not 4 MS/s (see "Plugin `dect`"). A base is dropped 60 s after it was last heard.
- **`shortcut:` limits in the code:**
  - `lib.rs`: bases not synchronised to the one used get approximate slot numbers; fine for one base per home.

## Scope
Receive-only metadata of the public broadcast part of the A-field: base stations, GAP and advertised capabilities, carriers and slots in use, number of active bearers, signal level and whether a bearer was seen switching encryption on.

Not decoded, on purpose: the B-field (voice and data), C-channel tails (CT: these carry the network-layer signalling, e.g. dialled numbers), paging contents, handset identities (PMID/IPUI; only counted), G.726 voice, and any decryption. Unencrypted calls are private phone conversations: the project's mobile-network rule applies (broadcast/system information only). Base identities (RFPI) are never shown: they become a keyed hash whose key is new for every receiver.

## Behaviour

### Physical layer (EN 300 175-2)
| Item | Value |
|---|---|
| Carriers (Europe) | Fc = 1897.344 MHz − c × 1.728 MHz, c = 0…9 (c = 9: 1881.792 MHz) |
| Modulation | GFSK, BT 0.5, nominal peak deviation 288 kHz; binary 1 = Fc + deviation (higher frequency) |
| Bit rate | 1.152 Mbit/s |
| Frame | 10 ms = 24 full slots of 480 bit periods (416.7 µs); slots 0–11 normally RFP → PP, 12–23 PP → RFP; a duplex bearer uses slot k and k + 12 on the same carrier |
| Multiframe | 16 frames (160 ms) |
| Full-slot packet P32 | S-field 32 bits, D-field 388 bits (A-field 64 + B-field 320 + X-field 4), optional Z 4 bits |
| S-field, RFP | 1010 1010 1010 1010 1110 1001 1000 1010 (0xAAAA E98A), sent first bit first |
| S-field, PP | 0101 0101 0101 0101 0001 0110 0111 0101 (0x5555 1675), the inverse |

So the sync polarity tells a base (RFP) transmission from a handset (PP) one. The receiver matches the last 24 bits (0xAAE98A / 0x551675) exactly, then takes the 64 A-field bits a0…a63.

### A-field (EN 300 175-3 §6.2.1.2, §7.1)
| Bits | Field |
|---|---|
| a0–a2 | TA, tail identification |
| a3 | Q1/BCK |
| a4–a6 | BA, B-field identification |
| a7 | Q2 |
| a8–a47 | tail (40 bits) |
| a48–a63 | R-CRC |

TA: 000/001 CT (C-channel data; **ignored**), 010 NT on a connectionless or dummy-pointer bearer, 011 NT, 100 QT, 101 escape/combined, 110 MT, 111 PT (RFP) or MT "first PP transmission" (PP).

BA = 111 means "no B-field" for the normal (IN) voice service: a dummy bearer (the base's beacon) or a bearer without traffic. Any other BA value means the bearer carries a B-field: a traffic bearer (a call in progress).

**R-CRC** (§6.2.5.2): the 48 data bits a0…a47 as polynomial coefficients from x^63 down to x^16, divided by g(x) = x^16 + x^10 + x^8 + x^7 + x^3 + 1 (0x0589, register preset 0); the remainder x^15…x^0 is a48…a63, and a63 (the x^0 term) is then inverted. A received A-field is valid when, after inverting a63, the whole 64-bit word is divisible by g(x).

### Tails
- **NT** (§7.2.2): the 40-bit RFPI, a8 first, least significant bit in a47: E bit (a8), PARI (starting with the 3-bit access rights class, a9–a11: 000 A residential, 001 B private multi-cell, 010 C public, 011 D public GSM/UMTS, 100 E PP-to-PP), RPN in the last bits. A handset's NT tails carry the RFPI of the base it is talking to. Only the class and a keyed hash of all 40 bits are used.
- **QT** (§7.2.3): a8–a11 QH, a12–a47 information. QT is sent once per multiframe, in frame 8.
  - QH = 000X, static system information: a11 NR (0 = normal RFP transmit half), a12–a15 SN (slot pair {SN, SN+12} of this transmission), a16–a17 SP, a18 ESC, a19–a20 transceivers (1, 2, 3, 4+), a21 Mc, a22–a31 RF carriers available (a(22+c) = carrier c), a34–a39 CN (carrier number of this transmission), a40 extended system info, a42–a47 PSCN. SN fixes the base's slot numbering: slot 0 starts SN × 416.7 µs before this burst.
  - QH = 0011, fixed part capabilities: a12–a31 physical and MAC layer capabilities (a12 extended FP info, a13 double duplex bearers, a15 double slot, a16 half slot, a17 full slot, a18 frequency control, a19 page repetition, a20 C/O set-up on dummy, a21 C/L uplink, a22 C/L downlink, a23 basic A-field set-up, a24 advanced A-field set-up, a25 B-field set-up, a26 CF messages, a27 IN minimum delay, a28 IN normal delay, a29 IP error detection, a30 IP error correction, a31 multibearer); a32–a47 higher-layer capabilities (EN 300 175-5 table F.1): a32 ADPCM/G.726 voice, **a33 GAP basic speech**, a34 non-voice circuit switched, a35 non-voice packet switched, a36 DSAA authentication required, a37 DSC cipher supported, a38 location registration, a39 SIM services, a40 non-static FP, a41 CISS, a42 CLMS, a43 COMS, a44 access rights requests, a45 external handover, a46 connection handover, a47 reserved.
  - Other QH values (extended capabilities, SARI, multiframe number, …) are not used.
- **MT** (§7.2.5): a8–a11 MT header; 0101 = encryption control. Its command a12–a15: 00xx start encryption, 01xx stop encryption, 10xx start encryption with cipher key index; xx = 00 request, 01 confirm, 10 grant. The rest of the message (FMID/PMID: identities) is not read.
- **PT** (paging) and **CT**: not read.

### Bearers, slots and encryption
- A bearer is a burst that comes back every 10 ms on the same carrier at the same time in the frame (within ±100 µs) with the same direction (RFP or PP).
- A bearer belongs to the base whose RFPI its NT tails carry; a PP bearer without its own NT takes the base of the RFP bearer 5 ms before it on the same carrier (its duplex partner).
- Slot of a bearer = its time in the frame minus the base's slot-0 time (from SN), in 416.7 µs steps, modulo 24. Without SN from that base, the reference of any base heard is used (they are usually not synchronised; the slot number is then only approximate).
- Active handsets = traffic bearer pairs (BA ≠ 111) of a base, counting an RFP traffic bearer and the PP bearer 5 ms after it once. In GAP, each handset in a call uses one duplex bearer; idle handsets do not transmit.
- Encryption is only visible as the MT encryption-control messages at the start of a call: a bearer is "encrypted" after a start (request/confirm/grant) and until a stop, on both halves of the duplex pair. A call already running when listening began shows as unknown. The "DSC cipher supported" capability tells whether the base can encrypt at all.

### Plugin `dect`
- Input ≥ 2.4 MS/s per carrier, up to 20 MS/s (the implementation sets `MIN_RATE` to 2.4 MS/s, about 2.1 samples per bit, where the neighbouring carriers alias in; was: "Input ≥ 4 MS/s per carrier"). Input above 4 MS/s is decimated by the integer factor floor(rate / 4 MS/s); the receiver works at the input rate divided by that factor.
- Settings `{preset}`: `"0"`…`"9"` one carrier at the channel centre (with its number), `""` one carrier of unknown number, `"band"` the channel is centred on 1889.568 MHz (between carriers 4 and 5) and every carrier whose ±0.7 MHz fits in the sampled span is watched in turn, 1 s each (all 10 at 17.3 MS/s and up; carriers 4 and 5 at 4 MS/s). The `"band"` preset is refused below 3.2 MS/s, where no carrier fits (`set_settings` in `lib.rs`).
- Events, at the end of each 1 s dwell:
  - `dect_occupancy` `{carrier, freq_hz, busy: [24 × bool], rssi_db}`: slots with a valid A-field in the last dwells on this carrier.
  - `dect_base` `{id_hash, class, carrier, slots: [{carrier, slot, pp, traffic, encrypted}], gap, capabilities, cipher, encrypted, rssi_db, handsets}` for every base heard recently. `gap`/`capabilities` are `null` until a QH = 3 message arrives; `encrypted` is `true` when a traffic bearer was seen starting encryption, `null` otherwise. `rssi_db` is the burst power in dB relative to full scale (not calibrated to dBm).

## Test vectors
Hand-built bursts in the unit tests (`plugins/channels/dect/src/mac.rs`, `lib.rs`): an A-field built from the CRC rule above round-trips, a one-bit error fails it; QT static system information and fixed-part capabilities, NT and MT encryption messages parse to the fields above; full GFSK bursts through the receiver at 4 MS/s.

## Open questions
- Not yet checked against a real base station (no recording). Polarity: a receiver whose IQ is spectrally inverted would swap RFP and PP; no hardware this project supports does that. Still open: all tests use synthetic bursts.
- Bases on different carriers whose bursts overlap in time are only separated by the receiver's low-pass; in band mode at 4 MS/s the neighbour carrier is close to the band edge. Still open; at the 2.4 MS/s minimum the neighbours alias in.
