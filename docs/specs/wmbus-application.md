# Spec: Wireless M-Bus above the link layer (ELL, AFL, transport layer, decryption, data records)

- **Spec author:** a spec author (clean room), from public documents only. No wM-Bus implementation was read: wmbusmeters (GPL) and every other decoder were not opened. The implementer reads this file only. The existing link-layer receiver in `plugins/channels/packets/src/wmbus.rs`, described in `docs/specs/packets.md` under "Wireless M-Bus", stays as it is. This spec starts at the first byte after the link-layer A field (the CI field), on a frame whose CRCs have already been checked and removed.
- **Sources** (add one row per source to `KNOWLEDGE.md` § Provenance):
  1. *Open Metering System Specification Vol. 2 – Primary Communication*, Issue 5.0.1 (2023-12), OMS Group. https://oms-group.org/wp-content/uploads/2024/10/OMS-Spec_Vol2_Primary_v501_01.pdf. Used: clause 2.2 Table 1 (CI fields), 2.3 Tables 2–4 (device types), 3.1 (addresses, Table 5), 4.3.3 Table 10 (accessibility), 5.2.2.2 (ELL, Table 14 CC field), 5.2.4 Tables 15/16 (C fields), 6 (AFL), 7.2 (TPL, access number, status byte Table 17, configuration field Tables 18–27), 8.8 Table 40 (application errors), 9.2.5 (key derivation), 9.3 (security modes 0/5/7/10/13, CMAC).
  2. *OMS Vol. 2 Annex N – Examples*, Release E (2023-12). https://oms-group.org/wp-content/uploads/2024/10/Open-Metering-System-Specification_Annex-N.pdf. Used: N.2.1 (mode 5), N.2.3 (mode 7 + AFL + ELL), N.3 (fragmented AFL), N.6.3 (mode 5, partly encrypted, long header behind an RF adapter). The key, frame and plaintext of each are reproduced in §7 and were re-computed here.
  3. *OMS Vol. 2 Annex B – Data point list / VIB types*, Release G (2023-12). https://oms-group.org/wp-content/uploads/2024/05/OMS-Spec_Vol2_AnnexB_G461.pdf. Used: the B.3.2 VIB-type list (VIF/VIFE codes newer than the M-Bus Usergroup tables, such as FD 74, FD 71, FB 2C and the FC xx combinable codes) and the B.2.1 legend (storage-number meaning, plain-text example, data types).
  4. M-Bus Usergroup documentation, chapters "6 – Application Layer" and "8 – Appendix" (late-1990s M-Bus specification, published for information). https://m-bus.com/documentation-wired/06-application-layer and https://m-bus.com/documentation-wired/08-appendix. Used: DIF/DIFE/VIF/VIFE structure, data-field codes, variable length (LVAR), special DIFs, primary VIF table, FD and FB tables, combinable VIFE table, record error codes, data types A/B/C/F/G/H, status byte bits, example records.
  5. Compass Security, *Wireless M-Bus Security* white paper v1.01 (Black Hat USA 2013). https://media.blackhat.com/us-13/US-13-Brunschwiler-Energy-Fraud-and-Orchestrated-Blackouts-Issues-with-Wireless-Metering-Protocols-WP.pdf. Used: §4.2.7 (layout of ELL CI 0x8D, session number, AES-CTR IV) and §4.3.1.1 (list of the older security modes 0–7).
  6. Tables of contents of EN 13757-7:2018/2025 and EN 13757-4:2019 as shown in the iTeh / DIN catalogue previews (https://standards.iteh.ai/catalog/standards/cen/9890c888-8fca-4b0c-86bd-82f092957e7a/en-13757-7-2025 , https://standards.iteh.ai/catalog/standards/sist/723cd668-e6dd-4d92-a0a3-07f7892ba6b3/sist-en-13757-4-2019). Used only for names: security mode 8 = AES-CTR-128, mode 9 = AES-GCM-128; ELL CI 0x8D has a Session Number field, AES-128 counter mode and a PayloadCRC.
  7. RFC 4493 (AES-CMAC), FIPS 197 (AES), NIST SP 800-38A (CBC and CTR modes): the generic algorithms.
- **Checks:** every published vector in §7 was recomputed with Python `cryptography` (AES-CBC, AES-CTR, AES-CMAC) and the CRC-16 0x3D65 from `packets.md`. Plaintexts, derived keys, MAC and block CRCs all match the published bytes. The vectors marked *constructed* were made with the same code. A constructed vector can only show that an implementation agrees with this spec; it cannot show that the spec is right.
- **Not taken from any source:** where a fact comes from memory of EN 13757-3/-4/-7 rather than from a document above, it says "(unverified)". Treat those as best guesses. Each one is repeated under Open questions.

## Implementation status
- **Implemented in:** `plugins/channels/packets/src/wmbus/app.rs` (layer walk §1–§3, security modes §4, summaries §6, names §8), `wmbus/records.rs` (records §5), `wmbus/crypto.rs` (AES-CBC, AES-CTR, AES-CMAC), `plugins/channels/packets/src/wmbus.rs` (key settings, link layer). Key entry is the app's Decryption keys tab (`crates/sdr-app/src/ui/keys.rs`). The CRC-16 0x3D65 (PayloadCRC, block CRCs) is `crc16` in `wmbus.rs`, a wrapper around the shared `crates/sdr-dsp/src/crc.rs` `crc16`.
- **Done:** §1 layer order with meter vs. sender address; §2 CI table, ELL 0x8C–0x8F, AFL (fragments are named, not reassembled); §3 TPL headers, status, CF for modes 0/4/5/7; §4 modes 5 and 7 (with the AFL MAC check), optional mode 4, ELL AES-CTR (CC with R cleared, then also H), the §4.5 names and the §4.6 outcomes; §5 all codings, VIF/VIFE tables, plain-text and manufacturer VIFs, walker rules, error CIs; §6 summaries; §8; §9 key handling (masked keys, strict 32-hex input, key only for its own meter, secrets in FD 0x12–0x16/0x19 hidden).
- **Not implemented:** modes 1–3, 6, 8–31 beyond naming them (as §4.5 says); the §3.4 CF extras of modes 10 and 13 are not read; mode 7 with a KDF other than 01 is named "not supported".
- **Tests:** `oms_mode5`, `oms_mode7`, `oms_mode5_partly_encrypted_via_adapter` (§7.1–§7.3), `constructed_heat_meter` (§7.4), `constructed_ell_ctr` (§7.5), `owners_water_meter_without_key`, `random_frames_do_not_panic`, `headers_and_names` (§7.7, §8) in `wmbus/app.rs`; `spec_records` (§7.6), `bad_records_stop_the_walk` (§5.8) in `wmbus/records.rs`; `cmac_rfc4493`, `cbc_and_ctr_round_trip` in `wmbus/crypto.rs`; `key_settings`, `check_values` in `wmbus.rs`.
- **Deviations from this spec:** none known. A decrypted frame keeps the bytes as received (`encrypted_data`) next to the plaintext (`data`) in its event; the summary still holds no ciphertext.
- **`shortcut:` limits in the code (`wmbus/app.rs`):**
  - 0x8F's receiver address is read like 0x8E's (unverified layout, §2.1).
  - The PayloadCRC is assumed present when SN.ENC = 0 (unverified).

## 0. Scope and what changes

Today `wmbus.rs` stops at "encrypted" and only shows storage-0 instantaneous records for a few VIFs. This spec adds:
All four points below are now implemented (see Implementation status); the sentence above describes the code before this spec.
1. A full walk through the layers between the link layer and the data: ELL, AFL and TPL (§1–§3).
2. Decryption with a key the user has entered for one of their own meters (§4, §9): security mode 5, mode 7 and ELL AES-CTR. Mode 4 is optional; the other modes are recognised and named only.
3. Complete record decoding (§5) and human summaries (§6).
4. Corrections to the current code: device type 0x31 is "Communication controller", not "Radio converter" (radio converters are 0x36/0x37). The 0x8D shortcut ("always encrypted") is replaced by reading the session number (§2.1).

## 1. Order of layers in a received frame

After the link-layer header (L, C, M, A: already decoded) there is a chain of layers. Each layer starts with a CI byte that says what follows:

```
DLL | [ELL: CI 8C/8D/8E/8F …] | [AFL: CI 90 …] | TPL: CI 7A/72/78/… header | application data (records)
```

Rules:
- Read the CI. If it belongs to a lower layer (ELL 0x8C–0x8F, AFL 0x90), parse that layer, then read the next CI after it. Otherwise it is the TPL/application CI, and the walk ends there.
- When an ELL with encryption (0x8D/0x8F, ENC ≠ 0) is present, everything after the ELL header is ciphertext. Only after decryption (§4.4) can the next CI be read. Without a key, stop and report "encrypted (link layer)".
- The device that sent the frame is identified by the DLL M and A fields (the *link-layer address*). The *meter* is the device whose data this is. It is the TPL address when a long TPL header (CI 0x72 and other "long" CIs) is present, and the DLL address otherwise (OMS Vol. 2 Table 5: an external RF adapter sends with its own DLL address and carries the meter's address in the long header). Show both when they differ ("QDS 55667788 via QDS 11223344").

### 1.1 C field (message type), OMS Tables 15/16
| C | Name | Meaning |
|---|---|---|
| 0x44 | SND-NR | Periodic data from the meter, no reply expected (by far the most common) |
| 0x46 | SND-IR | Installation request (sent when the installer presses the button) |
| 0x47 | ACC-NR | No data: an empty transmission, or an access opportunity |
| 0x48 | ACC-DMD | Access demand (alarm) |
| 0x00/0x10/0x20/0x30 | ACK | Acknowledge (from the meter) |
| 0x01/0x11/0x21/0x31 | NACK | Negative acknowledge |
| 0x08/0x18/0x28/0x38 | RSP-UD | Response with user data |
| 0x40 | SND-NKE | Link reset (gateway) |
| 0x43 | SND-UD2 | Command with response (gateway) |
| 0x53/0x73 | SND-UD | Command (gateway) |
| 0x5A/0x7A | REQ-UD1 | Alarm request (gateway) |
| 0x5B/0x7B | REQ-UD2 | Data request (gateway) |
| 0x06 | CNF-IR | Installation confirmed (gateway) |
Any other value: show it as hex.

## 2. CI field table

"TPL" is the header type that follows the CI: none, short (4 bytes + mode extras) or long (12 bytes + mode extras). Directions are from the meter's point of view (up = meter → collector). Sources: OMS Vol. 2 Table 1; 0x78, 0x73, 0x8D, 0x8F and 0xA0–0xB7 come from EN 13757 as described in sources 4–6.

| CI | Name shown | Direction | TPL header | Notes |
|---|---|---|---|---|
| 0x50, 0x53, 0x57 | Application reset / select | down | none / long / short | |
| 0x51 | Command (M-Bus) | down | none | |
| 0x52 | Selection of device | down | none | |
| 0x54, 0x55, 0x56 | Request of selected application | down | none / long / short | |
| 0x5A | Command (M-Bus) | down | short | |
| 0x5B | Command (M-Bus) | down | long | |
| 0x5F | Security management (TLS handshake) command | down | long | |
| 0x60, 0x61 | Command (DLMS) | down | long / short | |
| 0x62 | Time sync | down | short | |
| 0x64, 0x65 | Command (SML) | down | long / short | |
| 0x66, 0x67, 0x68 | Response of selected application | up | none / short / long | |
| 0x6C, 0x6D | Time sync | down | long | |
| 0x6E, 0x6F, 0x70 | Application error | up | short / long / none | Payload: one error code byte (§5.9) |
| 0x71 | Alarm | up | none | Payload: alarm status, show hex |
| **0x72** | **Response (M-Bus), long header** | up | **long** | Records follow |
| 0x73 | Fixed data structure response (legacy wired) | up | none | Show raw; very rare on radio |
| 0x74, 0x75 | Alarm | up | short / long | |
| **0x78** | **Response (M-Bus), no header** | up | **none** | Records follow, never encrypted |
| **0x7A** | **Response (M-Bus), short header** | up | **short** | Records follow |
| 0x7C, 0x7D | Response (DLMS) | up | long / short | Show raw (DLMS not decoded) |
| 0x7E, 0x7F | Response (SML) | up | long / short | Show raw (SML not decoded) |
| 0x80 | Pure transport layer | down | long | No application data |
| 0x82, 0x92 | Network management | down | long / short | |
| 0x87, 0x88 | Network management | up | long / short | |
| 0x8A, 0x8B | Pure transport layer | up | short / long | No application data, header only |
| **0x8C** | ELL I (short extended link layer) | both | — | 2 bytes, then the next CI (§2.1) |
| **0x8D** | ELL II (with session number and encryption) | both | — | 8 bytes (§2.1) |
| **0x8E** | ELL III (long, receiver address) | both | — | 10 bytes, then the next CI |
| 0x8F | ELL IV (long + session number) | both | — | 16 bytes (unverified, §2.1) |
| **0x90** | AFL (authentication and fragmentation layer) | both | — | Variable length (§2.2), then the next CI |
| 0x93 | Pure transport layer | down | short | |
| 0x9E, 0x9F | Security management (TLS handshake) response | up | short / long | |
| 0xA0–0xB7 | Manufacturer specific | — | unknown | Show "manufacturer-specific CI 0xNN" and the rest as raw hex (unverified range) |
| 0xB8, 0xBB, 0xBD, 0xBE, 0xBF | Set baud rate 300/2400/9600/19200/38400 | down | none | Wired only |
| 0xC0 | Image transfer command | down | long | |
| 0xC1, 0xC2 | Image transfer response | up | short / long | |
| 0xC3, 0xC6 | Security information transport command | down | long / short | |
| 0xC4, 0xC5 | Security information transport response | up | short / long | |
| 0xC7 | Image transfer command | down | short | |
| 0xCF | M-Bus adaptation layer (prEN 13757-8) | both | — | Show raw |
| other | "CI 0xNN" | | | Stop; show the rest as raw hex |

Only CIs whose TPL is short or long have the access number, status and configuration fields of §3. Records (§5) follow CIs 0x72, 0x78 and 0x7A. The short/long TPL of the other up-link CIs (0x67/0x68, 0x6E/0x6F, 0x74/0x75, 0x8A/0x8B, 0xC1/0xC2, 0xC4/0xC5, 0x9E/0x9F) is decoded the same way. After it, show the payload as raw hex, or as an error code for 0x6E/0x6F.

### 2.1 Extended link layer (ELL)
All fields are in transmit order; multi-byte numbers are little endian.

| CI | Bytes after the CI |
|---|---|
| 0x8C | CC (1), ACC (1) |
| 0x8E | CC (1), ACC (1), receiver M (2), receiver ID (4, BCD LE), receiver version (1), receiver device type (1) |
| 0x8D | CC (1), ACC (1), SN (4), PayloadCRC (2) — the PayloadCRC and everything after it are encrypted when SN.ENC ≠ 0 |
| 0x8F | CC (1), ACC (1), receiver M (2), receiver A (6), SN (4), PayloadCRC (2) (unverified: 0x8D's fields after 0x8E's) |

CC, the communication control field (OMS Table 14):
| Bit | 7 | 6 | 5 | 4 | 3 | 2 | 1 | 0 |
|---|---|---|---|---|---|---|---|---|
| | B bidirectional | D response delay | S synchronous | H hop counter (repeated) | P priority (0) | A accessibility | R repeated access | reserved (0) |

When both the CC and a mode-0/5 configuration field exist, the CC's B, A, S, R and H bits apply and the configuration field's copies are ignored (OMS 5.2.2.2.3). B and A together give accessibility (OMS Table 10): 00 no access (unidirectional); 01 bidirectional, but no window after this transmission; 10 short window right after this transmission; 11 open until the next transmission.

ACC (ELL access number): an 8-bit counter that goes up by one with each synchronous transmission. It is not the TPL access number, and decryption never uses it (§4.2).

SN, the session number: 4 bytes, read as a little-endian u32 (bit positions are from source 5's figure, which draws Enc | Time | Session from left to right; whether that drawing is MSB first is unverified):
| Bits | 31–29 | 28–4 | 3–0 |
|---|---|---|---|
| Field | ENC: 0 = not encrypted, 1 = AES-128-CTR, others reserved | Time: the meter's minute counter | Session: session within that minute (0–15) |

PayloadCRC: the CRC-16 of `packets.md` (poly 0x3D65, init 0, inverted) over every byte after the PayloadCRC, to the end of the frame (block CRCs already removed). It is computed on the plaintext. Byte order is unverified: accept it if either byte order matches. It is how a CTR decryption is checked (§4.4).

Display: "ELL: bidirectional, short access window, synchronous, ACC 117" and so on; for 0x8D/0x8F also "session 3 at minute 123456, AES-CTR".

### 2.2 Authentication and fragmentation layer (AFL, CI 0x90)
Source: OMS Vol. 2 clause 6, and the field values in Annex N.2.3 and N.3. Bit positions marked "(unverified)" do not appear in those examples.

```
90 | AFLL (1) | FCL (2, LE) | [MCL (1)] | [KI (2)] | [MCR (4, LE)] | [ML (2, LE)] | [MAC (8/12/16)]
```
- AFLL is the number of AFL bytes after AFLL. Always skip the AFL by AFLL; the next CI is at `index_of(AFLL) + 1 + AFLL`.
- FCL (fragmentation control), bits: 15 reserved; 14 MF, more fragments follow; 13 MCLP, MCL present; 12 MLP, ML present; 11 MCRP, MCR present; 10 MACP, MAC present; 9 KIP, KI present (unverified); 8 reserved; 7–0 FID, fragment id. Annex N: 0x2C00 = MCL + MCR + MAC; 0x7801 = more fragments, MCL + ML + MCR, fragment 1; 0x0403 = MAC only, fragment 3.
- MCL (message control), bits: 7 reserved; 6 MLMP, ML included in the MAC; 5 MCMP, MCR included in the MAC; 4 KIMP, KI included in the MAC (unverified); 3–0 AT, authentication type: 5 = AES-CMAC-128 truncated to 8 bytes, 6 = 12 bytes, 7 = 16 bytes (OMS 6.2.1); 0 = none. Annex N: 0x25 and 0x65.
- KI: 2 bytes of key information (key version and key id); only skipped here (layout unverified).
- MCR: the message counter, 32 bits. Key derivation for mode 7 needs it (§4.3).
- ML: total message length of a fragmented message.
- MAC: the first 8 (or 12/16) bytes of the CMAC, sent **most significant byte first** (OMS 9.3.3.1).
- Field order: the examples show MCL before MCR, MCR before ML, and MCR before MAC. In OMS, ML (first fragment only) and MAC (last fragment only) never appear in the same datagram, so their relative order does not matter here.
- Fragmented messages (MF = 1, or FID > 1 with no TPL): do not reassemble (only bidirectional sessions use them). Show "fragment N (more follow)" and raw hex.

## 3. Transport layer (TPL) headers

### 3.1 Layouts
| Header | Bytes after the CI |
|---|---|
| none | — (records start at once) |
| short | ACC (1), STS (1), CF (2, LE), then the mode-specific extras of §3.4 |
| long | ID (4, BCD LE), M (2, LE), VER (1), TYPE (1), ACC (1), STS (1), CF (2, LE), then the mode extras |

The long header's ID/M/VER/TYPE is the meter's address. Decode it like the DLL address (§8).

### 3.2 Access number (ACC)
An 8-bit counter, random at power-up, that goes up by one with each synchronous transmission. Asynchronous transmissions repeat the last value (OMS 7.2.2.1). A repeated ACC from the same meter is a repeat of an earlier message, so the UI may fold it. Mode 5 decryption uses the TPL ACC (§4.2).

### 3.3 Status byte (STS), meter to collector
| Bits | Meaning |
|---|---|
| 1–0 | Application status: 00 no error, 01 application busy, 10 any application error, 11 abnormal condition / alarm |
| 2 | Power low (battery). OMS recommends setting it 15 months before the expected end of life |
| 3 | Permanent error |
| 4 | Temporary error |
| 7–5 | Manufacturer specific (show as "mfr bits 0bxyz" when non-zero) |
Sources: OMS Table 17; M-Bus documentation Fig. 16 and Fig. 27. Show only the flags that are set: "battery low", "permanent error", "temporary error", "alarm", "application error", "busy". All zero shows nothing.

### 3.4 Configuration field (CF), 16 bits sent low byte first
Bits 12–8 always hold the **security mode** (OMS Table 18). Every other bit depends on the mode:

**Mode 0 (none) and mode 5** (OMS Table 19):
| 15 | 14 | 13 | 12–8 | 7–4 | 3–2 | 1 | 0 |
|---|---|---|---|---|---|---|---|
| B bidirectional | A accessibility | S synchronous | mode | N: number of encrypted 16-byte blocks | CC content of message | R repeated access | H hop counter |
- N = 0: nothing encrypted. N = 1…14: the first N × 16 bytes after the CF are encrypted, and any bytes after them are plain records. N = 15: everything after the CF is encrypted, with no plain tail.
- Mode 5 has no extras: the encrypted data begins right after the CF, and its first two plaintext bytes are 2F 2F (decryption check).
- Example from Annex N.2.1: CF bytes `20 25` → 0x2520 → S = 1, mode 5, N = 2.

**Mode 7** (OMS Tables 20/21):
| 15–14 | 13 | 12–8 | 7–4 | 3 | 2–0 |
|---|---|---|---|---|---|
| CC content of message | reserved (counter size, 0) | mode = 7 | N: encrypted 16-byte blocks (same rules as mode 5) | P padding | III content index |
- Extra: CFE (1 byte) follows the CF: bits 7–6 = 0; 5–4 = KDF selection (01 = the OMS KDF of §4.3); 3–0 = KeyID (0 = the master key, which is the key a utility gives the owner).
- Encrypted data starts right after the CFE; its plaintext starts with 2F 2F.
- Example (Annex N.2.3): `20 07 10` → N = 2, mode 7, CFE: KDF 01, KeyID 0.

**Mode 10** (AES-CCM; OMS Tables 22/23), outline only:
| 15–14 | 13 | 12–8 | 7–0 |
|---|---|---|---|
| CC | Z = 1: the TPL carries a 4-byte message counter | mode = 10 | N: number of encrypted **bytes** (0xFF = all) |
- Extras: CFE (2 bytes, LE). Bits 15–14 reserved; 13–10 IIII content index; 9–8 O (01 = 8-byte tag at the end of the message); 7 reserved; 6 V (a KeyVersion byte is present); 5–4 D (01 = OMS KDF); 3–0 KeyID. Then the message counter (4), then KeyVersion (1) if V = 1. The 8-byte tag is the last 8 bytes of the message.

**Mode 13** (TLS; OMS Tables 24/25): bits 15–14 CC, 13 reserved, 12–8 mode = 13, 7–0 N = number of bytes covered by TLS. Extras: CFE (1 byte), bits 3–0 = protocol type. No 2F 2F check.

**Content of message (CC bits)**: 00 = standard data message; 01 = additional data message (OMS 7.2.4.7). Show other values as numbers. **Content index** (when CC = 00, OMS Table 26): 0 legacy; 1 data for mobile readout; 2 data for fixed-network readout; 3 consumer information; 4–7 manufacturer specific.

**Other mode values** (bits 12–8): see §4.5. For a mode whose extra-field length is unknown here (1–4, 6, 8, 9, 11, 12, 14–31), stop after the CF and show the rest as "encrypted, mode N".

## 4. Security modes and decryption

### 4.1 Keys and which meter they belong to
- Each user-entered key belongs to one meter identity: the 3-letter manufacturer code plus the 8-digit ID, as shown in the UI ("ABC 20261213"). The *meter* address of §1 is the one that counts (TPL long header if present, else DLL).
- A key is 16 bytes, entered as 32 hex digits. Ignore spaces, `:` and `-`, and reject any other length. Utilities call it the "AES key", "individual key", "MK" or "master key". In OMS mode 7 it is the master key MK, KeyID 0.
- Look up the key only by the frame's own meter identity. Never try one meter's key on another meter, never try keys from a list, never guess.

### 4.2 Mode 5: AES-128-CBC with a persistent key (OMS 9.3.5)
- Key: the user's key as it is.
- IV (16 bytes) = M (2 bytes, as transmitted) ‖ ID (4 bytes, as transmitted, i.e. BCD least significant byte first) ‖ VER (1) ‖ TYPE (1) ‖ ACC × 8.
  - M/ID/VER/TYPE are the **meter's** address: from the long TPL header when the CI is 0x72 (verified with Annex N.6.3, where the DLL holds the RF adapter's address and the IV uses the meter's), otherwise from the DLL.
  - ACC is the **TPL** access number, even when an ELL with its own ACC is present (OMS 9.3.5; Annex N.6.3 has ELL ACC 0x75 and TPL ACC 0x00, and the IV uses 0x00).
- Ciphertext: N × 16 bytes starting right after the CF (N from the CF; N = 15 → all remaining bytes, which must be a multiple of 16). Fewer bytes than that in the frame → "truncated encrypted data".
- Decrypt with AES-128-CBC and no padding removal. Plaintext bytes 0–1 must be 2F 2F; otherwise report "key does not fit this meter (decryption check failed)" and show no records.
- Records = plaintext from byte 2 on (trailing 2F bytes are idle fillers that the record walker skips), then any plain bytes after the ciphertext. Parse them as one continuous record stream.
- Optional **mode 4** (AES-CBC with zero IV, legacy, unverified as still in use): the same steps with IV = 16 zero bytes. Cheap to support; not required.

### 4.3 Mode 7: AES-128-CBC with an ephemeral key (OMS 9.2.5, 9.3.6)
Needs: the user's key (MK), the meter ID, and the message counter from the AFL. Mode 7 always comes with an AFL, which carries MCR.
1. C = AFL.MCR, 4 bytes as transmitted (LSB first). Missing → "mode 7 without message counter, cannot decrypt".
2. ID = the meter's 4-byte identification number as transmitted (LSB first): the long-header ID if present, else the DLL ID. Annex N.2.4 confirms that a meter behind an RF adapter derives its keys from its own ID.
3. Kenc = AES-CMAC(MK, 0x00 ‖ C ‖ ID ‖ 07 07 07 07 07 07 07). The CMAC input is exactly 16 bytes.
   Kmac = AES-CMAC(MK, 0x01 ‖ C ‖ ID ‖ 07×7). Gateway-direction keys use 0x10 and 0x11 and are not needed for receiving meters.
4. Optional check before decrypting (recommended): MAC = first 8 bytes of AES-CMAC(Kmac, MCL ‖ MCR(4) ‖ [ML(2) if MCL.MLMP] ‖ every byte from the CI after the AFL to the end of the message). Compare with AFL.MAC, which is sent most significant byte first. A mismatch means "key does not fit this meter (MAC check failed)". (Including KI when MCL.KIMP = 1 is unverified; OMS meters do not set it.)
5. Ciphertext: N × 16 bytes right after the CFE. Decrypt with AES-128-CBC, key Kenc, **IV = 16 zero bytes**. Plaintext bytes 0–1 must be 2F 2F. Records as in mode 5.
6. KeyID ≠ 0 in the CFE: the frame uses some other key (for example a consumer-information key). Try the user's key anyway; if the check fails, say "uses key id N".

### 4.4 ELL encryption (CI 0x8D / 0x8F with SN.ENC = 1): AES-128-CTR
Source: the Compass white paper, §4.2.7. The details below the first bullet are unverified (see Open questions).
- Counter block (16 bytes) = M (2) ‖ A (6: ID 4, VER, TYPE) ‖ CC (1) ‖ SN (4) ‖ FN (2) ‖ BC (1).
  - M and A: the **DLL** (link-layer) address of the sender.
  - CC with bit 1 (R) cleared. The source says the "R bit" of CC is set to 0. If the PayloadCRC check fails, also try with bit 4 (H) cleared.
  - SN: the 4 bytes as transmitted.
  - FN, the frame number: 00 00 for spontaneous meter messages (SND-NR), as transmitted LE (unverified).
  - BC, the block counter: 0 for the first 16-byte block, +1 per block. That is plain big-endian 128-bit counter increment of the last byte, as in standard CTR mode.
- Ciphertext = every byte after the SN (PayloadCRC + payload) to the end of the frame. XOR with AES(key, counter block). The last block may be partial.
- Check: the first two plaintext bytes are the PayloadCRC of the rest (§2.1). On a mismatch, report "key does not fit this meter (link-layer CRC check failed)".
- Then read the next CI from plaintext byte 2 on and continue the walk (§1). The TPL inside may itself use mode 0, or mode 5 with the same key (unverified whether that happens).
- Which key? The meter's key, looked up by the DLL identity (for the ELL) and by the meter identity (for any TPL encryption inside).

### 4.5 All security modes (bits 12–8 of the CF)
| Mode | Meaning | What RustSDR does |
|---|---|---|
| 0 | None | Decode records |
| 1 | Reserved / manufacturer specific (unverified) | "encrypted, mode 1" |
| 2, 3 | DES-CBC, zero / non-zero IV (deprecated) | "encrypted, mode 2/3 (DES)" |
| 4 | AES-128-CBC, zero IV | Optional, §4.2 |
| 5 | AES-128-CBC, IV from address + ACC, persistent key | **Decrypt** (§4.2) |
| 6 | Reserved | name only |
| 7 | AES-128-CBC, zero IV, ephemeral key from CMAC KDF (OMS) | **Decrypt** (§4.3) |
| 8 | AES-128-CTR (EN 13757-7) | "encrypted, mode 8 (AES-CTR), not supported" |
| 9 | AES-128-GCM (EN 13757-7) | "encrypted, mode 9 (AES-GCM), not supported" |
| 10 | AES-128-CCM, ephemeral key (OMS) | "encrypted, mode 10 (AES-CCM), not supported". Layout outlined in §3.4; nonce construction not in these sources |
| 11, 12 | Reserved | name only |
| 13 | TLS (asymmetric, OMS Annex F) | "TLS-encrypted, mode 13". A passive receiver cannot decrypt it |
| 14, 15 | Reserved | name only |
| 16–31 | Manufacturer specific (unverified) | "manufacturer-specific encryption, mode N" |

### 4.6 Outcomes to show
| Situation | Summary text |
|---|---|
| Encrypted, no key entered for this meter | `encrypted (mode 5) · add key` |
| Key entered, check passed | `decrypted` (then records) |
| Key entered, check failed | `key does not fit` (no records; keep the raw ciphertext out of the summary) |
| Mode not supported | `encrypted (mode N, not supported)` |
| Partly encrypted, no key | `partly encrypted` + records from the plain tail |

## 5. Application data: records (EN 13757-3 coding)

A record is: DIF, 0–10 DIFE, VIF, 0–10 VIFE, then the data. Bit 7 of each DIF/DIFE/VIF/VIFE byte means "another extension byte follows". All multi-byte data is least significant byte first. (The CI 0x72/0x7A/0x78 "mode 1" byte order is the only one used on radio. The legacy wired "mode 2" CIs 0x76/0x77 are out of scope.)

### 5.1 DIF and DIFE
DIF: bit 7 = a DIFE follows; bit 6 = storage-number LSB; bits 5–4 = function; bits 3–0 = data field.
| Function | Meaning | Label |
|---|---|---|
| 00 | Instantaneous value | (none) |
| 01 | Maximum value | "max" |
| 10 | Minimum value | "min" |
| 11 | Value during error state | "during error" |

DIFE k (k = 1…10): bit 7 = another DIFE follows; bit 6 = subunit bit; bits 5–4 = tariff bits; bits 3–0 = storage bits.
- storage = DIF bit 6 | DIFE1[3:0] << 1 | DIFE2[3:0] << 5 | … (4 more bits per DIFE)
- tariff = DIFE1[5:4] | DIFE2[5:4] << 2 | …
- subunit = DIFE1[6] | DIFE2[6] << 1 | …
- A trailing DIFE equal to 0x00 is a "final DIFE", which OMS uses to mark a recent value. It adds nothing.
- Example: `DA 02` → storage = 1 | 2 << 1 = 5, function max; `8B 60` → subunit 1, tariff 2, storage 0.
- Meaning of the storage number (OMS Annex B legend): 0 = current value; 1 = due-date (billing-date) value or next due date; 3…31 = sporadic events; 8…199 = periodic history values (e.g. month ends). Anything else: "storage N".

Special DIFs (data field 1111):
| DIF | Meaning |
|---|---|
| 0x0F | Manufacturer-specific data follows to the end of the message. Show the rest as raw hex and stop |
| 0x1F | The same, plus "more records follow in the next message" |
| 0x2F | Idle filler: skip this one byte |
| 0x3F–0x6F | Reserved: stop and show the rest as raw |
| 0x7F | Global readout request (only in commands): stop |

### 5.2 Data field codings (DIF bits 3–0)
| Code | Length | Type |
|---|---|---|
| 0x0 | 0 | No data |
| 0x1 | 1 | Integer, 8 bit |
| 0x2 | 2 | Integer, 16 bit |
| 0x3 | 3 | Integer, 24 bit |
| 0x4 | 4 | Integer, 32 bit |
| 0x5 | 4 | IEEE 754 single (type H), LE |
| 0x6 | 6 | Integer, 48 bit |
| 0x7 | 8 | Integer, 64 bit |
| 0x8 | 0 | Selection for readout (commands only): no data |
| 0x9 | 1 | BCD, 2 digits |
| 0xA | 2 | BCD, 4 digits |
| 0xB | 3 | BCD, 6 digits |
| 0xC | 4 | BCD, 8 digits |
| 0xD | variable | LVAR byte + data (below) |
| 0xE | 6 | BCD, 12 digits |
| 0xF | — | Special function (§5.1) |

- **Integer** (type B): two's-complement signed by default. Some VIFs carry bit fields (error flags, digital in/out, status, any FD record whose name says "binary"); show those as hex, never as signed numbers.
- **BCD** (type A): each byte holds two digits, high nibble = higher digit; bytes LSB first (`56 34 12 00` = 00123456). The M-Bus Usergroup documentation reserves nibbles A–F for overflow and error marks. If the most significant nibble is F, show the value as negative, using the remaining digits as the magnitude (unverified: the Usergroup document instead suggests tens complement). Any other non-decimal nibble → show "invalid BCD" and the raw hex.
- **Variable length** (0xD): the first data byte is LVAR.
  | LVAR | Data that follows |
  |---|---|
  | 0x00–0xBF | ASCII text, LVAR characters, **sent last character first** (reverse the bytes to display) |
  | 0xC0–0xCF | Positive BCD, (LVAR − 0xC0) × 2 digits |
  | 0xD0–0xDF | Negative BCD, (LVAR − 0xD0) × 2 digits |
  | 0xE0–0xEF | Binary, LVAR − 0xE0 bytes (LE) |
  | 0xF0–0xFA | Floating point, LVAR − 0xF0 bytes (format undefined: show hex) |
  | 0xFB–0xFF | Reserved: stop |
- **Date/time types**, selected by the VIF (§5.3) plus the data length:
  - **Type G** (2 bytes, date): bits 0–4 day, 5–7 year bits 0–2, 8–11 month, 12–15 year bits 3–6. Year (0–99) → 2000 + y if y < 81, else 1900 + y. Day 0, month 0, month > 12, or all bits 1 → "date not set".
  - **Type F** (4 bytes, date and time): byte 0 bits 0–5 minute, bit 6 reserved, bit 7 IV = time invalid; byte 1 bits 0–4 hour, bits 5–6 hundred-year, bit 7 SU = summer time; byte 2 bits 0–4 day, bits 5–7 year bits 0–2; byte 3 bits 0–3 month, bits 4–7 year bits 3–6. Year = 1900 + 100 × hundred-year + y when hundred-year ≠ 0, else the type G rule. Check: `32 37 1F 15` = 2008-05-31 23:50 (Annex N). IV set → show "(invalid)". SU set → append "summer time".
  - **Type J** (3 bytes, time of day, with VIF 0x6D): byte 0 seconds (bits 0–5), byte 1 minutes (bits 0–5), byte 2 hours (bits 0–4) (unverified).
  - **Type I** (6 bytes, with VIF 0x6D, "year down to second"): byte 0 bits 0–5 seconds, then bytes 1–4 laid out like type F bytes 0–3 (unverified; byte 5 holds the week number etc.). Until checked against a real meter, show the type-F reading of bytes 1–4 with a "?" and the raw bytes.

### 5.3 Primary VIF table (bit 7 masked off)
"nnn"/"nn"/"n" are the low bits of the VIF. The value shown is data × multiplier.
| VIF | Quantity | Multiplier / unit |
|---|---|---|
| 0x00–0x07 | Energy | 10^(nnn−3) Wh |
| 0x08–0x0F | Energy | 10^nnn J |
| 0x10–0x17 | Volume | 10^(nnn−6) m³ |
| 0x18–0x1F | Mass | 10^(nnn−3) kg |
| 0x20–0x23 | On time | nn: 0 seconds, 1 minutes, 2 hours, 3 days |
| 0x24–0x27 | Operating time | as on time |
| 0x28–0x2F | Power | 10^(nnn−3) W |
| 0x30–0x37 | Power | 10^nnn J/h |
| 0x38–0x3F | Volume flow | 10^(nnn−6) m³/h |
| 0x40–0x47 | Volume flow | 10^(nnn−7) m³/min |
| 0x48–0x4F | Volume flow | 10^(nnn−9) m³/s |
| 0x50–0x57 | Mass flow | 10^(nnn−3) kg/h |
| 0x58–0x5B | Flow temperature | 10^(nn−3) °C |
| 0x5C–0x5F | Return temperature | 10^(nn−3) °C |
| 0x60–0x63 | Temperature difference | 10^(nn−3) K |
| 0x64–0x67 | External temperature | 10^(nn−3) °C |
| 0x68–0x6B | Pressure | 10^(nn−3) bar |
| 0x6C | Date | type G |
| 0x6D | Date and time | type F (4 bytes), I (6 bytes), J (3 bytes) |
| 0x6E | Units for heat cost allocator | dimensionless, "units" |
| 0x6F | Reserved | show raw |
| 0x70–0x73 | Averaging duration | as on time |
| 0x74–0x77 | Actuality duration | as on time |
| 0x78 | Fabrication number | BCD or integer: show as a number; LVAR text: show text |
| 0x79 | (Enhanced) identification | BCD8: ID; 8-byte integer: ID (4, BCD) + M (2) + VER + TYPE, decoded as an address |
| 0x7A | Bus address | 1-byte integer |
| 0x7B (as 0xFB) | First extension table: the true VIF is the next byte (§5.5) | |
| 0x7C / 0xFC | Plain-text VIF (§5.7) | |
| 0x7D (as 0xFD) | Second extension table: the true VIF is the next byte (§5.4) | |
| 0x7E / 0xFE | "Any VIF" (readout selection, commands only) | stop |
| 0x7F / 0xFF | Manufacturer specific (§5.7) | raw |

Scale to show:
- Energy in Wh: display in kWh, MWh or GWh, choosing the largest unit in which the integer part is not 0. Keep as many decimals as the VIF resolution implies. Example: 4567 kWh at 1 kWh resolution → "4.567 MWh"; 12 345 Wh at 1 Wh → "12.345 kWh".
- Energy in J: the same with kJ, MJ, GJ.
- Power in W: W, kW or MW the same way.
- Volume: always m³, with decimals = −(exponent) when negative (1 l resolution → 3 decimals).
- Durations: integer with the unit word ("1 234 days").
- Everything else: the fixed unit in the table, with decimals from the exponent.

### 5.4 FD extension table (VIF 0xFD, then this byte; bit 7 masked)
Sources: M-Bus documentation 8.4.4 a), with newer meanings from OMS Annex B (marked "OMS").
| Code | Meaning | Show as |
|---|---|---|
| 0x00–0x03 | Credit, 10^(nn−3) currency units | number |
| 0x04–0x07 | Debit, 10^(nn−3) currency units | number |
| 0x08 | Access number (transmission count); OMS: unique message identification | number |
| 0x09 | Medium (as in the header) | device type name (§8) |
| 0x0A | Manufacturer (as in the header) | 3-letter code |
| 0x0B | Parameter set identification | number/hex |
| 0x0C | Model / version | number or text |
| 0x0D | Hardware version | number or text |
| 0x0E | Firmware version | number or text |
| 0x0F | Software version | number or text |
| 0x10 | Customer location; OMS: metering point id | number or text |
| 0x11 | Customer; OMS: ownership number | number or text |
| 0x12–0x15 | Access code user / operator / system operator / developer | **never show the value**: "(access code present)" |
| 0x16 | Password | **never show**: "(password present)" |
| 0x17 | Error flags (binary) | hex; with VIFE 0x1D (OMS MM03): "error flags (standard)" |
| 0x18 | Error mask | hex |
| 0x19 | Reserved (security key in some editions) | **never show** |
| 0x1A | Digital output (binary); OMS: output state | hex |
| 0x1B | Digital input (binary) | hex |
| 0x1C | Baud rate | number "baud" |
| 0x1D | Response delay time | number "bit times" |
| 0x1E | Retry | number |
| 0x1F | Reserved; OMS: disconnector control state | hex |
| 0x20 | First storage number for cyclic storage | number |
| 0x21 | Last storage number for cyclic storage | number |
| 0x22 | Size of storage block | number |
| 0x23 | OMS: descriptor for tariff and subunit | hex |
| 0x24–0x27 | Storage interval, nn = s/min/h/days | duration |
| 0x28 | Storage interval, months | duration |
| 0x29 | Storage interval, years | duration |
| 0x2A | OMS: operator-specific data | raw |
| 0x2B | Reserved | raw |
| 0x2C–0x2F | Duration since last readout, nn = s/min/h/days | duration |
| 0x30 | Start (date/time) of tariff (type G or F by length) | date |
| 0x31–0x33 | Duration of tariff, nn = 1 min, 2 h, 3 days | duration |
| 0x34–0x37 | Period of tariff, nn = s/min/h/days | duration |
| 0x38 | Period of tariff, months | duration |
| 0x39 | Period of tariff, years | duration |
| 0x3A | Dimensionless / no VIF | number |
| 0x3B | Reserved | raw |
| 0x3C–0x3D | OMS: period of nominal transmission, n = s/min | duration |
| 0x3E–0x3F | Reserved | raw |
| 0x40–0x4F | Voltage, 10^(nnnn−9) V | number "V" |
| 0x50–0x5F | Current, 10^(nnnn−12) A | number "A" |
| 0x60 | Reset counter | number |
| 0x61 | Cumulation counter | number |
| 0x62 | Control signal | hex |
| 0x63 | Day of week | number |
| 0x64 | Week number | number |
| 0x65 | Time point of day change | number |
| 0x66 | State of parameter activation | hex |
| 0x67 | Special supplier information | hex |
| 0x68–0x6B | Duration since last cumulation, pp = hours/days/months/years | duration |
| 0x6C–0x6F | Operating time battery, pp = hours/days/months/years | duration |
| 0x70 | Date and time of battery change | date |
| 0x71 | OMS: reception (RF) level | number "dBm" |
| 0x72–0x73 | Unverified (daylight saving, listening-window management) | raw |
| 0x74 | OMS: remaining battery lifetime | number "days" |
| 0x75 | Unverified: number of times the meter was stopped | number |
| 0x76 | Unverified: data container for a manufacturer-specific protocol | raw |
| 0x77–0x7F | Reserved | raw |
| 0x7D (as 0xFD) | Third-level table "FD FD xx" (below) | |

FD FD xx (from OMS Annex B, prEN 13757-3:2023; bit 7 of xx masked):
| xx | Meaning | Unit |
|---|---|---|
| 0x00 | Currently selected application | hex |
| 0x02 | Remaining battery lifetime | months |
| 0x10–0x11 | CO₂ content | 10^n ppm |
| 0x12–0x13 | CO content | 10^n ppm |
| 0x14–0x15 | Volatile organic compounds | 10^n ppb |
| 0x16 | Volatile organic compounds | µg/m³ |
| 0x17 / 0x18 / 0x19 / 0x1A | Particles (unspecified / PM1 / PM2.5 / PM10) | µg/m³ |
| 0x1B / 0x1C / 0x1D / 0x1E | Particles (unspecified / PM1 / PM2.5 / PM10) | 10^5 per m³ |
| 0x1F | Illuminance | lx |
| 0x20 | Luminous intensity | cd |
| 0x21 | Radiant flux density | W/m² |
| 0x22 | Wind speed | m/s |
| 0x23 | Rainfall | l/m² |
| 0x24 | Sound level | dB(A) |
| 0x25 | Turbidity | FNU |
| 0x27 | pH | 0.1 pH |
| 0x2C–0x34 | Alarm-device counters: removals, test-button presses, alarms, mute presses, obstacle detections, smoke entry blocked, smoke chamber defects, self-test failures, sounder defects | count |
| 0x38 | Battery status | % |
| 0x39 | Smoke chamber contamination | % |
| 0x3A–0x3B | Distance | 10^n mm |
| 0x3E | Moisture level | % |
| 0x40 / 0x41 / 0x42 / 0x43 / 0x44 | Status bits: pressure sensor / smoke alarm / CO alarm / heat alarm / door-window | hex |
| others | "extension FD FD 0xNN" | raw |

### 5.5 FB extension table (VIF 0xFB, then this byte; bit 7 masked)
Sources: M-Bus documentation 8.4.4 b), plus OMS Annex B.
| Code | Meaning | Unit |
|---|---|---|
| 0x00–0x01 | Energy | 10^(n−1) MWh |
| 0x02–0x03 | Reactive energy (OMS) | 10^n kvarh |
| 0x08–0x09 | Energy | 10^(n−1) GJ |
| 0x0C–0x0F | Energy (OMS) | 10^(nn−1) Mcal |
| 0x10–0x11 | Volume | 10^(n+2) m³ |
| 0x14–0x17 | Reactive power (OMS) | 10^(nn−3) kvar |
| 0x18–0x19 | Mass | 10^(n+2) t |
| 0x1A–0x1B | Relative humidity (OMS) | 10^(n−1) % |
| 0x21 | Volume | 0.1 ft³ |
| 0x22 | Volume | 0.1 US gallon |
| 0x23 | Volume | 1 US gallon |
| 0x24 | Volume flow | 0.001 US gallon/min |
| 0x25 | Volume flow | 1 US gallon/min |
| 0x26 | Volume flow | 1 US gallon/h |
| 0x28–0x29 | Power | 10^(n−1) MW |
| 0x2A | Phase angle U–U (OMS) | 0.1° |
| 0x2B | Phase angle U–I (OMS) | 0.1° |
| 0x2C–0x2F | Frequency (OMS) | 10^(nn−3) Hz |
| 0x30–0x31 | Power | 10^(n−1) GJ/h |
| 0x58–0x5B | Flow temperature | 10^(nn−3) °F |
| 0x5C–0x5F | Return temperature | 10^(nn−3) °F |
| 0x60–0x63 | Temperature difference | 10^(nn−3) °F |
| 0x64–0x67 | External temperature | 10^(nn−3) °F |
| 0x70–0x73 | Cold/warm temperature limit | 10^(nn−3) °F |
| 0x74–0x77 | Cold/warm temperature limit | 10^(nn−3) °C |
| 0x78–0x7F | Cumulative count of max power | 10^(nnn−3) W |
| others | Reserved | raw |

### 5.6 VIFE: combinable codes (after a primary VIF or after the FB/FD code byte)
Each VIFE adds to or changes the record's meaning. Apply every VIFE in order (bit 7 masked).
| VIFE | Meaning | Effect on the display |
|---|---|---|
| 0x00–0x1F | Record error code (meter to collector), table below. Exception: after FD 17 / FD 1F, 0x1D is OMS "standard" | Add "[error: …]"; the value may be invalid |
| 0x20 / 0x21 / 0x22 / 0x23 / 0x24 / 0x25 / 0x26 | per second / minute / hour / day / week / month / year | unit + "/s", "/min", "/h", "/d", "/week", "/month", "/year" |
| 0x27 | per revolution / measurement | "/rev" |
| 0x28–0x29 | increment per input pulse on input channel p | label |
| 0x2A–0x2B | increment per output pulse on output channel p | label |
| 0x2C / 0x2D / 0x2E / 0x2F | per litre / m³ / kg / K | unit + "/l" etc. |
| 0x30 / 0x31 / 0x32 / 0x33 | per kWh / GJ / kW / (K·l) | unit suffix |
| 0x34 / 0x35 | per V / per A | unit suffix |
| 0x36 / 0x37 / 0x38 | multiplied by s / s/V / s/A | unit suffix |
| 0x39 | start date(/time) of … | label prefix "start of" |
| 0x3A | uncorrected unit (at meter conditions) | label "(meter conditions)" |
| 0x3B | accumulation only of positive contributions | label "(forward)" |
| 0x3C | accumulation of absolute value only of negative contributions | label "(backward)" |
| 0x3D | Unverified: alternative non-metric unit system | label |
| 0x3E | Value at base conditions (OMS) | label "(base conditions)" |
| 0x3F | Reserved | label "?" |
| 0x40 / 0x48 | lower / upper limit value | label "lower/upper limit" |
| 0x41 / 0x49 | number of exceeds of lower / upper limit | count |
| 0x42, 0x43, 0x46, 0x47, 0x4A, 0x4B, 0x4E, 0x4F (E100 uf1b) | date(/time) of b = begin/end, f = first/last, u = lower/upper limit exceed | date, labelled |
| 0x50–0x5F (E101 ufnn) | duration of limit exceed (u, f as above; nn = s/min/h/d) | duration, labelled |
| 0x60–0x67 (E110 0fnn) | duration of … (f first/last; nn unit) | duration, labelled |
| 0x6A, 0x6B, 0x6E, 0x6F (E110 1f1b) | date(/time) of … (f, b as above) | date, labelled |
| 0x70–0x77 | multiplicative correction factor 10^(nnn−6) | multiply the value |
| 0x78–0x7B | additive correction constant 10^(nn−3) × the VIF's unit | add to the value |
| 0x7C | The next VIFE is from the combinable extension table (OMS) | see below |
| 0x7D | multiplicative correction factor 10^3 | multiply the value |
| 0x7E | future value | label "(future)" |
| 0x7F | the following VIFEs and the data of this record are manufacturer specific | show raw, keep the VIF's name |

Combinable extension (VIFE 0xFC then this byte; from OMS Annex B): 0x01 phase L1, 0x02 L2, 0x03 L3, 0x04 neutral, 0x05 L1–L2, 0x06 L2–L3, 0x07 L3–L1, 0x0C delta, 0x10 absolute value, 0x11 unsigned (read the integer unsigned). Others: label "ext 0xNN".

Record error codes (VIFE 0x00–0x1F, M-Bus documentation Table 7): 0x00 none; 0x01 too many DIFEs; 0x02 storage number not implemented; 0x03 unit number not implemented; 0x04 tariff number not implemented; 0x05 function not implemented; 0x06 data class not implemented; 0x07 data size not implemented; 0x0B too many VIFEs; 0x0C illegal VIF group; 0x0D illegal VIF exponent; 0x0E VIF/DIF mismatch; 0x0F unimplemented action; 0x15 no data available (undefined value); 0x16 data overflow; 0x17 data underflow; 0x18 data error; 0x1C premature end of record; others reserved.

### 5.7 Plain-text and manufacturer-specific VIFs
- **Plain text (VIF 0x7C, or 0xFC with VIFEs):** after the VIF (and after the last VIFE, if any; unverified) comes a length byte L and then L ASCII characters, last character first. The data, as given by the DIF, follows the text. Show "value text-unit". Example (OMS Annex B): `7C 03 49 55 23` = unit "#UI".
- **Manufacturer specific (VIF 0x7F/0xFF, or VIFE 0x7F):** the DIF still gives the data length, so skip it correctly and continue with the next record. Show "manufacturer-specific (VIF FF 12): 01 02 03 04", the raw data bytes in transmit order.
- **Unknown VIF/VIFE:** show "unknown VIF 0xNN" + the value, and continue (the DIF still gives the length).

### 5.8 Record walker rules
1. Skip 0x2F bytes. Stop at 0x0F/0x1F (§5.1) or at the end of the data.
2. More than 10 DIFEs or 10 VIFEs, data running past the end, or LVAR reserved → stop. Show "record parse error at byte N" plus the remaining raw hex. Keep the records already decoded.
3. Keep every record, including history (storage > 0), max/min, tariff and subunit records. The summary picks from them (§6).
4. Suggested JSON per record (the existing keys `quantity`, `value`, `unit` and `text` stay): `storage`, `tariff`, `subunit`, `function` (`"instantaneous"|"max"|"min"|"error"`), `dif_vif` (hex of the header bytes), and for raw/hex values `raw`.

### 5.9 Application error CIs (0x6E, 0x6F, 0x70)
Payload: 1 byte (or none). OMS Table 40: 0x01 unimplemented CI field; 0x03 too many records; 0x08 application busy; 0x10 command not yet finished; 0x11 function not implemented; 0x12 data error (data not available); 0x15 parameter error; 0x17 message structure error; 0x20 security error (counter, decryption or authentication failed, or key not available); 0x21 security mechanism not supported. M-Bus documentation Table 6 adds: 0x00 unspecified; 0x02 buffer too long; 0x04 premature end of record; 0x05 more than 10 DIFEs; 0x06 more than 10 VIFEs; 0x09 too many readouts.

## 6. Human summaries

### 6.1 Record text
Format: `<Label>[ <qualifiers>] <value> <unit>[ (<storage note>)]`.
- Label: the quantity name with a capital first letter ("Energy", "Volume", "Flow temperature", "Remaining battery lifetime", "Fabrication number").
- Qualifiers, in this order, each only when present: "max"/"min"/"during error", the VIFE labels ("forward", "backward", "per hour" is already in the unit), "tariff N", "subunit N".
- Storage note: storage 0 → nothing; storage 1 → "due date"; dates with storage 1 → "due date"; 8–199 → "history N"; others → "storage N".
- Examples:
  - `Volume 123.456 m³`
  - `Energy 4.567 MWh`
  - `Flow temperature 55.3 °C`
  - `Temperature difference 24.10 K`
  - `Power 12.000 kW`
  - `Date 2026-12-01 (due date)`
  - `Energy 4.000 MWh (due date)`
  - `Date and time 2026-12-13 14:05`
  - `Volume flow max 0.113 m³/h (storage 5)`
  - `Energy tariff 2 subunit 1 218.37 kWh`
  - `Heat cost units 1234`
  - `Remaining battery lifetime 3650 days`
  - `Fabrication number 7QDS0111223344`
  - `Error flags 0x0000`
  - `Voltage 227.6 V`
  - `Manufacturer-specific (VIF FF 12): 01 02 03 04`

### 6.2 Frame summary line
`wM-Bus T1 · <MMM> <ID> · <device type> · <status flags> · <security result> · <up to 4 current records>`
- Current records = storage 0, tariff 0, subunit 0, instantaneous. Prefer them in this order: energy, volume, HCA units, flow temperature, return temperature, power, volume flow, other values; dates and identifiers last.
- If no current record exists, use the due-date records.
- Security result per §4.6. Leave it out for unencrypted frames.
- Example: `wM-Bus T1 · ABC 20261213 · Heat meter · decrypted · Energy 4.567 MWh · Volume 1234.56 m³ · Flow temperature 55.3 °C · Return temperature 31.2 °C`.

## 7. Test vectors

Notation: bytes in hex, in transmit order. "Frame" = from L on, with block CRCs removed (the input of `decode()`); "Format A" = with block CRCs as sent in T1/C1 format A.

### 7.1 Published: mode 5, OMS Annex N.2.1 (gas meter, SND-NR, short TPL)
- Key `01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F 11`
- Format A: `2E 44 93 15 78 56 34 12 33 03 33 63 | 7A 2A 00 20 25 59 23 C9 5A AA 26 D1 B2 E7 49 3B C2 AD | 01 3E C4 A6 F6 D3 52 9B 52 0E DF F0 EA 6D EF C9 55 B2 | 9D 6D 69 EB F3 EC 8A`
- Header: ELS 12345678, version 0x33, gas meter; CI 0x7A; ACC 0x2A; status 0; CF 0x2520 → synchronous, mode 5, N = 2.
- IV `93 15 78 56 34 12 33 03 2A 2A 2A 2A 2A 2A 2A 2A`
- Plaintext (32 bytes): `2F 2F 0C 14 27 04 85 02 04 6D 32 37 1F 15 02 FD 17 00 00 2F 2F 2F 2F 2F 2F 2F 2F 2F 2F 2F 2F 2F`
- Records: Volume 28504.27 m³ (BCD8, VIF 0x14 = 0.01 m³); Date and time 2008-05-31 23:50; Error flags 0x0000.

### 7.2 Published: mode 7 + AFL + short ELL, OMS Annex N.2.3 (same gas meter)
- Master key MK `00 01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F`
- Format A: `43 44 93 15 78 56 34 12 33 03 7A C9 | 8C 20 75 90 0F 00 2C 25 B3 0A 00 00 21 92 4D 4F BA 37 | 2F B6 6E 01 7A 75 00 20 07 10 90 58 47 5F 4B C9 D1 28 | 1D F8 78 B8 0A 1B 0F 98 B6 29 02 4A AC 72 79 42 93 98 | BF C5 49 23 3C 01 40 82 9B 93 BA A1`
- ELL 0x8C: CC 0x20 (synchronous), ACC 0x75. AFL: AFLL 0x0F, FCL 0x2C00, MCL 0x25, MCR `B3 0A 00 00` (2739), MAC `21 92 4D 4F 2F B6 6E 01`. TPL 0x7A: ACC 0x75, status 0, CF 0x0720 (mode 7, N = 2), CFE 0x10 (KDF 01, KeyID 0).
- Kenc = CMAC(MK, `00 B3 0A 00 00 78 56 34 12 07 07 07 07 07 07 07`) = `EC CF 39 D4 75 D7 30 B8 28 4F DF DC 19 95 D5 2F`
- Kmac = CMAC(MK, `01 B3 0A 00 00 78 56 34 12 07 07 07 07 07 07 07`) = `C9 CD 19 FF 5A 9A AD 5A 6B BD A1 3B D2 C4 C7 AD`
- MAC check: the first 8 bytes of CMAC(Kmac, `25 B3 0A 00 00 7A 75 00 20 07 10` ‖ 32 ciphertext bytes) = `21 92 4D 4F 2F B6 6E 01` ✓
- Ciphertext `90 58 47 5F 4B C9 1D F8 78 B8 0A 1B 0F 98 B6 29 02 4A AC 72 79 42 BF C5 49 23 3C 01 40 82 9B 93`, IV zero → the same plaintext as 7.1.

### 7.3 Published: mode 5, partly encrypted, short ELL + long TPL (RF adapter), OMS Annex N.6.3
- Key `00 01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F`
- Format A: `30 44 93 44 44 33 22 11 55 37 A3 52 | 8C 00 75 72 88 77 66 55 93 44 55 08 00 04 10 05 1B 2F | 00 DF E2 A7 82 14 6D 15 13 58 1C D2 F8 3F 39 04 D7 57 | 0C FD 10 78 56 34 12 FB 35`
- The DLL holds the RF adapter (QDS 11223344, type 0x37 radio converter, meter side). The ELL is CC 0x00, ACC 0x75. The long TPL holds the meter: QDS 55667788, version 0x55, type 0x08 heat cost allocator; ACC 0x00; status 0x04 (**battery low**); CF 0x0510 (mode 5, N = 1, asynchronous).
- IV `93 44 88 77 66 55 55 08 00 00 00 00 00 00 00 00` (the meter's address from the TPL, TPL ACC 0x00, not ELL ACC 0x75)
- Plaintext: `2F 2F 0B 6E 34 12 00 42 6C FE 04 4B 6E 56 34 02`, then the plain tail `0C FD 10 78 56 34 12`.
- Records: Heat cost units 1234; Date 2007-04-30 (due date); Heat cost units 23456 (due date); Customer location 12345678.
- Summary: `… · QDS 55667788 via QDS 11223344 · Heat cost allocator · battery low · decrypted · Heat cost units 1234 · …`

### 7.4 Constructed: mode 5 heat meter (key and IDs invented)
- Key `4B 1C 9E 30 A2 77 D5 08 61 F3 2D 94 C0 5A E8 17`
- Frame: `4E 44 43 04 13 12 26 20 01 04 7A 5C 00 40 25 8A C5 D6 6B 5F C7 AC DB B6 20 95 B7 23 05 CD F1 71 E5 A1 E0 29 67 C6 9D C2 1F 92 D7 9F 10 D5 2C A6 66 20 31 D6 B7 D6 DC D4 3F 31 8F 5C 72 42 FE 4D AD C7 78 BE 16 0C 7A FD FF A4 9C 1B 9D 27 94`
- Format A: `4E 44 43 04 13 12 26 20 01 04 1F 93 | 7A 5C 00 40 25 8A C5 D6 6B 5F C7 AC DB B6 20 95 A8 39 | B7 23 05 CD F1 71 E5 A1 E0 29 67 C6 9D C2 1F 92 F0 B2 | D7 9F 10 D5 2C A6 66 20 31 D6 B7 D6 DC D4 3F 31 7F E2 | 8F 5C 72 42 FE 4D AD C7 78 BE 16 0C 7A FD FF A4 FF E2 | 9C 1B 9D 27 94 EF 02`
- Header: ABC (0x0443) 20261213, version 1, heat meter; ACC 0x5C; status 0; CF 0x2540 (synchronous, mode 5, N = 4).
- IV `43 04 13 12 26 20 01 04 5C 5C 5C 5C 5C 5C 5C 5C`
- Plaintext: `2F 2F 04 06 D7 11 00 00 04 14 40 E2 01 00 02 5A 29 02 02 5E 38 01 02 61 6A 09 03 2B E0 2E 00 04 6D 05 2E 4D 3C 44 06 A0 0F 00 00 42 6C 41 3C 02 FD 74 42 0E 2F 2F 2F 2F 2F 2F 2F 2F 2F 2F 2F 2F`
- Records: Energy 4.567 MWh; Volume 1234.56 m³; Flow temperature 55.3 °C; Return temperature 31.2 °C; Temperature difference 24.10 K; Power 12.000 kW; Date and time 2026-12-13 14:05; Energy 4.000 MWh (due date); Date 2026-12-01 (due date); Remaining battery lifetime 3650 days.
- With the wrong key (e.g. all zeros), the 2F 2F check fails → `key does not fit`.

### 7.5 Constructed: ELL 0x8D AES-CTR water meter (encodes the unverified assumptions of §2.1/§4.4)
- Key `00 01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F`
- Frame: `23 44 43 04 26 59 41 31 02 07 8D 20 33 03 24 1E 20 73 02 A8 23 CC 38 AF E7 52 20 D7 FF 40 31 3C 80 A8 46 22`
- Format A: `23 44 43 04 26 59 41 31 02 07 F0 6B | 8D 20 33 03 24 1E 20 73 02 A8 23 CC 38 AF E7 52 47 74 | 20 D7 FF 40 31 3C 80 A8 46 22 FC F6`
- ELL: CC 0x20, ACC 0x33, SN `03 24 1E 20` = 0x201E2403 → ENC 1, minute 123456, session 3.
- Counter block `43 04 26 59 41 31 02 07 20 03 24 1E 20 00 00 00`
- Plaintext: `90 F3 | 78 04 13 CD 81 01 00 42 6C 41 3C 44 13 78 63 01 00`. PayloadCRC 0x90F3 (high byte first) over the rest; CI 0x78.
- Records: Volume 98.765 m³; Date 2026-12-01 (due date); Volume 91.000 m³ (due date).

### 7.6 Records (plain), each parsed alone
| # | Bytes | Expected | Source |
|---|---|---|---|
| R1 | `0C 14 27 04 85 02` | Volume 28504.27 m³ | OMS N.2 |
| R2 | `04 6D 32 37 1F 15` | Date and time 2008-05-31 23:50 | OMS N.2 |
| R3 | `02 FD 17 00 00` | Error flags 0x0000 | OMS N.2 |
| R4 | `0B 6E 34 12 00` | Heat cost units 1234 | OMS N.6 |
| R5 | `42 6C FE 04` | Date 2007-04-30, storage 1 (due date) | OMS N.6 |
| R6 | `4B 6E 56 34 02` | Heat cost units 23456, storage 1 | OMS N.6 |
| R7 | `0C FD 10 78 56 34 12` | Customer location 12345678 | OMS N.6 |
| R8 | `03 13 15 31 00` | Volume 12.565 m³ (24-bit int, 1 l) | M-Bus doc 6.3 |
| R9 | `DA 02 3B 13 01` | Volume flow max 0.113 m³/h, storage 5 | M-Bus doc 6.3 |
| R10 | `8B 60 04 37 18 02` | Energy 218.37 kWh, tariff 2, subunit 1 (BCD6 021837 × 10 Wh) | M-Bus doc 6.3 |
| R11 | `0C 78 04 03 02 01` | Fabrication number 01020304 | M-Bus doc 6.7.3 |
| R12 | `0D 78 0E 34 34 33 33 32 32 31 31 31 30 53 44 51 37` | Fabrication number "7QDS0111223344" (LVAR text, reversed) | OMS Annex B note 19 |
| R13 | `02 FD 74 42 0E` | Remaining battery lifetime 3650 days | constructed |
| R14 | `05 2E 00 00 48 41` | Power 12.5 kW (real32 12.5 × 10^3 W) | constructed |
| R15 | `04 93 3C 2A 00 00 00` | Volume (backward) 0.042 m³ | constructed |
| R16 | `02 FD 48 E4 08` | Voltage 227.6 V (2276 × 0.1 V) | constructed |
| R17 | `02 7C 03 49 55 23 05 00` | 5 "#UI" (plain-text unit) | constructed (unit bytes from OMS Annex B) |
| R18 | `04 FF 12 01 02 03 04` | Manufacturer-specific (VIF FF 12): 01 02 03 04; walker continues | constructed |
| R19 | `01 FD 1B 03` | Digital input 0x03 | constructed |
| R20 | `8C 10 06 78 56 34 12` | Energy tariff 1 12345.678 MWh (BCD 12345678 kWh) | constructed |
| R21 | `84 01 13 E8 03 00 00` | Volume 1.000 m³, storage 2 | constructed |
| R22 | `2F 2F 0F 01 02 03` | No records; manufacturer data `01 02 03` | constructed |
| R23 | `04 6D B2 37 1F 15` | Date and time 2008-05-31 23:50 (invalid flag set) | constructed |
| R24 | `03 22 10 27 00` | On time 10000 h | constructed |
| R25 | `02 FB 00 E8 03` | Energy 100.0 MWh (1000 × 0.1 MWh) | constructed |
| R26 | `02 93 22 64 00` | Volume 0.100 m³/h (VIFE per hour) | constructed |
| R27 | `02 FD 97 1D 00 00` | Error flags (standard) 0x0000 | constructed (codes from OMS Annex B MM03) |

Each composite example from the M-Bus documentation (R8–R10), when run together as `03 13 15 31 00 DA 02 3B 13 01 8B 60 04 37 18 02`, must give the three records in order.

### 7.7 Other checks
- Manufacturer (bytes as transmitted → LE value → code): `93 15` → 0x1593 → ELS; `93 44` → 0x4493 → QDS; `43 04` → 0x0443 → ABC; `24 40` → 0x4024 → PAD.
- Type G `41 3C` = 2026-12-01; type F `05 2E 4D 3C` = 2026-12-13 14:05.
- CRC `2E 44 93 15 78 56 34 12 33 03` → 0x3363 (matches Annex N).

## 8. Address fields, device types, manufacturer, version
- **Manufacturer code** (2 bytes LE): letters L1 L2 L3 = ((m >> 10) & 31) + 64, ((m >> 5) & 31) + 64, (m & 31) + 64. Equivalently m = (L1 − 64)·1024 + (L2 − 64)·32 + (L3 − 64). Codes are the FLAG ids registered with the DLMS User Association (OMS 3.1.5). Bit 15 is outside the code: show it if set (unverified meaning). A letter outside A–Z → show the hex.
- **Identification number** (4 bytes LE): normally 8 BCD digits. Show the bytes reversed as hex digits, which equals the decimal number for BCD; a non-decimal nibble then just shows as A–F.
- **Version**: one manufacturer-defined byte (generation / version). Together with manufacturer and device type it identifies the meter model and its data layout. Show it as a number ("version 51" or "v0x33").
- **Device type** (OMS Vol. 2 Tables 2–4, prEN 13757-7:2023):
| Code | Name |
|---|---|
| 0x00 | Other |
| 0x01 | Oil meter |
| 0x02 | Electricity meter |
| 0x03 | Gas meter |
| 0x04 | Heat meter (volume measured at return temperature) |
| 0x05 | Steam meter |
| 0x06 | Warm water meter (30–90 °C) |
| 0x07 | Water meter |
| 0x08 | Heat cost allocator |
| 0x09 | Compressed air meter |
| 0x0A | Cooling meter (volume at return temperature) |
| 0x0B | Cooling meter (volume at flow temperature) |
| 0x0C | Heat meter (volume at flow temperature) |
| 0x0D | Combined heat / cooling meter |
| 0x0E | Bus / system component |
| 0x0F | Unknown device type |
| 0x10 | Irrigation water meter |
| 0x11 | Water data logger |
| 0x12 | Gas data logger |
| 0x13 | Gas converter |
| 0x14 | Calorific value |
| 0x15 | Hot water meter (≥ 90 °C) |
| 0x16 | Cold water meter |
| 0x17 | Dual register (hot/cold) water meter |
| 0x18 | Pressure meter / device |
| 0x19 | A/D converter |
| 0x1A | Smoke alarm device |
| 0x1B | Room sensor (temperature, humidity) |
| 0x1C | Gas detector (deprecated) |
| 0x1D | Carbon monoxide alarm device |
| 0x1E | Heat alarm device |
| 0x1F | Sensor device |
| 0x20 | Breaker (electricity) |
| 0x21 | Valve (gas or water) |
| 0x22–0x24 | Reserved for switching devices |
| 0x25 | Customer unit (display device) |
| 0x26–0x27 | Reserved for customer units |
| 0x28 | Waste water meter |
| 0x29 | Garbage |
| 0x2A | Carbon dioxide (reserved) |
| 0x2B–0x2F | Reserved for environmental meters |
| 0x30 | Reserved |
| 0x31 | Communication controller |
| 0x32 | Unidirectional repeater |
| 0x33 | Bidirectional repeater |
| 0x34–0x35 | Reserved for system devices |
| 0x36 | Radio converter (system side) |
| 0x37 | Radio converter (meter side) |
| 0x38 | Wired adapter |
| 0x39–0x3F | Reserved for system devices |
| 0x40–0xFE | Reserved |
| 0xFF | Wildcard (never sent) |
Shorter display names are fine ("Heat meter" for 0x04 and 0x0C, "Cooling meter" for 0x0A/0x0B).

## 9. Privacy, legal and key handling (normative for this feature)
- **Receive-only.** Nothing in this feature transmits: no REQ-UD2, no SND-NKE, no acknowledgements, no installation confirmations. Bidirectional exchanges are only decoded when overheard. See `PURPOSE.md`.
- **Own meters only.** Decrypt only with a key the user has typed in for a meter they own or are authorised to read (the key a utility or landlord gives the owner or tenant for their own meter). The key-entry UI says so in one plain sentence, e.g. "Enter the AES key your utility gave you for this meter. Only use keys for meters you own or are allowed to read."
- **No built-in keys.** Ship no keys at all: no manufacturer default keys, no "well-known" keys, no key lists. Do not download keys. Do not try a key on any meter except the one it was entered for. Do not search for keys (no brute force, no dictionary). There is no "try all keys" button.
- **Keys never leave the machine.** A key is stored only in the local settings of this app installation. It is never put into events, logs, recordings, exports, screenshots generated by the app, crash reports, telemetry, URLs, or messages to remote nodes (`node-protocol.md`). In the web build it stays in the browser's local storage and is never uploaded. The UI shows a stored key masked (e.g. `•••• •••• E817`) with explicit "show" and "delete" actions.
- **Plaintext stays local, too.** Decrypted readings appear in the UI like other decoded data. Do not send them anywhere else by default.
- **Neighbours' meters.** Unencrypted frames from other meters are broadcast in clear and are decoded as today. Their readings can reveal when someone is at home, so avoid storing them beyond the session's normal decode log, and never upload them. Encrypted frames from meters without a user key show only the header (identity, type, status), never any attempt to read the payload.
- **Secrets inside plaintext.** Records carrying access codes, passwords or keys (FD 0x12–0x16, 0x19) are never shown, even after decryption (§5.4).

## Open questions
- **ELL 0x8D/0x8F (§2.1, §4.4):** the counter-block layout comes from a 2013 white paper describing a draft. Unverified: the bit order inside SN; FN = 0 for meter messages; whether H as well as R is cleared in CC; the PayloadCRC byte order; whether PayloadCRC is present when ENC = 0; the 0x8F layout. Vector 7.5 only encodes these assumptions. It needs a capture from a real ELL-encrypted meter with its key.
  Still open: `wmbus/app.rs` follows these assumptions (H is tried after R; either PayloadCRC byte order is accepted; two `shortcut:` comments mark the rest). `constructed_ell_ctr` passes, which only shows agreement with this spec.
- **AFL:** the bit positions of KIP/KIMP and the KI layout are from memory; nothing here needs them for decryption.
- **Modes 8, 9, 10:** header extras and nonce/IV construction are not in the sources used; RustSDR names these modes only. Mode 10 could be added later from EN 13757-7 or a public OMS example.
- **Date types I and J** (6- and 3-byte VIF 0x6D) are from memory; check against a meter that sends them.
- **BCD with F in the most significant nibble:** sign or tens complement? The Usergroup document suggests tens complement; this spec uses a sign. Check against a meter that reports negative BCD temperatures.
  Still open: `wmbus/records.rs` uses a sign, as this spec says.
- **Plain-text VIF with VIFEs:** does the length byte follow the VIF or the last VIFE? Only the no-VIFE case (7C) is sourced.
  Still open: `wmbus/records.rs` reads the length byte after the last VIFE.
- **FD 0x72, 0x73, 0x75, 0x76; VIFE 0x3D; CI 0xA0–0xB7; security modes 1 and 16–31; manufacturer bit 15:** meanings from memory, marked "(unverified)".
- **Old versus new FD meanings:** FD 0x08 (access number vs. unique message id), 0x10/0x11 (customer location/customer vs. metering point/ownership) and 0x1F changed names between the Usergroup tables and OMS Annex B. The data is the same; only the labels differ.
- No real encrypted capture with a known key has been tested; the published OMS vectors stand in for one. As soon as the owner enters the key of one of their own meters, keep (locally, never in the repo) one decrypted frame as a private regression check.
  Still open: `owners_water_meter_without_key` (`wmbus/app.rs`) uses the header of a real mode-7 meter as heard (short ELL, AFL with counter and MAC, short TPL), with the encrypted blocks replaced by filler. It checks the header walk and that a wrong key fails the MAC check; no real frame has been decrypted in a test.
