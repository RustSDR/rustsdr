# Spec: Z-Wave application layer (command classes, encapsulations, optional decryption with the user's own keys)

- **Spec author:** a spec author (clean room). **Must not implement this spec.** No implementation of any Z-Wave stack (GPL, LGPL or otherwise) was read; nothing here paraphrases code.
- **Scope:** everything after the MPDU header that `plugins/channels/packets/src/zwave.rs` already parses (HomeID, source, frame control, length, destination, multicast mask, routing header, checksum/CRC; see `docs/specs/packets.md`). This spec starts at the first payload byte (the command class byte) of a frame whose checksum is good.
- **Sources:** see the "Sources" section at the end. Rows still need to be added to `KNOWLEDGE.md` § Provenance (this spec's author was told to write only this file). Done: `KNOWLEDGE.md` § Provenance has rows for this spec and for its implementation.
- **Ground rules for this feature:** receive-only (nothing in this feature transmits; see `PURPOSE.md`), never answer a Nonce Get, never join a network. Decryption is only with network keys the user typed in for their own network (section 9). Without keys, S0/S2 payloads are shown as "encrypted" and only their plaintext fields are decoded.

Conventions in this document:
- Byte offsets count from the command class byte (offset 0 = CC, offset 1 = command, offset 2 = first parameter).
- Multi-byte integers are big-endian (MSB first) unless stated.
- "bits 7–5" means the three most significant bits of the byte.
- "→ show" lists the fields to put in the event payload; "summary" is the suggested short human text that follows `· ` after the existing frame summary (`singlecast › node 1 · …`).
- Every decoder must accept short or long frames without panicking: missing optional (higher-version) fields are simply not shown; extra trailing bytes are shown as `extra: <hex>`. Unknown CC → `class 0xNN` + hex (current behaviour). Unknown command → `0xNN` + hex.

## Implementation status
- **Implemented in:** `plugins/channels/packets/src/zwave_cc.rs` (§1–§8: decoding model, encapsulations, protocol class and NIF, every application class, names, summaries, privacy), `plugins/channels/packets/src/zwave_sec.rs` (§9: key settings, S0, S2 SPAN, AES primitives), called from `zwave.rs`. The §2.1 CRC-16 (0x1021, init 0x1D0F) is `zwave::crc16`, which calls the shared `crates/sdr-dsp/src/crc.rs` `crc16`.
- **Done:** §1, §2.1–§2.7, §3.1–§3.2, §4.1–§4.30, §5, §6, §8; §9 for S0 (OFB, CBC-MAC, nonce from the heard Nonce Report, sequenced payloads joined) and S2 singlecast (CKDF, SPAN from REI + SEI, CTR_DRBG nonces in both directions, class found by trial, retries not consuming a nonce, up to 5 missed frames). Keys are per HomeID: `{"keys": {"<HomeID hex>": {"s0", "s2_unauth", "s2_auth", "s2_access"}}}`; read-back settings show only which keys are set.
- **Partial:** Transport Service (§2.4) segments are identified and their CRC checked, not reassembled (as specified). S2 multicast (MPAN) frames are shown `S2 multicast · group N · encrypted`; an MPAN extension found in a decrypted singlecast frame is noted by group only, its state is never shown.
- **Not implemented:** MPAN decryption (optional), wake-up beam detection (§3.3, optional), Z-Wave Long Range. Explorer and R3 routed frames are shown raw (§3.3).
- **Tests:** `spec_vectors` (all of §7), `fields`, `user_code_hidden`, `encrypted_without_key`, `s0_decrypts_with_the_users_key`, `s2_follows_a_span`, `sensor_table_is_complete` in `zwave_cc.rs`; `cmac_rfc4493`, `s0_vectors`, `s2_vectors` (§9.3), `s2_span_followed_both_ways`, `s2_missed_frame_and_other_class`, `s0_needs_the_heard_nonce`, `settings_are_strict_and_masked` in `zwave_sec.rs`; `check_values` (0xE5CC) in `zwave.rs`.
- **Deviations from this spec:** summary text only. Arrows in summaries are `›`, not `→` (`ep 2›1`, `50 % › 99 % in 5 s`, `every 1 h 0 min › node 1`); a failed CRC-16 Encapsulation is marked with U+2716 instead of §7's `✗`; class 0x59 is named "Association Group Info" (the §5 table says "Information"). A listener choice not stated here: a heard S2 REI stays usable for 60 s (S0 nonces for 20 s, as §9.1 says).
- **`shortcut:` limits in the code:** none in `zwave_cc.rs` or `zwave_sec.rs`. `zwave.rs` has one (routing header layout from recordings; R3 routed frames not unpacked), listed in `packets.md`.

---

## 1. Decoding model

1. Take the payload after the MPDU header (and after the routing header for routed frames).
2. Payload exactly `00` (one byte) → **NOP** (ping). Summary `NOP`.
3. Otherwise read the command class. A first byte 0xF1–0xFF is an *extended* command class: the id is two bytes (e.g. `F1 00`), and the command byte follows those two.
4. If the class is an encapsulation (table below), record it in an `encap` list, take its inner command and loop (maximum depth 8; deeper → stop and show hex). Multi Command (0x8F) yields several inner commands; decode each one and join their summaries with ` + `.
5. Decode the innermost command with its CC-specific decoder.

| Order seen on air (outer → inner, typical) | |
|---|---|
| Security S0/S2 → Multi Channel → Supervision → Multi Command → command | Transport Service wraps the whole thing when it is too long for one frame |
| CRC-16 → Multi Channel → command | CRC-16 is never combined with S0/S2 |

Suggested event fields (add to the existing JSON; keep the existing ones):

| Field | Meaning |
|---|---|
| `encap` | array of strings, outer first, e.g. `["S2 #42 Authenticated", "Multi Channel 2→1", "Supervision #5"]` |
| `command_class` | name (existing) of the innermost class |
| `command` | existing numeric command byte of the innermost command (keep), plus `command_name` (string) |
| `fields` | object with the decoded fields of the innermost command (names in snake_case, values as numbers/strings/arrays) |
| `value` | the existing short value text (e.g. `21.5 °C`) |
| `endpoint` | `{ "src": n, "dst": n }` when Multi Channel encapsulated |
| `encrypted` | true if an S0/S2 payload stayed encrypted (no key, or decryption failed) |

Summary: `<encap tags joined by " · "> · <CC name> <command name> · <value>`. Examples are given per class.

### 1.1 Shared encodings

**Level byte** (Basic, Switch Binary/Multilevel, Indicator v1, Switch Color values are 0–255 raw):

| Value | Meaning in Set | Meaning in Report |
|---|---|---|
| 0x00 | off | off |
| 0x01–0x63 | level 1–99 % (0x63 = 99 % = fully on) | level 1–99 % |
| 0x64–0xFD | reserved (show hex) | reserved |
| 0xFE | reserved | unknown state |
| 0xFF | on (restore last level) | on (100 %, v1 devices) |

**Duration byte** (Switch Multilevel v2+, Switch Binary v2, Switch Color v2+, Basic v2, Scene Activation, Door Lock v3+, Window Covering, Supervision Report):

| Value | In a Set | In a Report |
|---|---|---|
| 0x00 | instantly | already at target / done |
| 0x01–0x7F | 1–127 seconds | 1–127 seconds remaining |
| 0x80–0xFD | (value − 0x7F) minutes, 1–126 min | same |
| 0xFE | (value − 0x7F) = 127 min | unknown duration |
| 0xFF | factory default duration | reserved (show `0xFF`) |

Display: `5 s`, `3 min`, `instant`, `default`, `unknown`.

**Precision/Scale/Size byte** ("PSS"; Sensor Multilevel, Meter, Thermostat Setpoint, Battery Health):

| Bits | Field |
|---|---|
| 7–5 | Precision: number of decimal places (0–7) |
| 4–3 | Scale (0–3; Meter adds a third bit elsewhere) |
| 2–0 | Size: number of value bytes that follow: 1, 2 or 4 (others invalid → show hex) |

Value = signed two's-complement integer of `Size` bytes, MSB first, divided by 10^Precision. Print with exactly `Precision` decimals (`0x00D7`, precision 1 → `21.5`). Precision 0 → integer.

**Bitmask lists** (supported types, supported modes, supported scenes): byte *i*, bit *k* (bit 0 = LSB) represents value `8·i + k` unless stated "bit 0 = value 1". Display as a list of names.

---

## 2. Encapsulations

### 2.1 CRC-16 Encapsulation (0x56)

| Cmd | Name | Layout after the command byte |
|---|---|---|
| 0x01 | CRC-16 Encap | inner CC, inner command, inner parameters…, CRC-16 (2 bytes, MSB first) |

- CRC: polynomial x^16 + x^12 + x^5 + 1 (0x1021), initial value 0x1D0F, not reflected, no final XOR (CRC-16/AUG-CCITT, check value for ASCII "123456789" = **0xE5CC**). This is exactly the `crc16()` the R3 PHY already uses.
- Computed over every byte from the 0x56 byte up to and including the last inner parameter byte (i.e. the whole command minus the two CRC bytes).
- → show `crc16_ok`. If the CRC fails, still decode the inner command but tag `CRC-16 ✗` and set `crc16_ok: false`.
- Encap tag: `CRC-16` (or `CRC-16 ✗`).

### 2.2 Multi Channel (0x60) — endpoints

| Cmd | Name | Layout after the command byte |
|---|---|---|
| 0x04 | Multi Instance Get (v1) | CC |
| 0x05 | Multi Instance Report (v1) | CC, instances (bits 6–0) |
| 0x06 | Multi Instance Cmd Encap (v1) | instance (bits 6–0), inner command… |
| 0x07 | End Point Get | — |
| 0x08 | End Point Report | [dynamic bit7, identical bit6], [reserved bit7, individual end points bits 6–0], v4: [reserved bit7, aggregated end points bits 6–0] |
| 0x09 | Capability Get | [reserved bit7, end point bits 6–0] |
| 0x0A | Capability Report | [dynamic bit7, end point 6–0], generic device class, specific device class, supported CC list (same rules as a NIF list, §3.2) |
| 0x0B | End Point Find | generic device class (0xFF = any), specific device class (0xFF = any) |
| 0x0C | End Point Find Report | reports to follow, generic, specific, end points (1 byte each, bits 6–0) |
| 0x0D | Multi Channel Cmd Encap | [reserved bit7, **source end point** 6–0], [**bit address** bit7, **destination end point** 6–0], inner command… |
| 0x0E | Aggregated Members Get | aggregated end point |
| 0x0F | Aggregated Members Report | aggregated end point, number of bitmask bytes, bitmask (bit 0 of byte 0 = end point 1) |

- Encap (0x0D): if bit address = 0, destination is one end point (0 = the root device). If 1, bits 6–0 are a mask: bit 0 = end point 1 … bit 6 = end point 7.
- Encap tag: `ep 2→1` (source → destination; mask form: `ep 2→{1,3}`). v1 (0x06): `instance 2`.
- End Point Report summary: `Multi Channel End Point Report · 3 end points (dynamic, identical)`.

### 2.3 Supervision (0x6C)

| Cmd | Name | Layout after the command byte |
|---|---|---|
| 0x01 | Supervision Get | [status updates bit7, reserved bit6, **session id** bits 5–0], encapsulated command length (1), encapsulated command (length bytes) |
| 0x02 | Supervision Report | [more status updates bit7, v2: wake up request bit6, session id bits 5–0], status (1), duration (1, §1.1) |

Status: 0x00 no support, 0x01 working, 0x02 fail, 0xFF success; others hex.
- Get: encap tag `supervised #5` (add `+updates` if bit 7). If the length byte disagrees with the bytes present, decode what is there and flag `length_mismatch`.
- Report summary: `Supervision Report #5 · success` (append `· 3 s left` when status is working and duration ≠ 0; `· more to come` for bit 7).

### 2.4 Transport Service (0x55) — segmentation (identify only)

The command is in the **upper 5 bits** of the command byte; for first/subsequent segments the low 3 bits are bits 10–8 of the datagram size.

| Command byte & 0xF8 | Name | Layout after the command byte |
|---|---|---|
| 0xC0 | First Segment | datagram size bits 7–0, [session id bits 7–4, header extension bit 3, reserved 2–0], [if ext: ext length + ext bytes], payload…, CRC-16 (2) |
| 0xE0 | Subsequent Segment | datagram size bits 7–0, [session id 7–4, ext bit 3, datagram offset bits 10–8 in bits 2–0], datagram offset bits 7–0, [ext], payload…, CRC-16 (2) |
| 0xC8 | Segment Request | [session id 7–4, reserved bit 3, offset bits 10–8 in 2–0], offset bits 7–0 |
| 0xE8 | Segment Complete | [session id 7–4, reserved 3–0] |
| 0xF0 | Segment Wait | pending segments (1) |

- datagram size = ((cmd & 0x07) << 8) | next byte. Same for offset.
- The trailing CRC-16 is the 0x1D0F CRC of §2.1, over the whole command from the 0x55 byte to the last payload byte.
- → show session, size, offset, payload length, crc16_ok. Summary: `Transport Service first segment · session 3 · 0/120 bytes` / `subsequent segment · session 3 · offset 39`.
- Reassembly (optional): concatenate payloads by offset per (HomeID, source, session); when size bytes are filled, decode the datagram as a command (it starts with a CC byte). Drop incomplete sessions after 60 s. If not implemented, the segments are just identified.

### 2.5 Multi Command (0x8F)

| Cmd | Name | Layout after the command byte |
|---|---|---|
| 0x01 | Multi Command Encapsulated | number of commands (1), then per command: length (1), command bytes (length; starts with its CC) |

Decode each inner command. Summary: inner summaries joined with ` + `. Tag `multi`.

### 2.6 Security S0 (0x98) — plaintext parts

| Cmd | Name | Plaintext layout after the command byte | Show without a key |
|---|---|---|---|
| 0x02 | Commands Supported Get | — (only ever sent encrypted) | name |
| 0x03 | Commands Supported Report | (only inside encryption) reports to follow, CC list, 0xEF mark, controlled CCs | name |
| 0x04 | Security Scheme Get | supported schemes (1; 0x00 = scheme 0) | schemes |
| 0x05 | Security Scheme Report | supported schemes | schemes |
| 0x06 | Network Key Set | (only inside encryption) network key | never decoded, see §9.1 |
| 0x07 | Network Key Verify | (only inside encryption) | name |
| 0x08 | Security Scheme Inherit | supported schemes | schemes |
| 0x40 | Nonce Get | — | name |
| 0x80 | Nonce Report | nonce (8 bytes); byte 0 of the nonce is the **nonce id** | nonce id, nonce hex |
| 0x81 | Message Encapsulation | IV/sender nonce (8), encrypted payload (n ≥ 1), receiver nonce id (1), MAC (8) | sender nonce, receiver nonce id, ciphertext length, MAC |
| 0xC1 | Message Encapsulation Nonce Get | same as 0x81; additionally asks the receiver for a new nonce | same |

Without a key: summary `Security S0 Message Encap · encrypted (4 bytes) · nonce id 0xA1`, `encrypted: true`. Ciphertext length = frame length − 2 − 8 − 1 − 8.

### 2.7 Security 2 (0x9F) — plaintext parts

| Cmd | Name | Layout after the command byte (all plaintext unless stated) |
|---|---|---|
| 0x01 | Nonce Get | sequence number (1) |
| 0x02 | Nonce Report | sequence number (1), [reserved 7–2, **MOS** bit 1, **SOS** bit 0], receiver entropy input REI (16, present only when SOS = 1) |
| 0x03 | Message Encapsulation | sequence number (1), [reserved 7–2, **encrypted extension** bit 1, **extension** bit 0], unencrypted extensions (if bit 0), ciphertext (encrypted extensions if bit 1, then the inner command), auth tag (8) |
| 0x04 | KEX Get | — |
| 0x05 | KEX Report | [reserved 7–2, request CSA bit 1, echo bit 0], supported KEX schemes (bitmask; bit 1 = scheme 1), supported ECDH profiles (bitmask; bit 0 = Curve25519), requested keys (key bitmask below) |
| 0x06 | KEX Set | [reserved, permit CSA bit 1, echo bit 0], selected KEX scheme, selected ECDH profile, granted keys (key bitmask) |
| 0x07 | KEX Fail | fail type (1) |
| 0x08 | Public Key Report | [reserved 7–1, including node bit 0], ECDH public key (32; first 2 bytes zeroed for authenticated inclusion) |
| 0x09 | Network Key Get | requested key (1 bit set) — sent encrypted with the temporary key |
| 0x0A | Network Key Report | granted key (1), network key (16) — sent encrypted with the temporary key |
| 0x0B | Network Key Verify | — (encrypted with the new key) |
| 0x0C | Transfer End | [reserved 7–2, key verified bit 1, key request complete bit 0] |
| 0x0D | Commands Supported Get | — (encrypted) |
| 0x0E | Commands Supported Report | CC list (encrypted) |

Key bitmask: bit 0 (0x01) S2 Unauthenticated, bit 1 (0x02) S2 Authenticated, bit 2 (0x04) S2 Access Control, bit 7 (0x80) S0. (Long Range adds no new bit here.)

KEX Fail types: 0x01 KEX_KEY, 0x02 KEX_SCHEME, 0x03 KEX_CURVES, 0x05 DECRYPT, 0x06 CANCEL, 0x07 AUTH, 0x08 KEY_GET, 0x09 KEY_VERIFY, 0x0A KEY_REPORT.

**S2 extension format** (each extension, unencrypted or encrypted):

| Byte | Field |
|---|---|
| 0 | length (whole extension including this byte) |
| 1 | more to follow (bit 7), critical (bit 6), type (bits 5–0) |
| 2… | data (length − 2 bytes) |

| Type | Name | Where | Length | Data |
|---|---|---|---|---|
| 0x01 | SPAN | unencrypted | 18 | sender entropy input SEI (16) |
| 0x02 | MPAN | encrypted | 19 | group id (1), MPAN state (16) |
| 0x03 | MGRP | unencrypted | 3 | group id (1) |
| 0x04 | MOS | unencrypted | 2 | — (multicast out of sync) |

Parse unencrypted extensions while "more to follow" is set (cap at 8; a length < 2 or overrunning the frame → stop and show hex). Without a key show: `seq`, extensions by name (`SPAN`, `MGRP group 3`, `MOS`), ciphertext length (= remaining − 8), `encrypted: true`. Summary: `Security 2 Message Encap #42 · SPAN · encrypted (3 bytes)`. Nonce Report summary: `Security 2 Nonce Report #17 · SOS (new SPAN)`; KEX Report: `Security 2 KEX Report · requests S2 Access Control, S2 Authenticated, S2 Unauthenticated, S0`.

Public Key Report: show only "public key, 32 bytes" (the key is public, but it is noise to a user).

---

## 3. Z-Wave protocol command class (0x01)

### 3.1 Command names

| Cmd | Name | Parameters worth showing |
|---|---|---|
| 0x01 | Node Information Frame (NIF) | §3.2 |
| 0x02 | Request Node Info | — |
| 0x03 | Assign IDs | new node id (1), HomeID (4) → `assign node 5 home C0FFEE01` |
| 0x04 | Find Nodes In Range | [bits 4–0 = mask length], node mask (bit 0 of byte 0 = node 1); trailing bytes hex |
| 0x05 | Get Nodes In Range | — |
| 0x06 | Range Info | [bits 4–0 = mask length], node mask; trailing bytes hex → `nodes in range: 1, 3, 7` |
| 0x07 | Command Complete | sequence number (1) |
| 0x08 | Transfer Presentation | option bits (hex) |
| 0x09 | Transfer Node Info | hex |
| 0x0A | Transfer Range Info | hex |
| 0x0B | Transfer End | status (hex) |
| 0x0C | Assign Return Route | hex (destination node is the first byte) |
| 0x0D | New Node Registered | node id (1), then NIF-like bytes (hex) |
| 0x0E | New Range Registered | node id, mask length, mask |
| 0x0F | Transfer New Primary Complete | hex |
| 0x10 | Automatic Controller Update Start | — |
| 0x11 | SUC Node ID | SUC node id (1), hex rest |
| 0x12 | Set SUC | hex |
| 0x13 | Set SUC Ack | hex |
| 0x14 | Assign SUC Return Route | hex |
| 0x15 | Static Route Request | hex |
| 0x16 | Lost | node id |
| 0x17 | Accept Lost | hex |
| 0x18 | NOP Power | hex |

Provisional names (lower confidence, see open questions): 0x19 Reserve Node IDs, 0x1A Reserved IDs, 0x20 Nodes Exist, 0x21 Nodes Exist Reply, 0x23 Set NWI Mode, 0x24 Exclude Request, 0x25 Assign Return Route Priority, 0x26 Assign SUC Return Route Priority, 0x27 Included Node Info, 0x28 Smart Start Prime, 0x29 Smart Start Include. Anything else: `0xNN` + hex.

Summary form: `Z-Wave protocol Find Nodes In Range · nodes 1, 3, 7`.

### 3.2 Node Information Frame (01 01)

| Offset | Field |
|---|---|
| 2 | capability: listening (bit 7), routing (bit 6), speed (bits 5–3: bit 3 = 9.6 kbit/s, bit 4 = 40 kbit/s; i.e. value 2 = 40 k-capable), protocol version (bits 2–0) |
| 3 | security / properties: optional functionality (bit 7), FLiRS 1000 ms (bit 6), FLiRS 250 ms (bit 5), beam capability (bit 4), routing end node (bit 3), specific device class present (bit 2), controller (bit 1), security (bit 0) |
| 4 | speed extension: bit 0 = 100 kbit/s (R3) supported; other bits reserved |
| 5 | basic device class |
| 6 | generic device class |
| 7 | specific device class |
| 8… | supported command classes, one byte each (two for 0xF1–0xFF); the mark 0xEF separates *supported* (before) from *controlled* (after) |

Basic device class: 0x01 controller, 0x02 static controller, 0x03 end node, 0x04 routing end node.

Generic device class (show name; else hex):

| Id | Name | Id | Name |
|---|---|---|---|
| 0x01 | Remote controller | 0x12 | Switch remote |
| 0x02 | Static controller | 0x13 | Switch toggle |
| 0x03 | AV control point | 0x15 | Z/IP node |
| 0x04 | Display | 0x16 | Ventilation |
| 0x05 | Network extender | 0x17 | Security panel |
| 0x06 | Appliance | 0x18 | Wall controller |
| 0x07 | Sensor notification | 0x20 | Sensor binary |
| 0x08 | Thermostat | 0x21 | Sensor multilevel |
| 0x09 | Window covering | 0x30 | Meter pulse |
| 0x0F | Repeater end node | 0x31 | Meter |
| 0x10 | Switch binary | 0x40 | Entry control |
| 0x11 | Switch multilevel | 0x50 | Semi-interoperable |
| 0xA1 | Sensor alarm | 0xFF | Non-interoperable |

Specific device class: show as hex together with the generic (`0x10/0x01`). A short name table for common pairs (generic/specific): 0x10/0x01 power switch binary, 0x11/0x01 power switch multilevel, 0x11/0x06–0x08 motor control class A/B/C, 0x07/0x01 notification sensor, 0x20/0x01 routing sensor binary, 0x21/0x01 routing sensor multilevel, 0x31/0x01 simple meter, 0x08/0x06 thermostat general v2, 0x40/0x03 secure keypad door lock, 0x02/0x07 gateway, 0x18/0x01 basic wall controller, 0x0F/0x01 repeater. Value 0x00 = "not used".

→ show: `listening`, `routing`, `flirs` (`250 ms`/`1000 ms`/none), `beam`, `controller`, `security`, `speeds` (`9.6k`, `40k`, `100k`), `protocol_version`, the three classes, `supported` (names), `controlled` (names).
Summary: `Node Info · routing end node, switch binary (power switch) · listening · 40k/100k · 8 CCs`. A NIF is how the decoder learns which classes a node supports; optionally cache `(HomeID, node) → NIF` for the UI.

### 3.3 Explorer, R3 routed and beam frames

- **Explorer frames** (frame-control header type 5) and the **R3 routed header** (header type 8) are not described in G.9959 or in the command class specifications this spec used. Show `frame: "explorer"` / `"routed"` with the raw payload hex; do not guess. (Open question.)
- **Wake-up beams** (to FLiRS and sleeping nodes): a train of very short fragments rather than an MPDU. Frame-control byte 2 bits 6–5 of the *following* real frame tell the receiver a beam preceded it (R1/R2): 0 none, 1 short continuous beam (250 ms), 2 long continuous beam (1000 ms), 3 fragmented beam. A fragment is preamble, SOF, beam tag 0x55, destination node id (0xFF = all) and, at 100 kbit/s, a one-byte HomeID hash. These fragments have no length byte or checksum, so the current MPDU receiver ignores them; detecting them is optional (summary `wake-up beam › node 12`, rate-limited to one event per beam). Low confidence, see open questions.

---

## 4. Application command classes

Table columns: command byte, name, layout after the command byte. "→" gives the summary example.

### 4.1 Basic (0x20)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Set | value (level byte) |
| 0x02 | Get | — |
| 0x03 | Report | current value; v2: target value, duration |

→ `Basic Report · 50 % → 99 % in 5 s` (v1: `Basic Report · on`).

### 4.2 Switch Binary (0x25)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Set | value (0x00 off, 0x01–0x63 and 0xFF on); v2: duration |
| 0x02 | Get | — |
| 0x03 | Report | current (0x00 off, 0xFF on, 0xFE unknown); v2: target, duration |

→ `Switch Binary Report · on`.

### 4.3 Switch Multilevel (0x26)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Set | value (level byte); v2: duration |
| 0x02 | Get | — |
| 0x03 | Report | current; v4: target, duration |
| 0x04 | Start Level Change | flags, start level; v2: duration; v3: step size |
| 0x05 | Stop Level Change | — |
| 0x06 | Supported Get | — |
| 0x07 | Supported Report | [reserved 7–5, primary switch type 4–0], [reserved, secondary type 4–0] |

Start Level Change flags: bits 7–6 up/down (0 up, 1 down, 3 none; v1–v2 use only bit 6), bit 5 ignore start level, bits 4–3 increment/decrement (v3; 0 inc, 1 dec, 3 none).
Switch types (shown as the pair for 0 / 99): 0x01 off/on, 0x02 down/up, 0x03 close/open, 0x04 counter-clockwise/clockwise, 0x05 left/right, 0x06 reverse/forward, 0x07 pull/push.
→ `Switch Multilevel Report · 50 % → 99 % in 5 s`; `Switch Multilevel Start Level Change · down`.

### 4.4 Switch Color (0x33)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Supported Get | — |
| 0x02 | Supported Report | component mask (2 bytes; byte 0 bit k = component k, byte 1 bit k = component 8+k) |
| 0x03 | Get | component id |
| 0x04 | Report | component id, value (0–255); v3: target value, duration |
| 0x05 | Set | [reserved 7–5, count 4–0], count × (component id, value); v2: duration |
| 0x06 | Start Level Change | [reserved bit 7, up/down bit 6 (0 up), ignore start bit 5, reserved], component id, start level; v3: duration |
| 0x07 | Stop Level Change | component id |

Components: 0 warm white, 1 cold white, 2 red, 3 green, 4 blue, 5 amber, 6 cyan, 7 purple, 8 indexed colour (obsolete).
→ `Switch Color Set · red 255, green 128, blue 0` (append `· #FF8000` when exactly R, G, B are set).

### 4.5 Sensor Binary (0x30)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Supported Get Sensor | — |
| 0x02 | Get | v2: sensor type |
| 0x03 | Report | value (0x00 idle, 0xFF detected); v2: sensor type |
| 0x04 | Supported Sensor Report | bitmask (byte 0 bit k = type k; bit 0 unused) |

Types: 0x01 general purpose, 0x02 smoke, 0x03 CO, 0x04 CO2, 0x05 heat, 0x06 water, 0x07 freeze, 0x08 tamper, 0x09 aux, 0x0A door/window, 0x0B tilt, 0x0C motion, 0x0D glass break, 0xFF first supported (Get only).
Door/window: show `open` (0xFF) / `closed` (0x00); others `detected` / `idle`.
→ `Sensor Binary Report · motion detected`, `· door/window open`.

### 4.6 Sensor Multilevel (0x31)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Supported Sensor Get | — |
| 0x02 | Supported Sensor Report | bitmask, **byte 0 bit 0 = type 1** |
| 0x03 | Supported Scale Get | sensor type |
| 0x04 | Get | v5: sensor type, [reserved, scale bits 4–3] |
| 0x05 | Report | sensor type, PSS byte (§1.1), value (Size bytes) |
| 0x06 | Supported Scale Report | sensor type, [reserved 7–4, scale bitmask 3–0] |

Sensor types and scales (scale index: unit). Unknown type or scale → `type 0xNN scale s` with the raw number.

| Type | Name | Scales |
|---|---|---|
| 0x01 | air temperature | 0 °C, 1 °F |
| 0x02 | general purpose | 0 %, 1 (dimensionless) |
| 0x03 | illuminance | 0 %, 1 lux |
| 0x04 | power | 0 W, 1 Btu/h |
| 0x05 | humidity | 0 %, 1 g/m³ |
| 0x06 | velocity | 0 m/s, 1 mph |
| 0x07 | direction | 0 ° (0 = no wind, 90 E, 180 S, 270 W, 360 N) |
| 0x08 | atmospheric pressure | 0 kPa, 1 inHg |
| 0x09 | barometric pressure | 0 kPa, 1 inHg |
| 0x0A | solar radiation | 0 W/m² |
| 0x0B | dew point | 0 °C, 1 °F |
| 0x0C | rain rate | 0 mm/h, 1 in/h |
| 0x0D | tide level | 0 m, 1 ft |
| 0x0E | weight | 0 kg, 1 lb |
| 0x0F | voltage | 0 V, 1 mV |
| 0x10 | current | 0 A, 1 mA |
| 0x11 | CO2 level | 0 ppm |
| 0x12 | air flow | 0 m³/h, 1 cfm |
| 0x13 | tank capacity | 0 l, 1 m³, 2 US gal |
| 0x14 | distance | 0 m, 1 cm, 2 ft |
| 0x15 | angle position | 0 %, 1 ° rel. north pole, 2 ° rel. south pole |
| 0x16 | rotation | 0 rpm, 1 Hz |
| 0x17 | water temperature | 0 °C, 1 °F |
| 0x18 | soil temperature | 0 °C, 1 °F |
| 0x19 | seismic intensity | 0 Mercalli, 1 EMS, 2 Liedu, 3 Shindo |
| 0x1A | seismic magnitude | 0 ML, 1 MW, 2 MS, 3 MB |
| 0x1B | ultraviolet | 0 UV index |
| 0x1C | electrical resistivity | 0 Ω·m |
| 0x1D | electrical conductivity | 0 S/m |
| 0x1E | loudness | 0 dB, 1 dBA |
| 0x1F | moisture | 0 %, 1 m³/m³, 2 kΩ, 3 aw |
| 0x20 | frequency | 0 Hz, 1 kHz |
| 0x21 | time | 0 s |
| 0x22 | target temperature | 0 °C, 1 °F |
| 0x23 | particulate matter 2.5 | 0 mol/m³, 1 µg/m³ |
| 0x24 | formaldehyde (CH2O) | 0 mol/m³ |
| 0x25 | radon concentration | 0 Bq/m³, 1 pCi/l |
| 0x26 | methane (CH4) density | 0 mol/m³ |
| 0x27 | volatile organic compounds | 0 mol/m³, 1 ppm |
| 0x28 | carbon monoxide (CO) | 0 mol/m³, 1 ppm |
| 0x29 | soil humidity | 0 % |
| 0x2A | soil reactivity | 0 pH |
| 0x2B | soil salinity | 0 mol/m³ |
| 0x2C | heart rate | 0 bpm |
| 0x2D | blood pressure | 0 mmHg systolic, 1 mmHg diastolic |
| 0x2E | muscle mass | 0 kg |
| 0x2F | fat mass | 0 kg |
| 0x30 | bone mass | 0 kg |
| 0x31 | total body water | 0 kg |
| 0x32 | basal metabolic rate | 0 J |
| 0x33 | body mass index | 0 BMI |
| 0x34 | acceleration X | 0 m/s² |
| 0x35 | acceleration Y | 0 m/s² |
| 0x36 | acceleration Z | 0 m/s² |
| 0x37 | smoke density | 0 % |
| 0x38 | water flow | 0 l/h |
| 0x39 | water pressure | 0 kPa |
| 0x3A | RF signal strength | 0 % (RSSI), 1 dBm |
| 0x3B | particulate matter 10 | 0 mol/m³, 1 µg/m³ |
| 0x3C | respiratory rate | 0 breaths/min |
| 0x3D | relative modulation level | 0 % |
| 0x3E | boiler water temperature | 0 °C, 1 °F |
| 0x3F | domestic hot water temperature | 0 °C, 1 °F |
| 0x40 | outside temperature | 0 °C, 1 °F |
| 0x41 | exhaust temperature | 0 °C, 1 °F |
| 0x42 | water chlorine level | 0 mg/l |
| 0x43 | water acidity | 0 pH |
| 0x44 | water oxidation reduction potential | 0 mV |
| 0x45 | heart rate LF/HF ratio | 0 (unitless) |
| 0x46 | motion direction | 0 ° |
| 0x47 | applied force | 0 N |
| 0x48 | return air temperature | 0 °C, 1 °F |
| 0x49 | supply air temperature | 0 °C, 1 °F |
| 0x4A | condenser coil temperature | 0 °C, 1 °F |
| 0x4B | evaporator coil temperature | 0 °C, 1 °F |
| 0x4C | liquid line temperature | 0 °C, 1 °F |
| 0x4D | discharge line temperature | 0 °C, 1 °F |
| 0x4E | suction pressure | 0 kPa, 1 psi |
| 0x4F | discharge pressure | 0 kPa, 1 psi |
| 0x50 | defrost temperature | 0 °C, 1 °F |
| 0x51 | ozone | 0 µg/m³ |
| 0x52 | sulfur dioxide | 0 µg/m³ |
| 0x53 | nitrogen dioxide | 0 µg/m³ |
| 0x54 | ammonia | 0 µg/m³ |
| 0x55 | lead | 0 µg/m³ |
| 0x56 | particulate matter 1 | 0 µg/m³ |
| 0x57 | person counter (entering) | 0 count |
| 0x58 | person counter (exiting) | 0 count |

→ fields `sensor_type`, `scale`, `unit`, `value` (number), `precision`. Summary: `Sensor Multilevel Report · air temperature 21.5 °C`.

### 4.7 Meter (0x32)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Get | v2–3: [reserved 7–6, scale 5–3, reserved]; v4+: [rate type 7–6, scale 5–3, reserved], scale 2 (when scale = 7) |
| 0x02 | Report | see below |
| 0x03 | Supported Get | — |
| 0x04 | Supported Report | [meter reset bit 7, v4 rate type 6–5, meter type 4–0], [more scale types bit 7 (v4), scale bitmask 6–0 (bit k = scale k)]; v4 if bit 7: number of extra bytes, extra scale-2 bitmask bytes |
| 0x05 | Reset | — (v6 adds a value; show hex) |

Report:

| Offset | Field |
|---|---|
| 2 | scale bit 2 (bit 7, v3+), rate type (bits 6–5, v2+), meter type (bits 4–0) |
| 3 | PSS byte: precision 7–5, scale bits 1–0 in 4–3, size 2–0 |
| 4… | value (size bytes, signed) |
| +0 | v2+: delta time (2 bytes, seconds) |
| +2 | v2+: previous value (size bytes) — present only if delta time ≠ 0 |
| last | v4+: scale 2 (1 byte), present when scale = 7 |

scale = (scale bit 2 << 2) | scale bits 1–0. Rate type: 0 unspecified, 1 import (consumed), 2 export (produced), 3 import+export (Get only).

| Meter type | Scales |
|---|---|
| 0x01 electric | 0 kWh, 1 kVAh, 2 W, 3 pulses, 4 V, 5 A, 6 power factor, 7 → scale 2: 0 kVar, 1 kVarh |
| 0x02 gas | 0 m³, 1 ft³, 3 pulses |
| 0x03 water | 0 m³, 1 ft³, 2 US gal, 3 pulses |
| 0x04 heating | 0 kWh |
| 0x05 cooling | 0 kWh |

→ fields `meter_type`, `rate_type`, `scale`, `unit`, `value`, `delta_time_s`, `previous_value`. Summary: `Meter Report · electric 1234.56 kWh (import) · was 1231.00, 60 s ago`.

### 4.8 Notification / Alarm (0x71)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Event Supported Get | notification type |
| 0x02 | Event Supported Report | notification type, [reserved 7–5, bitmask length 4–0], event bitmask (byte 0 bit k = event k) |
| 0x04 | Get | v1 alarm type; v2: notification type; v3: event |
| 0x05 | Report | see below |
| 0x06 | Set | notification type, status (0x00 off / 0xFF on) |
| 0x07 | Supported Get | — |
| 0x08 | Supported Report | [v1 alarm bit 7, reserved, bitmask length 4–0], type bitmask (byte 0 bit k = type k) |

Report (v1 has only the first two bytes):

| Offset | Field |
|---|---|
| 2 | v1 alarm type (manufacturer-defined; 0 = not used) |
| 3 | v1 alarm level |
| 4 | reserved (was Zensor Net source node) |
| 5 | notification status (0x00 off, 0xFF on, 0xFE no pending notifications) |
| 6 | notification type |
| 7 | event / state (0x00 = idle, 0xFE = unknown) |
| 8 | sequenced (bit 7), reserved (6–5), event parameters length (4–0) |
| 9… | event parameters |
| last | sequence number (only if sequenced) |

Event 0x00 (idle) with one parameter byte: that byte is the event that went idle (`motion detection idle`).
Event parameters: length 1 for Access Control 0x05/0x06 (keypad lock/unlock) → `user 3`; for Water 0x06/0x07 (flow/pressure alarm) → 1 = no data, 2 below low threshold, 3 above high threshold, 4 max; if the parameters start with 0x63 0x03 (an embedded User Code Report) show `user N` only (never the code, §8); for "location" events the parameters may be a Node Naming Location Report — show as text if printable; anything else hex.

Notification types: 0x01 smoke, 0x02 CO, 0x03 CO2, 0x04 heat, 0x05 water, 0x06 access control, 0x07 home security, 0x08 power management, 0x09 system, 0x0A emergency, 0x0B clock, 0x0C appliance, 0x0D home health, 0x0E siren, 0x0F water valve, 0x10 weather, 0x11 irrigation, 0x12 gas, 0x13 pest control, 0x14 light sensor, 0x15 water quality monitoring, 0x16 home monitoring, 0xFF (Get only) first pending.

Events (all types: 0x00 idle, 0xFE unknown event):

| Type | Events |
|---|---|
| 0x01 smoke | 0x01 smoke detected (location), 0x02 smoke detected, 0x03 smoke alarm test, 0x04 replacement required, 0x05 replacement required (end of life), 0x06 alarm silenced, 0x07 maintenance required (periodic inspection), 0x08 maintenance required (dust in device) |
| 0x02 CO | 0x01 CO detected (location), 0x02 CO detected, 0x03 CO test, 0x04 replacement required, 0x05 replacement required (end of life), 0x06 alarm silenced, 0x07 maintenance required (periodic inspection) |
| 0x03 CO2 | 0x01 CO2 detected (location), 0x02 CO2 detected, 0x03 CO2 test, 0x04 replacement required, 0x05 replacement required (end of life), 0x06 alarm silenced, 0x07 maintenance required (periodic inspection) |
| 0x04 heat | 0x01 overheat (location), 0x02 overheat, 0x03 rapid temperature rise (location), 0x04 rapid temperature rise, 0x05 underheat (location), 0x06 underheat, 0x07 heat alarm test, 0x08 replacement required (end of life), 0x09 alarm silenced, 0x0A maintenance required (dust), 0x0B maintenance required (periodic inspection), 0x0C rapid temperature fall (location), 0x0D rapid temperature fall |
| 0x05 water | 0x01 water leak (location), 0x02 water leak, 0x03 water level dropped (location), 0x04 water level dropped, 0x05 replace water filter, 0x06 water flow alarm, 0x07 water pressure alarm, 0x08 water temperature alarm, 0x09 water level alarm, 0x0A sump pump active, 0x0B sump pump failure |
| 0x06 access control | 0x01 manual lock, 0x02 manual unlock, 0x03 RF lock, 0x04 RF unlock, 0x05 keypad lock, 0x06 keypad unlock, 0x07 manual not fully locked, 0x08 RF not fully locked, 0x09 auto lock locked, 0x0A auto lock not fully locked, 0x0B lock jammed, 0x0C all user codes deleted, 0x0D single user code deleted, 0x0E new user code added, 0x0F new user code not added (duplicate), 0x10 keypad temporarily disabled, 0x11 keypad busy, 0x12 new program code entered, 0x13 user code entry exceeds limit, 0x14 RF unlock with invalid user code, 0x15 RF lock with invalid user code, 0x16 window/door open, 0x17 window/door closed, 0x18 window/door handle open, 0x19 window/door handle closed, 0x20 messaging user code entered, 0x40 barrier initialising, 0x41 barrier force exceeded, 0x42 barrier motor time limit exceeded, 0x43 barrier mechanical limits exceeded, 0x44 barrier operation refused (UL), 0x45 barrier unattended operation disabled (UL), 0x46 barrier malfunction, 0x47 barrier vacation mode, 0x48 barrier safety beam obstacle, 0x49 barrier sensor not detected, 0x4A barrier sensor low battery, 0x4B barrier wall station short circuit, 0x4C barrier non-Z-Wave remote |
| 0x07 home security | 0x01 intrusion (location), 0x02 intrusion, 0x03 tampering (cover removed), 0x04 tampering (invalid code), 0x05 glass breakage (location), 0x06 glass breakage, 0x07 motion detection (location), 0x08 motion detection, 0x09 tampering (product moved), 0x0A impact detected, 0x0B magnetic field interference, 0x0C RF jamming detected |
| 0x08 power management | 0x01 power applied, 0x02 AC mains disconnected, 0x03 AC mains reconnected, 0x04 surge detected, 0x05 voltage drop/drift, 0x06 over-current, 0x07 over-voltage, 0x08 over-load, 0x09 load error, 0x0A replace battery soon, 0x0B replace battery now, 0x0C battery charging, 0x0D battery fully charged, 0x0E charge battery soon, 0x0F charge battery now, 0x10 backup battery low, 0x11 battery fluid low, 0x12 backup battery disconnected |
| 0x09 system | 0x01 hardware failure, 0x02 software failure, 0x03 hardware failure (manufacturer code in parameter), 0x04 software failure (manufacturer code in parameter), 0x05 heartbeat, 0x06 tampering (cover removed), 0x07 emergency shutoff |
| 0x0A emergency | 0x01 contact police, 0x02 contact fire service, 0x03 contact medical service |
| 0x0B clock | 0x01 wake up alert, 0x02 timer ended, 0x03 time remaining |
| 0x0E siren | 0x01 siren active |
| 0x0F water valve | 0x01 valve operation, 0x02 master valve operation |
| 0x10 weather | 0x01 rain alarm, 0x02 moisture alarm, 0x03 freeze alarm |
| 0x12 gas | 0x01 combustible gas (location), 0x02 combustible gas, 0x03 toxic gas (location), 0x04 toxic gas, 0x05 gas alarm test, 0x06 replacement required |
| others | show `event 0xNN` |

→ fields `notification_type`, `event`, `status`, `params` (hex), `v1_type`, `v1_level`. Summary: `Notification Report · home security: motion detection`; idle: `· home security: motion detection idle`; v1 only: `Alarm Report · type 21 level 1`.

### 4.9 Battery (0x80)
| Cmd | Name | Layout |
|---|---|---|
| 0x02 | Get | — |
| 0x03 | Report | level (0–100 %, 0xFF = low battery warning); v2: flags 1, flags 2; v3 adds a bit in flags 2 |
| 0x04 | Health Get | — |
| 0x05 | Health Report | maximum capacity (%; 0xFF unknown), PSS byte (scale 0 = °C), battery temperature (size bytes; size 0 = unknown) |

Flags 1: charging status bits 7–6 (0 discharging, 1 charging, 2 maintaining), rechargeable bit 5, backup bit 4, overheating bit 3, low fluid bit 2, replace/recharge bits 1–0 (0 OK, 1 soon, 2 now).
Flags 2: v3 low temperature bit 1, disconnected bit 0.
→ `Battery Report · 86 %` (+ `· charging`, `· replace soon`, …), `Battery Report · low`.

### 4.10 Wake Up (0x84)
| Cmd | Name | Layout |
|---|---|---|
| 0x04 | Interval Set | seconds (3 bytes), node id to notify |
| 0x05 | Interval Get | — |
| 0x06 | Interval Report | seconds (3), node id |
| 0x07 | Notification | — (usually broadcast: the node is awake) |
| 0x08 | No More Information | — (the controller lets the node sleep again) |
| 0x09 | Interval Capabilities Get | — |
| 0x0A | Interval Capabilities Report | minimum (3), maximum (3), default (3), step (3); v3: [reserved, wake up on demand bit 0] |

→ `Wake Up Notification`, `Wake Up Interval Report · every 1 h 0 min → node 1` (format seconds as `h/min/s`).

### 4.11 Thermostat Mode (0x40)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Set | [v3 manufacturer data length 7–5, mode 4–0], manufacturer data |
| 0x02 | Get | — |
| 0x03 | Report | same as Set |
| 0x04 | Supported Get | — |
| 0x05 | Supported Report | bitmask (bit k = mode k) |

Modes: 0x00 off, 0x01 heat, 0x02 cool, 0x03 auto, 0x04 auxiliary heat, 0x05 resume, 0x06 fan only, 0x07 furnace, 0x08 dry air, 0x09 moist air, 0x0A auto changeover, 0x0B energy save heat, 0x0C energy save cool, 0x0D away, 0x0F full power, 0x1F manufacturer specific.
→ `Thermostat Mode Report · heat`.

### 4.12 Thermostat Setpoint (0x43)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Set | [reserved 7–4, setpoint type 3–0], PSS, value |
| 0x02 | Get | [reserved, type 3–0] |
| 0x03 | Report | [reserved, type], PSS, value |
| 0x04 | Supported Get | — |
| 0x05 | Supported Report | bitmask (bit k = type k; see interpretation note in open questions) |
| 0x09 | Capabilities Get | type |
| 0x0A | Capabilities Report | type, PSS, minimum, PSS, maximum |

Types: 0x01 heating, 0x02 cooling, 0x07 furnace, 0x08 dry air, 0x09 moist air, 0x0A auto changeover, 0x0B energy save heating, 0x0C energy save cooling, 0x0D away heating, 0x0E away cooling, 0x0F full power. Scale 0 °C, 1 °F.
→ `Thermostat Setpoint Report · heating 21.0 °C`.

### 4.13 Thermostat Operating State (0x42) and Fan Mode (0x44), Fan State (0x45)
Operating State: 0x02 Get, 0x03 Report [reserved 7–4, state 3–0]; 0x01 Logging Supported Get, 0x04 Logging Supported Report, 0x05 Logging Get, 0x06 Logging Report (show hex). States: 0 idle, 1 heating, 2 cooling, 3 fan only, 4 pending heat, 5 pending cool, 6 vent/economiser, 7 aux heating, 8 2nd stage heating, 9 2nd stage cooling, 10 2nd stage aux heat, 11 3rd stage aux heat. → `Thermostat Operating State Report · heating`.

Fan Mode: 0x01 Set [off bit 7 (v2), reserved, mode 3–0], 0x02 Get, 0x03 Report (same), 0x04 Supported Get, 0x05 Supported Report (bitmask). Modes: 0 auto low, 1 low, 2 auto high, 3 high, 4 auto medium, 5 medium, 6 circulation, 7 humidity circulation, 8 left and right, 9 up and down, 10 quiet, 11 external circulation. → `Thermostat Fan Mode Report · auto low` (+ `· off`).

Fan State: 0x02 Get, 0x03 Report [reserved, state 3–0]: 0 idle, 1 running low, 2 running high, 3 running medium, 4 circulation, 5 humidity circulation, 6 right-left circulation, 7 up-down circulation, 8 quiet circulation.

### 4.14 Central Scene (0x5B)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Supported Get | — |
| 0x02 | Supported Report | supported scenes (1); v2: [slow refresh support bit 7, reserved, bitmask bytes 2–1, identical bit 0], key attribute bitmasks (one set, or one per scene if not identical) |
| 0x03 | Notification | sequence number, [v3 slow refresh bit 7, reserved 6–3, key attributes 2–0], scene number |
| 0x04 | Configuration Set | [slow refresh bit 7] |
| 0x05 | Configuration Get | — |
| 0x06 | Configuration Report | [slow refresh bit 7] |

Key attributes: 0 pressed 1×, 1 released, 2 held down, 3 pressed 2×, 4 pressed 3×, 5 pressed 4×, 6 pressed 5×.
The sequence number lets the UI drop retransmitted duplicates (same node, same sequence → show once).
→ `Central Scene Notification · scene 2 pressed 2×`.

### 4.15 Scene Activation (0x2B)
0x01 Set: scene id (1–255), dimming duration (§1.1; 0xFF = the device's configured duration).
→ `Scene Activation Set · scene 7 (default duration)`.

### 4.16 Door Lock (0x62)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Operation Set | door lock mode |
| 0x02 | Operation Get | — |
| 0x03 | Operation Report | mode, [outside handles 7–4, inside handles 3–0], door condition, lock timeout minutes, lock timeout seconds; v3: target mode, duration |
| 0x04 | Configuration Set | operation type, handles, timeout min, timeout s; v4: auto-relock time (2), hold-and-release time (2), [reserved, block-to-block bit 1, twist assist bit 0] |
| 0x05 | Configuration Get | — |
| 0x06 | Configuration Report | same as Set |
| 0x07 | Capabilities Get | — |
| 0x08 | Capabilities Report | hex (show as such) |

Modes: 0x00 unsecured, 0x01 unsecured with timeout, 0x10 inside handles unsecured, 0x11 inside handles unsecured with timeout, 0x20 outside handles unsecured, 0x21 outside handles unsecured with timeout, 0xFE unknown, 0xFF secured.
Door condition: bit 0 door (0 open, 1 closed), bit 1 bolt (0 locked, 1 unlocked), bit 2 latch (0 open, 1 closed); bits are only meaningful if the lock supports them — show all three.
Handles: bit k = handle k+1 is able to open the door. Timeout 0xFE 0xFE = no timeout. Operation type: 0x01 constant, 0x02 timed.
→ `Door Lock Operation Report · secured · door closed, bolt locked, latch closed`.

### 4.17 Indicator (0x87)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Set | v1: value (level byte); v2: indicator 0 value, [reserved 7–5, object count 4–0], count × (indicator id, property id, value) |
| 0x02 | Get | v2: indicator id |
| 0x03 | Report | same as Set |
| 0x04 | Supported Get | indicator id |
| 0x05 | Supported Report | indicator id, next indicator id, [reserved, bitmask length 4–0], property bitmask |
| 0x06 | Description Get (v4) | indicator id |
| 0x07 | Description Report (v4) | indicator id, length, UTF-8 text |

Indicator ids: 0x01 armed, 0x02 not armed, 0x03 ready, 0x04 fault, 0x05 busy, 0x06 enter id, 0x07 enter PIN, 0x08 code accepted, 0x09 code not accepted, 0x0A armed stay, 0x0B armed away, 0x0C alarming, 0x0D alarming burglar, 0x0E alarming smoke/fire, 0x0F alarming CO, 0x10 bypass challenge, 0x11 entry delay, 0x12 exit delay, 0x13 alarming medical, 0x14 alarming freeze, 0x15 alarming water leak, 0x16 alarming panic, 0x20–0x27 zone 1–8 armed, 0x30 LCD backlight, 0x40–0x42 button backlit letters/digits/commands, 0x43–0x4E button 1–12 indication, 0x50 node identify, 0x60–0x7F generic event sound 1–32, 0xF0 buzzer; others hex.
Property ids: 0x01 multilevel, 0x02 binary, 0x03 on/off period (0.1 s), 0x04 on/off cycles, 0x05 on time within period (0.1 s), 0x06 timeout hours, 0x07 timeout minutes, 0x08 timeout seconds, 0x09 timeout 1/100 s, 0x0A sound level, 0x0B low power.
→ `Indicator Set · node identify: on/off period 0.8 s, 3 cycles`.

### 4.18 Configuration (0x70)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Default Reset (v4) | — |
| 0x04 | Set | parameter number, [default bit 7, reserved, size 2–0], value (size bytes) |
| 0x05 | Get | parameter number |
| 0x06 | Report | parameter number, [reserved, size 2–0], value |
| 0x07 | Bulk Set (v2) | parameter offset (2), count, [default bit 7, handshake bit 6, reserved, size 2–0], count × value |
| 0x08 | Bulk Get | parameter offset (2), count |
| 0x09 | Bulk Report | parameter offset (2), count, reports to follow, [default bit 7, handshake bit 6, reserved, size], count × value |
| 0x0A | Name Get (v3) | parameter number (2) |
| 0x0B | Name Report | parameter number (2), reports to follow, UTF-8 text |
| 0x0C | Info Get | parameter number (2) |
| 0x0D | Info Report | parameter number (2), reports to follow, UTF-8 text |
| 0x0E | Properties Get | parameter number (2) |
| 0x0F | Properties Report | parameter number (2), [alters capabilities bit 7 (v4), readonly bit 6, format 5–3, size 2–0], min, max, default (size bytes each), next parameter number (2), v4: [reserved, no bulk support bit 1, advanced bit 0] |

Value: signed by default (Properties format 0 = signed, 1 = unsigned, 2 = enumerated, 3 = bit field). Without a Properties Report, show signed decimal and hex.
Name/Info reports may be split; append the text pieces per (node, parameter) if desired.
→ `Configuration Report · parameter 13 = -200 (0xFF38, 2 bytes)`.

### 4.19 Association (0x85) and Multi Channel Association (0x8E)
Association:

| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Set | group, node ids… |
| 0x02 | Get | group |
| 0x03 | Report | group, max nodes supported, reports to follow, node ids… |
| 0x04 | Remove | group (0 = all), node ids… |
| 0x05 | Groupings Get | — |
| 0x06 | Groupings Report | number of groups |
| 0x0B | Specific Group Get (v2) | — |
| 0x0C | Specific Group Report | group |

Multi Channel Association: same command numbers 0x01–0x06; after the node ids comes the marker 0x00, then pairs (node id, [bit address bit 7, end point 6–0]) (bit address 1 → bits 6–0 are an end-point mask as in §2.2).
Group 1 is the lifeline in Z-Wave Plus devices.
→ `Association Report · group 1 (max 5): nodes 1`, `Multi Channel Association Set · group 2: nodes 5, 7.1, 7.2` (node.endpoint).

### 4.20 Association Group Info (0x59)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Group Name Get | group |
| 0x02 | Group Name Report | group, length, UTF-8 name |
| 0x03 | Group Info Get | [refresh cache bit 7, list mode bit 6, reserved], group |
| 0x04 | Group Info Report | [list mode bit 7, dynamic info bit 6, group count 5–0], group count × 7 bytes: group, mode (0), profile MSB, profile LSB, reserved, event code (2) |
| 0x05 | Command List Get | [allow cache bit 7, reserved], group |
| 0x06 | Command List Report | group, list length, list of (CC, command) pairs (extended CCs take 2 bytes) |

Profiles (MSB.LSB): 0x00.0x00 not applicable, 0x00.0x01 lifeline, 0x20.n control key n, 0x31.t sensor (Sensor Multilevel type t), 0x71.t notification (type t), 0x32.t meter (type t), 0x6B.n irrigation channel n.
→ `Association Group Info Name Report · group 2 "On/Off control"`; Command List: `group 2 → Basic Set, Switch Multilevel Set`.

### 4.21 Manufacturer Specific (0x72)
| Cmd | Name | Layout |
|---|---|---|
| 0x04 | Get | — |
| 0x05 | Report | manufacturer id (2), product type id (2), product id (2) |
| 0x06 | Device Specific Get (v2) | [reserved, device id type 2–0] |
| 0x07 | Device Specific Report | [reserved, device id type 2–0], [data format 7–5, data length 4–0], data |

Show the three ids as 4-digit hex joined with `-`: `0086-0002-0064` (this is the usual key into public device databases). Device id type: 0 factory default (OEM), 1 serial number, 2 pseudo-random. Data format 0 = UTF-8 text, 1 = binary (show hex).
No manufacturer name table is bundled (project rule: third-party registers are downloaded on request, never bundled). If such a download exists later, look the manufacturer id up there.
→ `Manufacturer Specific Report · 0086-0002-0064`.

### 4.22 Version (0x86)
| Cmd | Name | Layout |
|---|---|---|
| 0x11 | Get | — |
| 0x12 | Report | v1: library type, protocol version, protocol sub-version, application version, application sub-version. v2+: library type, protocol version, protocol sub-version, firmware 0 version, firmware 0 sub-version, hardware version, number of firmware targets N, N × (version, sub-version) |
| 0x13 | Command Class Get | CC |
| 0x14 | Command Class Report | CC, version |
| 0x15 | Capabilities Get (v3) | — |
| 0x16 | Capabilities Report | [reserved, Z-Wave software bit 2, command class bit 1, version bit 0] |
| 0x17 | Z-Wave Software Get | — |
| 0x18 | Z-Wave Software Report | SDK version (3), application framework API version (3), its build (2), host interface version (3), its build (2), protocol version (3), its build (2), application version (3), its build (2) |

v1 vs v2 Report: 5 parameter bytes = v1, ≥ 7 = v2. Three-byte versions display as `7.18.3`; all-zero means "not present".
Library types: 0x01 static controller, 0x02 controller, 0x03 enhanced end node, 0x04 end node, 0x05 installer, 0x06 routing end node, 0x07 bridge controller, 0x08 device under test, 0x09 not applicable, 0x0A AV remote, 0x0B AV device.
→ `Version Report · enhanced end node · protocol 7.18 · firmware 1.2 · hardware 1`; `Version Command Class Report · Switch Binary v2`.

### 4.23 Z-Wave Plus Info (0x5E)
0x01 Get; 0x02 Report: Z-Wave Plus version (1), role type (1), node type (1), installer icon (2), user icon (2).
Role types: 0x00 central static controller, 0x01 sub static controller, 0x02 portable controller, 0x03 portable reporting controller, 0x04 portable end node, 0x05 always-on end node, 0x06 sleeping reporting end node, 0x07 sleeping listening end node (FLiRS), 0x08 network-aware end node.
Node types: 0x00 Z-Wave Plus node, 0x02 Z-Wave Plus for IP gateway.
Icon type: high byte = category, low byte = sub-type (show hex for the sub-type). Categories: 0x01 central controller, 0x02 display, 0x03 door lock keypad, 0x04 fan switch, 0x05 gateway, 0x06 light dimmer switch, 0x07 on/off power switch, 0x08 power strip, 0x09 AV remote, 0x0A multipurpose remote, 0x0B simple remote, 0x0C notification sensor (sub-type = notification type), 0x0D multilevel sensor (sub-type = sensor type), 0x0E set-top box, 0x0F siren, 0x10 sub energy meter, 0x11 sub-system controller, 0x12 HVAC thermostat, 0x13 setback thermostat, 0x14 TV, 0x15 valve, 0x16 wall controller, 0x17 whole-home meter, 0x18 window covering (no position), 0x19 window covering (end-point aware), 0x1A window covering (position aware), 0x1B repeater.
→ `Z-Wave Plus Info Report · v2 · always-on end node · icon on/off power switch (0x0700)`.

### 4.24 Powerlevel (0x73)
| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Set | power level, timeout (s) |
| 0x02 | Get | — |
| 0x03 | Report | power level, timeout (s) |
| 0x04 | Test Node Set | test node id, power level, test frame count (2) |
| 0x05 | Test Node Get | — |
| 0x06 | Test Node Report | test node id, status (0 failed, 1 success, 2 in progress), acknowledged frame count (2) |

Power level 0x00 normal, 0x01–0x09 = −1 … −9 dBm relative to normal.
→ `Powerlevel Test Node Report · node 7 · success · 10 acks`.

### 4.25 Time (0x8A), Clock (0x81), Time Parameters (0x8B)
Time: 0x01 Time Get; 0x02 Time Report [RTC failure bit 7, reserved 6–5, hour 4–0], minute, second; 0x03 Date Get; 0x04 Date Report year (2), month, day; v2: 0x05 Time Offset Set, 0x06 Time Offset Get, 0x07 Time Offset Report: [sign bit 7, TZ hours 6–0], TZ minutes, [sign bit 7, DST offset minutes 6–0], DST start month, day, hour, DST end month, day, hour.
Clock: 0x04 Set [weekday 7–5 (0 unused, 1 Monday … 7 Sunday), hour 4–0], minute; 0x05 Get; 0x06 Report (same as Set).
Time Parameters: 0x01 Set, 0x02 Get, 0x03 Report: year (2), month, day, hour, minute, second (UTC).
→ `Time Report · 14:05:09`, `Date Report · 2026-12-13`, `Clock Report · Sun 14:05`, `Time Parameters Report · 2026-12-13 14:05:09 UTC`.

### 4.26 Device Reset Locally (0x5A)
0x01 Notification (no parameters). → `Device Reset Locally Notification` (the node has left the network).

### 4.27 Firmware Update Meta Data (0x7A) — identifiers only
| Cmd | Name | Show |
|---|---|---|
| 0x01 | Meta Data Get | — |
| 0x02 | Meta Data Report | manufacturer id (2), firmware 0 id (2), firmware 0 checksum (2); v3: upgradable (1), number of extra targets N (1), max fragment size (2), N × firmware id (2); v5: hardware version (1); later bytes hex |
| 0x03 | Request Get | manufacturer id (2), firmware id (2), checksum (2); v3: firmware target (1), fragment size (2); later bytes hex |
| 0x04 | Request Report | status (0xFF = valid, otherwise refusal code; hex) |
| 0x05 | Get | number of reports (1), [reserved bit 15, report number 14–0] (2) |
| 0x06 | Report | [last bit 15, report number 14–0] (2), data, v2: checksum (2) — show only "fragment N, k bytes (last)" |
| 0x07 | Status Report | status (hex; 0xFF = success), v3: wait time (2, s) |
| 0x08 | Activation Set | hex |
| 0x09 | Activation Status Report | hex |
| 0x0A | Prepare Get | hex |
| 0x0B | Prepare Report | hex |

→ `Firmware Update Meta Data Report · 0086 / firmware 0064 · checksum 1A2B`, `Firmware Update Report · fragment 12, 40 bytes`. Never store firmware bytes.

### 4.28 Application Status (0x22)
0x01 Busy: status (0 try again later, 1 try again in wait time, 2 request queued), wait time (s). 0x02 Rejected Request: status (0).
→ `Application Status Busy · retry in 5 s`.

### 4.29 Window coverings
Basic Window Covering (0x50, obsolete): 0x01 Start Level Change [reserved, open/close bit 6 (0 open, 1 close), reserved]; 0x02 Stop Level Change. → `Basic Window Covering Start Level Change · close`.

Window Covering (0x6A):

| Cmd | Name | Layout |
|---|---|---|
| 0x01 | Supported Get | — |
| 0x02 | Supported Report | [reserved 7–4, mask bytes 3–0], parameter mask (bit k = parameter k) |
| 0x03 | Get | parameter id |
| 0x04 | Report | parameter id, current value, target value, duration |
| 0x05 | Set | [reserved, count 4–0], count × (parameter id, value), duration |
| 0x06 | Start Level Change | [reserved, up/down bit 6 (0 up/open, 1 down/close), reserved], parameter id, duration |
| 0x07 | Stop Level Change | parameter id |

Parameter ids (even = movement only, odd = with position 0–99): 0x00/0x01 outbound left, 0x02/0x03 outbound right, 0x04/0x05 inbound left, 0x06/0x07 inbound right, 0x08/0x09 inbound right/left, 0x0A/0x0B vertical slats angle, 0x0C/0x0D outbound bottom, 0x0E/0x0F outbound top, 0x10/0x11 inbound bottom, 0x12/0x13 inbound top, 0x14/0x15 inbound top/bottom, 0x16/0x17 horizontal slats angle.
→ `Window Covering Report · outbound bottom position 40 → 99 in 10 s`.

### 4.30 Small extras worth decoding (low effort)
| CC | Command | Layout → summary |
|---|---|---|
| 0x82 Hail | 0x01 Hail | — → `Hail` |
| 0x27 Switch All | 0x01 Set [mode], 0x02 Get, 0x03 Report [mode], 0x04 On, 0x05 Off | mode 0x00 excluded, 0x01 off only, 0x02 on only, 0xFF both |
| 0x75 Protection | 0x01 Set / 0x03 Report: local state (0 unprotected, 1 by sequence, 2 no operation), v2: RF state (0 unprotected, 1 no RF control, 2 no RF response) | `Protection Report · local unprotected, RF unprotected` |
| 0x66 Barrier Operator | 0x01 Set [target 0x00 close / 0xFF open], 0x02 Get, 0x03 Report [state] | state 0x00 closed, 0x01–0x63 position %, 0xFC closing, 0xFD stopped, 0xFE opening, 0xFF open |
| 0x77 Node Naming and Location | 0x01 Name Set / 0x03 Name Report, 0x04 Location Set / 0x06 Location Report: [reserved, char presentation 2–0 (0 ASCII, 1 extended ASCII, 2 UTF-16)], text (≤ 16 bytes) | `Node Naming Name Report · "Kitchen lamp"` |
| 0x63 User Code | 0x01 Set / 0x03 Report: user id, user id status (0 available, 1 occupied/enabled, 2 disabled), code | **never show or store the code**: `User Code Report · user 3 occupied · code hidden` |

---

## 5. Command class id → name table

Extended (two-byte) ids start with 0xF1–0xFF; the only one commonly seen is 0xF1 0x00 "Security Scheme 0 Mark" in S0 Commands Supported Reports. 0xEF "Mark" separates supported from controlled classes in lists and is not a class.

| Id | Name | Id | Name |
|---|---|---|---|
| 0x00 | No Operation | 0x5C | IP Association |
| 0x01 | Z-Wave Protocol | 0x5D | Anti-Theft |
| 0x20 | Basic | 0x5E | Z-Wave Plus Info |
| 0x21 | Controller Replication | 0x5F | Z/IP Gateway |
| 0x22 | Application Status | 0x60 | Multi Channel |
| 0x23 | Z/IP | 0x61 | Z/IP Portal |
| 0x24 | Security Panel Mode | 0x62 | Door Lock |
| 0x25 | Switch Binary | 0x63 | User Code |
| 0x26 | Switch Multilevel | 0x64 | Humidity Control Setpoint |
| 0x27 | Switch All | 0x65 | DMX |
| 0x28 | Switch Toggle Binary | 0x66 | Barrier Operator |
| 0x29 | Switch Toggle Multilevel | 0x67 | Network Management Installation and Maintenance |
| 0x2A | Chimney Fan | 0x68 | Z/IP Naming and Location |
| 0x2B | Scene Activation | 0x69 | Mailbox |
| 0x2C | Scene Actuator Configuration | 0x6A | Window Covering |
| 0x2D | Scene Controller Configuration | 0x6B | Irrigation |
| 0x2E | Security Panel Zone | 0x6C | Supervision |
| 0x2F | Security Panel Zone Sensor | 0x6D | Humidity Control Mode |
| 0x30 | Sensor Binary | 0x6E | Humidity Control Operating State |
| 0x31 | Sensor Multilevel | 0x6F | Entry Control |
| 0x32 | Meter | 0x70 | Configuration |
| 0x33 | Switch Color | 0x71 | Notification (Alarm) |
| 0x34 | Network Management Inclusion | 0x72 | Manufacturer Specific |
| 0x35 | Meter Pulse | 0x73 | Powerlevel |
| 0x36 | Basic Tariff Information | 0x74 | Inclusion Controller |
| 0x37 | HRV Status | 0x75 | Protection |
| 0x38 | Thermostat Heating | 0x76 | Lock |
| 0x39 | HRV Control | 0x77 | Node Naming and Location |
| 0x3A | DCP Configuration | 0x78 | Node Provisioning |
| 0x3B | DCP Monitor | 0x79 | Sound Switch |
| 0x3C | Meter Table Configuration | 0x7A | Firmware Update Meta Data |
| 0x3D | Meter Table Monitor | 0x7B | Grouping Name |
| 0x3E | Meter Table Push Configuration | 0x7C | Remote Association Activate |
| 0x3F | Prepayment | 0x7D | Remote Association Configuration |
| 0x40 | Thermostat Mode | 0x7E | Anti-Theft Unlock |
| 0x41 | Prepayment Encapsulation | 0x80 | Battery |
| 0x42 | Thermostat Operating State | 0x81 | Clock |
| 0x43 | Thermostat Setpoint | 0x82 | Hail |
| 0x44 | Thermostat Fan Mode | 0x84 | Wake Up |
| 0x45 | Thermostat Fan State | 0x85 | Association |
| 0x46 | Climate Control Schedule | 0x86 | Version |
| 0x47 | Thermostat Setback | 0x87 | Indicator |
| 0x48 | Rate Table Configuration | 0x88 | Proprietary |
| 0x49 | Rate Table Monitor | 0x89 | Language |
| 0x4A | Tariff Table Configuration | 0x8A | Time |
| 0x4B | Tariff Table Monitor | 0x8B | Time Parameters |
| 0x4C | Door Lock Logging | 0x8C | Geographic Location |
| 0x4D | Network Management Basic Node | 0x8E | Multi Channel Association |
| 0x4E | Schedule Entry Lock | 0x8F | Multi Command |
| 0x4F | Z/IP 6LoWPAN | 0x90 | Energy Production |
| 0x50 | Basic Window Covering | 0x91 | Manufacturer Proprietary |
| 0x51 | Move To Position Window Covering | 0x92 | Screen Meta Data |
| 0x52 | Network Management Proxy | 0x93 | Screen Attributes |
| 0x53 | Schedule | 0x94 | Simple AV Control |
| 0x54 | Network Management Primary | 0x95 | AV Content Directory Meta Data |
| 0x55 | Transport Service | 0x96 | AV Renderer Status |
| 0x56 | CRC-16 Encapsulation | 0x97 | AV Content Search Meta Data |
| 0x57 | Application Capability | 0x98 | Security 0 |
| 0x58 | Z/IP ND | 0x99 | AV Tagging Meta Data |
| 0x59 | Association Group Information | 0x9A | IP Configuration |
| 0x5A | Device Reset Locally | 0x9B | Association Command Configuration |
| 0x5B | Central Scene | 0x9C | Sensor Alarm |
| | | 0x9D | Silence Alarm |
| | | 0x9E | Sensor Configuration |
| | | 0x9F | Security 2 |
| | | 0xA0 | IR Repeater |
| | | 0xA1 | Authentication |
| | | 0xA2 | Authentication Media Write |
| | | 0xA3 | Generic Schedule |
| | | 0xEF | (Mark) |
| | | 0xF0 | Non-Interoperable |

Ids not listed (0x02–0x1F, 0x83, 0x8D, 0xA4–0xEE): `class 0xNN`. Manufacturer Proprietary (0x91) payload starts with the manufacturer id (2): show `Manufacturer Proprietary · 010F · <hex>`.

---

## 6. Summary format rules

- `<frame summary> · <encap tags> · <CC name> <command name> · <value>`; omit empty parts; no double spaces (existing code already collapses them).
- Encap tags: `CRC-16`, `ep 2→1`, `supervised #5`, `S0`, `S2 #42 Authenticated` (decrypted) or `S2 #42` (still encrypted), `multi`.
- Units follow a number after one space (`21.5 °C`, `86 %`, `1234.56 kWh`). Percent levels: `50 %`.
- Lists: at most 8 items, then `… (+n)`.
- Strings from the air (names, descriptions): strip control characters, cap at 64 chars, show in double quotes.

---

## 7. Test vectors (application payloads; **constructed** from the layouts above, not captured)

Each line is the MPDU payload starting at the command class byte (wrap it in `synth::singlecast` for a full frame). The `→` shows the expected summary tail and key fields.

| # | Payload (hex) | Expected |
|---|---|---|
| 1 | `31 05 01 22 00 D7` | Sensor Multilevel Report · air temperature 21.5 °C (type 1, precision 1, scale 0, size 2, raw 215) |
| 2 | `32 02 21 44 00 01 E2 40 00 3C 00 01 E0 DC` | Meter Report · electric 1234.56 kWh (import) · was 1231.00, 60 s ago (type 1, rate 1, scale 0, precision 2, size 4) |
| 3 | `71 05 00 00 00 FF 07 08 00` | Notification Report · home security: motion detection (status on, no parameters) |
| 4 | `71 05 00 00 00 FF 06 06 01 03` | Notification Report · access control: keypad unlock · user 3 |
| 5 | `71 05 00 00 00 FF 07 00 01 08` | Notification Report · home security: motion detection idle |
| 6 | `26 03 32 63 05` | Switch Multilevel Report · 50 % → 99 % in 5 s |
| 7 | `84 06 00 0E 10 01` | Wake Up Interval Report · every 1 h 0 min → node 1 (3600 s) |
| 8 | `72 05 00 86 00 02 00 64` | Manufacturer Specific Report · 0086-0002-0064 |
| 9 | `86 12 03 07 12 01 02 01 00` | Version Report · enhanced end node · protocol 7.18 · firmware 1.2 · hardware 1 (v2, 0 extra targets) |
| 10 | `5E 02 02 05 00 07 00 07 00` | Z-Wave Plus Info Report · v2 · always-on end node · icon on/off power switch (0x0700) |
| 11 | `5B 03 2A 03 02` | Central Scene Notification · scene 2 pressed 2× (sequence 42) |
| 12 | `43 03 01 22 00 D2` | Thermostat Setpoint Report · heating 21.0 °C |
| 13 | `62 03 FF 00 05 FE FE` | Door Lock Operation Report · secured · door closed, bolt locked, latch closed (no timeout) |
| 14 | `70 06 0D 02 FF 38` | Configuration Report · parameter 13 = -200 (0xFF38, 2 bytes) |
| 15 | `85 03 01 05 00 01` | Association Report · group 1 (max 5): nodes 1 |
| 16 | `80 03 FF` | Battery Report · low |
| 17 | `60 0D 02 01 31 05 01 22 00 D7` | encap `ep 2→1` · Sensor Multilevel Report · air temperature 21.5 °C; `endpoint {src 2, dst 1}` |
| 18 | `6C 01 85 03 25 01 FF` | encap `supervised #5 +updates` · Switch Binary Set · on |
| 19 | `6C 02 05 FF 00` | Supervision Report #5 · success |
| 20 | `56 01 20 02 4D 26` | encap `CRC-16` (CRC 0x4D26 ok) · Basic Get |
| 21 | `56 01 31 05 01 22 00 D7 7E 04` | encap `CRC-16` (0x7E04 ok) · Sensor Multilevel Report · air temperature 21.5 °C; flipping any byte → `CRC-16 ✗` |
| 22 | `8F 01 02 03 80 03 64 06 31 05 01 22 00 D7` | multi · Battery Report · 100 % + Sensor Multilevel Report · air temperature 21.5 °C |
| 23 | `01 01 D3 9C 01 04 10 01 5E 25 85 59 86 72 5A 73` | Node Info · routing end node, switch binary (power switch) · listening, routing, beam · 40k/100k · protocol version 3 · supported: Z-Wave Plus Info, Switch Binary, Association, Association Group Information, Version, Manufacturer Specific, Device Reset Locally, Powerlevel |
| 24 | `00` | NOP |
| 25 | `9F 02 11 01 E0 E1 E2 E3 E4 E5 E6 E7 E8 E9 EA EB EC ED EE EF` | Security 2 Nonce Report #17 · SOS (new SPAN); REI E0…EF |
| 26 | `98 80 A1 B2 C3 D4 E5 F6 07 18` | Security S0 Nonce Report · nonce id 0xA1 |

CRC check: the CRC-16 of §2.1 over ASCII "123456789" is 0xE5CC (already a unit test).

---

## 8. Privacy rules for decoded content

- User Code (0x63) codes, S0 Network Key Set (0x98 0x06) and S2 Network Key Report (0x9F 0x0A) contents are never shown, logged or stored, even when decryption produced them. Show only that they occurred.
- Firmware fragments are not stored.
- Names/locations from Node Naming and AGI are shown (they belong to the user's own network) but not uploaded anywhere.

---

## 9. Decryption with user-supplied keys

Policy:
- Keys come only from the user (typed or pasted, as exported from **their own** controller): up to four 16-byte keys, hex: **S0**, **S2 Unauthenticated**, **S2 Authenticated**, **S2 Access Control**. (Long Range has separate S2 Authenticated/Access Control LR keys; Long Range is not implemented.) Keys are stored locally like other settings, never written to logs or events, never sent anywhere; the settings UI shows them masked.
- Keys are bound to a HomeID (setting: HomeID → keys); frames of other HomeIDs are never decrypted.
- RustSDR never derives or recovers keys from the air: it must not try the S0 inclusion key (§9.1) and cannot obtain S2 temporary keys (ECDH). It never sends Nonce Get/Report or anything else.
- A failed MAC/tag check means "not decrypted": show the frame as encrypted; never show unauthenticated plaintext.
- Decrypted frames: `encrypted: false`, `decrypted: true`, `security_class` (e.g. `S2 Authenticated`), and the inner command is decoded by the normal pipeline (§1).

Primitives (all AES-128): AES-ECB single block (FIPS 197), AES-OFB, AES-CMAC (NIST SP 800-38B / RFC 4493), AES-CCM (SP 800-38C), CTR_DRBG with AES-128 (SP 800-90A).

### 9.1 Security S0 (0x98)

**Keys** (network key NK, 16 bytes):
- authentication key Ka = AES-ECB(NK, 16 × 0x55)
- encryption key Ke = AES-ECB(NK, 16 × 0xAA)

**Nonces**: each nonce is 8 random bytes; its first byte is the nonce id. A node that wants to send an encrypted command to B first sends Nonce Get (98 40); B replies with Nonce Report (98 80 + 8-byte nonce) — **in clear**. A nonce is used once and is valid only for a few seconds (receiver side timeout, typically ≈ 3–10 s; the listener should accept up to 20 s).

**Message Encapsulation** (98 81, or 98 C1 when the sender also wants a new nonce back):

| Offset | Field |
|---|---|
| 0–1 | 98 81 / 98 C1 |
| 2–9 | sender nonce SN (8) |
| 10 … n−10 | encrypted payload (1–N bytes) |
| n−9 | receiver nonce id (first byte of the receiver's nonce RN) |
| n−8 … n−1 | MAC (8) |

- IV = SN ‖ RN (16 bytes).
- Encryption: AES-OFB with Ke and IV (keystream block 1 = AES(Ke, IV), block i = AES(Ke, block i−1)); plaintext = ciphertext XOR keystream (truncate to the payload length).
- MAC: authentication data A = [command byte (0x81 or 0xC1), source node id, destination node id, encrypted payload length (1), encrypted payload], zero-padded to a multiple of 16 bytes. State = AES(Ka, IV); for each 16-byte block of A: state = AES(Ka, state XOR block). MAC = first 8 bytes of state. Compare with the received MAC before using the plaintext.
- Source/destination are the MPDU's source and destination node ids (for a routed frame: the original source and final destination, not the repeaters).
- Decrypted payload: byte 0 = [reserved 7–6, second frame bit 5, sequenced bit 4, sequence counter 3–0], then the inner command (CC, command, parameters). If "sequenced" is set, the command is split over two encapsulations with the same sequence counter; the second one has "second frame" set; concatenate the inner bytes of the first and the second before decoding.
- Encap tag: `S0`.

**What a passive listener needs to decrypt one S0 frame:**
1. NK for that HomeID.
2. The Nonce Report sent **by the encapsulation's destination to its source**, whose first byte equals the receiver nonce id, heard shortly before (keep the last ~8 nonces per (HomeID, node pair, direction), expire after 20 s). The Nonce Report usually is the frame right before; with 98 C1 the next frame's nonce comes in the Nonce Report that follows.
3. The encapsulation frame itself, error-free.

If the Nonce Report was missed, the frame cannot be decrypted (the 8-byte RN is random); show it as encrypted.

**Not to do:** S0 inclusion sends the real network key (98 06) encrypted under a key derived from an all-zero NK. RustSDR must never try the all-zero key and must never show a Network Key Set's content.

### 9.2 Security 2 (0x9F)

**Classes and keys.** Each network has one 16-byte permanent network key per class: S2 Unauthenticated (bitmask 0x01), S2 Authenticated (0x02), S2 Access Control (0x04), and the S0 key (0x80). Each S2 key PNK is expanded with CKDF-NetworkKeyExpand (all CMAC = AES-CMAC):

| Step | Computation |
|---|---|
| ConstantNK | 0x55 repeated 15 times |
| T1 = KeyCCM | CMAC(PNK, ConstantNK ‖ 0x01) |
| T2 | CMAC(PNK, T1 ‖ ConstantNK ‖ 0x02) |
| T3 | CMAC(PNK, T2 ‖ ConstantNK ‖ 0x03) |
| PString (personalisation string, 32 bytes) | T2 ‖ T3 |
| T4 = KeyMPAN | CMAC(PNK, T3 ‖ ConstantNK ‖ 0x04) |

During inclusion the joining node and the controller use a *temporary* key from ECDH (Curve25519): PRK = CMAC(ConstantPRK = 0x33 × 16, shared secret ‖ public key A ‖ public key B), then the same expansion with ConstantTE = 0x88 × 15 (giving the temporary KeyCCM and PString). A passive listener never has the ECDH private keys, so frames under the temporary key (KEX phase: Network Key Get/Report/Verify) cannot and must not be decrypted; show them as encrypted.

**SPAN (Singlecast Pre-Agreed Nonce) establishment** between nodes A (sender) and B (receiver):
1. A → B: Nonce Get (9F 01, seq) — optional; B may also send a Nonce Report on its own after failing to decrypt.
2. B → A: Nonce Report (9F 02) with SOS = 1 and **REI** (16 bytes, in clear).
3. A → B: Message Encapsulation with the **SPAN extension** carrying **SEI** (16 bytes, in clear).
4. Both sides compute the mixed entropy input:
   - NoncePRK = CMAC(ConstantNonce = 0x26 × 16, SEI ‖ REI) — SEI from the node that sent the SPAN extension first.
   - ConstantEI = 0x88 × 15; T0 = ConstantEI ‖ 0x00; T1 = CMAC(NoncePRK, T0 ‖ ConstantEI ‖ 0x01); T2 = CMAC(NoncePRK, T1 ‖ ConstantEI ‖ 0x02); **MEI** = T1 ‖ T2 (32 bytes).
5. Both instantiate a CTR_DRBG (AES-128, no derivation function, no reseed, no prediction resistance, no additional input): Key = 0¹⁶, V = 0¹⁶; seed material = MEI XOR PString (of the class key used); Update(seed material).
   - Update(data, 32 bytes): repeat twice: V = V + 1 (mod 2¹²⁸, big-endian), append AES(Key, V); XOR the 32 bytes with data; Key = first 16, V = last 16.
   - Generate (one 16-byte block): V = V + 1; out = AES(Key, V); then Update(32 zero bytes). **Nonce = first 13 bytes of out.**
6. Every S2 Message Encapsulation between A and B — **in either direction** — takes the next nonce from this shared SPAN, starting with the frame that carried the SPAN extension.

**AES-CCM** (singlecast): key = KeyCCM of the class, nonce 13 bytes (L = 2), tag 8 bytes. Plaintext = [encrypted extensions if the encrypted-extension bit is set] ‖ inner command. Additional authenticated data:

| Field | Size |
|---|---|
| sender node id | 1 (2 for Long Range) |
| receiver node id | 1 (2 for Long Range) |
| HomeID | 4 |
| message length = total length of the S2 command, from the 0x9F byte to the last tag byte | 2 (big-endian) |
| sequence number | 1 |
| flags byte (reserved, encrypted ext bit 1, ext bit 0) | 1 |
| unencrypted extensions, verbatim | n |

Ciphertext = the bytes after the unencrypted extensions up to (not including) the last 8; tag = last 8.

**Choosing the class.** The frame does not say which class key was used. When a SPAN is established, try each configured S2 key (Access Control, Authenticated, Unauthenticated): instantiate the DRBG with that key's PString, generate the first nonce, try CCM with that key's KeyCCM. The one that authenticates fixes the class for this SPAN. (A node pair uses one class per SPAN; a new SPAN may change class.)

**Following a SPAN passively.** State per (HomeID, unordered node pair): class, DRBG Key/V, last seen (src, sequence number, frame hash).
- Retransmissions (same source, same sequence number, same bytes — MAC-layer retries, routed copies) do **not** consume a nonce: deduplicate before advancing.
- For each new S2 encap between the pair: copy the DRBG, generate a nonce, try CCM. On success, commit the copy. On failure, try up to 5 further nonces on the copy (the listener missed frames); commit on success. Otherwise mark the SPAN "lost" and keep showing frames as encrypted.
- A new Nonce Report with SOS = 1 (REI) followed by an encap with a SPAN extension (SEI) re-synchronises: replace the state. A SPAN extension whose matching REI was not heard cannot be used → wait for the next one.
- The listener cannot start following a pair that established its SPAN before the listener started; it needs a fresh Nonce Report + SPAN exchange (these happen after node restarts, failed decryptions, or periodically).
- If the receiver (B) missed a frame, it answers with a Nonce Report (SOS = 1) and the pair re-establishes the SPAN; the listener follows naturally.

**MPAN (multicast), outline.**
- A multicast S2 frame (sent as a G.9959 multicast or broadcast) carries the **MGRP** extension (group id, unencrypted). Its nonce comes from the group's 16-byte **MPAN state**: nonce = first 13 bytes of AES-ECB(KeyMPAN, MPAN state); afterwards the state is incremented by 1 (128-bit big-endian). AAD is as above with the receiver node id replaced by the group id.
- The sender then sends each member a singlecast "follow-up" S2 frame with the MGRP extension; members out of sync reply with a Nonce Report with MOS = 1 (or MOS extension), and the sender sends them the current MPAN state in an **encrypted MPAN extension** (group id + state).
- A passive listener learns an MPAN state only by decrypting such an MPAN extension in a singlecast frame (so it must already follow that pair's SPAN). Store per (HomeID, sender, group id). Multicast decryption is optional; minimum is to show `S2 multicast · group 3 · encrypted`.

### 9.3 Decryption test vectors (**constructed** with a scratch script from the procedures above; they check self-consistency of an implementation against this spec, not against a real device — see open questions)

S0 key derivation, NK = `00 01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F`:
- Ka = `A5 54 8F 94 15 01 84 20 2F 82 00 AA A9 D0 2D 56`
- Ke = `FB D4 9B 09 1A 38 F8 7A D5 C3 EE 25 80 BA 41 4C`

S0 Message Encapsulation, same NK, source node 1 → destination node 2, SN = `11 22 33 44 55 66 77 88`, RN (from the Nonce Report 2 → 1) = `A1 B2 C3 D4 E5 F6 07 18`, plaintext `00 25 01 FF` (not sequenced; Switch Binary Set on):
- ciphertext `2F 67 B8 F9`, MAC `BD 43 76 83 3F DF 9F 6C`
- whole command: `98 81 11 22 33 44 55 66 77 88 2F 67 B8 F9 A1 BD 43 76 83 3F DF 9F 6C` → `S0 · Switch Binary Set · on`.

S2 CKDF-NetworkKeyExpand, PNK = `00 01 … 0F`:
- KeyCCM = `27 F9 0D D6 D7 46 97 CB A5 4E B1 1A 0E E8 06 17`
- PString = `AA 3B 03 5D 8F 80 2F 36 8D 64 82 F4 29 9A 2B 12 55 EE D9 34 80 5C 39 7B B7 2C 47 C6 1F F7 AC FA`
- KeyMPAN = `4A 46 B6 E0 46 C1 29 BC 72 F7 37 E5 7E 9B 57 86`

S2 SPAN, SEI = `10 11 … 1F`, REI = `E0 E1 … EF`, class key = the PNK above:
- NoncePRK = `EC D9 96 00 B5 BC B0 4A 2D AB 63 57 FE E1 BF A3`
- MEI = `D9 C2 DA 4B 6A 66 E5 BF 5D 39 8F 79 27 05 8D AB 6E 15 70 2A 4C AB E3 42 C3 A6 A0 0A F4 CB 95 10`
- nonce 1 = `22 B3 6F E3 66 F8 D6 86 67 56 22 07 77`; nonce 2 = `54 AE 06 E5 45 D6 91 D5 9E F7 79 0C 28`

S2 Message Encapsulation 1 (HomeID C0FFEE01, node 1 → node 2, seq 0x2A, SPAN extension, plaintext `25 01 FF`, nonce 1):
- AAD = `01 02 C0 FF EE 01 00 21 2A 01 12 41 10 11 12 13 14 15 16 17 18 19 1A 1B 1C 1D 1E 1F` (message length 0x0021 = 33)
- whole command (33 bytes): `9F 03 2A 01 12 41 10 11 12 13 14 15 16 17 18 19 1A 1B 1C 1D 1E 1F 85 84 47 12 69 21 6E 11 EB F5 7A` → `S2 #42 <class this key is configured as> · Switch Binary Set · on`

S2 Message Encapsulation 2 (reply, node 2 → node 1, seq 0x07, no extensions, plaintext `25 03 FF`, nonce 2 — same SPAN, other direction):
- whole command: `9F 03 07 00 84 0B 12 E4 8F 19 8C 10 B8 0A 15` → `S2 #7 · Switch Binary Report · on`
- Skipping frame 1 and trying frame 2 with nonce 1 must fail; the "try up to 5 further nonces" rule then finds nonce 2.

---

## Open questions

- **Source access.** The Z-Wave Alliance / Silicon Labs specification PDFs could not be downloaded in this session (members-portal 404 and 403 to automated clients on silabs.com). The tables were written from the spec author's knowledge of those public documents. Before relying on rarely-seen rows, check against the current specification package: Sensor Multilevel types ≥ 0x3E and the °F scales of the HVAC temperatures, Notification events above 0x12 for power management and the barrier events, Indicator property 0x0B, Z-Wave protocol commands ≥ 0x19, Z-Wave Plus icon categories, Battery v3 flag bit.
- **S2 constants.** The CKDF constants (0x55 × 15 with counters 1–4; 0x26 × 16; 0x88 × 15 with T0 = ConstantEI ‖ 0x00; 0x33 × 16), "MEI XOR PString" as CTR_DRBG seed, nonce = first 13 bytes, and the AAD layout are from memory of the S2 specification and the published S2 description; the S2 vectors in §9.3 are only self-consistent. The first real test must be against a capture from the user's own network with a known key. Also confirm that the SPAN is shared by both directions (assumed) and the size of the "missed frames" window (5 is a listener choice, not a protocol value).
  Still open: `zwave_sec.rs` implements these as written (window 5, `MISSED`); `s2_vectors`, `s2_span_followed_both_ways` and `s2_missed_frame_and_other_class` pass, which shows only self-consistency. No real capture yet.
- **S0 MAC.** The CBC-MAC starting from AES(Ka, IV) and the authentication-data layout (command byte, src, dst, length, ciphertext) need a check against a real capture.
  Still open: implemented as written; `s0_vectors` and `s0_decrypts_with_the_users_key` pass on the constructed vector only. The demo radio's S0-secured command, built the same way, decrypts through RF in `smart_home_packets` (`plugins/devices/demo/src/tests.rs`).
- **MPAN nonce** (AES-ECB of the MPAN state, then increment) is an outline only.
  Still open: not implemented; multicast S2 frames stay encrypted.
- **CRC-16 Encapsulation coverage**: assumed to include the 0x56 and 0x01 bytes; verify on a captured frame.
  Still open: `zwave_cc.rs` includes them; vectors 20 and 21 pass in `spec_vectors` (constructed only).
- **Explorer frames and R3 routed headers** are not publicly specified in the documents used; shown raw. Wake-up beam fragment layout (tag 0x55, node id, R3 HomeID hash) is low confidence and optional.
- **NIF speed bits**: the meaning of capability bits 5–3 beyond "value 2 = 40 kbit/s capable" should be confirmed on captured NIFs.
- **Thermostat Setpoint Supported Report** bitmask: old devices interpret the bits differently from the spec (a known interoperability issue: bit k = type k versus a compressed numbering); show raw bits alongside names.
  **Resolved:** the Supported Report puts the raw bytes in `bits` next to the decoded `types` (`setpoint` in `zwave_cc.rs`). Which numbering a given old device uses still needs a capture.
- **Z-Wave Long Range** (2-byte node ids in S2 AAD, separate LR keys) is out of scope until the LR PHY exists.

## Sources

Titles/URLs only; facts restated in this spec's own words.
- ITU-T G.9959 (01/2015), Short range narrow-band digital radiocommunication transceivers – PHY, MAC, SAR and LLC layer specifications. https://www.itu.int/rec/T-REC-G.9959-201501-I
- Z-Wave Alliance, Z-Wave Specification package (Application Command Class Specification; Management Command Class Specification; Transport-Encapsulation Command Class Specification, which contains Security 2, Supervision, Transport Service, CRC-16, Multi Channel, Multi Command; Network-Protocol Command Class Specification; Device Class / Z-Wave Plus Device and Role Type specifications). https://z-wavealliance.org/z-wave-specifications/ and https://www.silabs.com/wireless/z-wave/specification
- Silicon Labs / Sigma Designs, Security 2 Command Class (white paper SP02508, public version). https://www.silabs.com/documents/public/white-papers/SP02508-Sigma-Designs-Security2-Command-Class_v2_Commercial_in_Confidence_Removed.pdf
- B. Fouladi, S. Ghanoun, "Security Evaluation of the Z-Wave Wireless Protocol", Black Hat USA 2013 (public description of S0 key derivation, OFB and CBC-MAC).
- NIST FIPS 197 (AES); NIST SP 800-38B and RFC 4493 (AES-CMAC); NIST SP 800-38C (CCM); NIST SP 800-90A Rev. 1 (CTR_DRBG).
- CRC check value 0xE5CC: CRC catalogue entry CRC-16/AUG-CCITT (poly 0x1021, init 0x1D0F).
- Existing project documents: `docs/specs/packets.md`, `plugins/channels/packets/src/zwave.rs` (what is already decoded).
