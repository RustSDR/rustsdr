# Spec: NXDN trunked control channels (Type-C RCCH/CAC, NXDN48 and NXDN96) and Type-D (IDAS) SCCH

- **Spec author:** a spec author (clean room). **Must not implement this spec.** The implementer reads
  this document, the public NXDN Technical Specifications named under [Sources](#sources) and this repo; never the
  GPL decoders listed there.
- **Sources:** see [Sources](#sources); one row in `KNOWLEDGE.md` § Provenance.
- **Relation to `docs/specs/trunking.md` §7:** this spec replaces §7.1, §7.2 and §7.4 there with exact, checked
  detail, and answers its open question 6 (interleave direction). §7.3 (following) and §9 (priority/lockout)
  still apply unchanged except where §7 below says otherwise.

Conventions:
- **Bit numbers** inside a layer-3 message count from the most significant bit of octet 0 as bit 0 ("bits 56–61"
  = the top six bits of octet 7). Inside one octet, "bit 7" is the MSB, as in the NXDN tables. Values are MSB first.
- Hex strings of N bits are written MSB first, left to right, in transmission order; 300 bits = 75 hex digits.
- **[U]** = not in the public v1.3 standard; taken from reverse-engineering sources, or sources disagree. Decode
  and show it; never let a [U] field alone cause a retune unless the text says so.
- Dibit ↔ symbol (TS 1-A): `01` = +3, `00` = +1, `10` = −1, `11` = −3. The first bit of a dibit is its sign bit.

## Implementation status
- **Implemented in:** `plugins/channels/dmr/src/nxdn.rs` (LICH, CAC, SACCH/FACCH1, SCCH, `control`, `scch`, `dfa_hz`, `location`); `fec.rs` (`nxdn_scramble_seq`, generic `crc`); `synth.rs` (test and demo signals); following in `crates/sdr-session/src/trunk.rs`. Commit 89df45e.
- **Done:** fixes P1-P6 (§1); §3 outbound RCCH frame, LICH with direction check, new scrambler; §4 CAC coding and SR; §5 VCALL_ASSGN(_DUP), DCALL_ASSGN(_DUP), DISC (shown, not a release), GRP_REG_RESP, SITE_INFO (both control channels), SRV_INFO, CCH_INFO, ADJ_SITE_INFO, FAIL_STAT_INFO, other types named; dual-format CACs give both messages; §5.4 rate per grant (NXDN48/NXDN96; EFR followed, audio marked unsupported); §6.1 channel mode and §6.2 DFA [U]; §8 Type-D SCCH (site, free/halt/idle repeaters, busy repeater grant and release, INFO1 cipher flag), with two SCCHs in a row required.
- **Partial:** §7.3 encrypted calls are flagged and muted on the traffic channel, but the follower does not leave and lock out an encrypted call (`Follower::grant_allowed` only ranks emergency first).
- **Not implemented:** data frames (UDCH/FACCH2); Type-D INFO3 source unit; a counter for unknown message types; 0x17 and vendor messages.
- **Tests:** `nxdn.rs`: `scrambled_lich_vector` (§9.1), `worked_examples_w1_to_w3_coding` and `worked_examples_w1_to_w3_messages` (§9.2-9.4, §9.8 incl. old-scrambler CRC failure), `d1_cac_voice_call_assignment` (§9.5), `dfa_arithmetic` (§9.6), `type_d_scch_vector` (§9.7), `rcch_disc_is_not_a_release`, `interleaver_matches_figure`, `sacch_and_facch1_round_trip_with_errors`. `tests.rs`: `nxdn_type_c_control_channel` (inbound LICH 0x08/0x18 ignored), `nxdn_control_channel_site_and_assignment`, `nxdn_both_rates`.
- **Deviations from this spec:** before the first SITE_INFO, channel mode is assumed instead of holding the grant (§6). A CCH_INFO "moving" flag moves the control receiver at once (§5.10).
- **`shortcut:` limits in the code (`nxdn.rs`):**
  - data frames (UDCH/FACCH2) are not decoded;
  - v1.3 channel mode assumed before the first SITE_INFO, so a DFA system shows wrong channels until then;
  - control channel move happens at once, not when the present channel goes quiet;
  - unknown message types are not counted;
  - Type-D INFO3 (source unit) is not shown.

---

## 1. What `plugins/channels/dmr/src/nxdn.rs` already does, and what must change

Already there (keep): FSW search for NXDN48 (2400 sym/s) and NXDN96 (4800 sym/s), 192-symbol frames, LICH parity,
SACCH (with superframe assembly), FACCH1, traffic-channel VCALL / TX_REL / DISC, `cac_encode` / `cac_decode`, a
partial RCCH message parser (VCALL_ASSGN/_DUP, DISC, SITE_INFO), Location ID formatting (`location()`), the D1 test.
IDs are emitted as plain decimal numbers in `Digital.src` / `Digital.dst` (the app may label them from a RadioID
list the user downloads); keep exactly that for NXDN, see §7.4.

Problems found while writing this spec (each is a fact checked against the standard figure and two independent
decoders):

| # | Where | Problem | Fix |
|---|---|---|---|
| P1 | `fec.rs` `nxdn_scramble_seq` | **Wrong scrambler.** It is a Galois-form register (XOR into S3 after the shift); the standard (TS 1-A figure 4.6-1) is a plain right-shift register whose new S8 is S0 ⊕ S4. Same seed, different sequence from bit 6 on. Real-air SACCH/FACCH1/CAC will fail CRC; only self-generated test signals pass. | Use §3.3. Callers: `nxdn.rs` (receive), `synth.rs` (NXDN test/demo signals) and the period test in `fec.rs`; change all together so the synthesiser keeps matching the decoder. |
| P2 | `nxdn.rs` SITE_INFO | Reads `m[16] & 3, m[17]` as "control channel". That is the **2nd** control channel. The 1st is octet 15 bits 3–0 ‖ octet 16 bits 7–2. | §5.8. |
| P3 | `nxdn.rs` RCCH DISC | Treats DISC on the control channel as a call release. On the RCCH, DISC for a group call carries source = TC ID (0xFFF0) and destination = a **unit** (TS 1-A table 6.4-8): it cancels a service for one radio, it does not end a channel. | §7.2: show, do not release. |
| P4 | `nxdn.rs` frame | The LICH direction bit (bit 0) is not checked. | Decode CAC only when direction = 1 (outbound), §3.2. |
| P5 | `nxdn.rs` | RF channel type 3 (RTCH_C composite control, and Type-D RTCH2) is treated as plain traffic; fine for voice, but the station must also be recognised as a control channel (Type-C) or as a Type-D repeater (§8). | §3.2, §8. |
| P6 | trunking.md §12.6 | Interleave direction was unconfirmed. | **Confirmed:** the repo's `interleave(b, 12)` / `deinterleave` direction is correct (standard figures 4.5-11/12, and two decoders' permutation tables). |

P1-P6 are fixed. P1: `nxdn_scramble_seq` is the plain shift register; the test
`worked_examples_w1_to_w3_coding` checks that the old sequence fails the CRC. P2: both control channels are read. P3:
RCCH DISC is a `control` event (`rcch_disc_is_not_a_release`). P4: CAC is decoded only for direction 1. P5: RF type
3 is told apart as Type-C composite (SACCH CRC-6) or Type-D (SCCH CRC-7).

---

## 2. Rates and what differs between NXDN48 and NXDN96

| | NXDN48 | NXDN96 |
|---|---|---|
| Channel | 6.25 kHz | 12.5 kHz |
| Bit rate / symbol rate | 4800 bit/s / 2400 sym/s | 9600 bit/s / 4800 sym/s |
| Frame | 384 bits = 192 symbols, **80 ms** | 384 bits = 192 symbols, **40 ms** |
| RCCH outbound frame layout, CAC coding, scrambler, messages | identical | identical |

So the control-channel decoder is one code path; only the symbol rate (already handled by the two `Nxdn`
instances) differs. The **traffic** channel's rate is told by the assignment itself (Voice Call Option, §5.4):
a 4800-bit/s control channel can in principle assign a 9600-bit/s traffic channel and vice versa, so the follower
must pick NXDN48 or NXDN96 per grant, not from the control channel's rate. 9600 bit/s **EFR** (full-rate vocoder,
two 144-bit VCH per frame) is a different traffic frame; if the vocoder does not support it, follow and show the
call but mark the audio unsupported.

---

## 3. Layer 1/2 on the control channel

### 3.1 Outbound RCCH frame (384 bits, transmission order)

| Field | Bits | Symbols | Notes |
|---|---|---|---|
| FSW | 20 | 10 | `CDF59` = −3 +1 −3 +3 −3 −3 +3 +3 −1 +3 (not scrambled) |
| LICH | 16 | 8 | §3.2 (scrambled) |
| CAC | 300 | 150 | §4 (scrambled) |
| E (collision control field) | 24 | 12 | for the inbound random-access procedure; scrambled; not needed, ignore |
| Post field | 24 | 12 | fixed: +3 +3 +3, then −3 +3 −3 +3 +3 −3 −3 −3 +3 (not scrambled); may be used as a second sync hint |

Inbound RCCH (radios to repeater) has FSW 20, LICH 16, CAC 252 (long or short), guard 96. We are receive-only and
normally hear only the outbound side; inbound frames must be rejected (§3.2), not decoded as CAC.

### 3.2 LICH: recognising a control channel
LICH = 7 bits + 1 even-parity bit over the 4 most significant of the 7 (already in `lich_bits`). Each LICH bit is
sent as one symbol: 0 → +3 (dibit `01`), 1 → −3 (dibit `11`); read only the sign bit.

| LICH bits | Meaning |
|---|---|
| 6–5 RF channel type | `00` RCCH (control), `01` RTCH (traffic), `10` RDCH (conventional / direct), `11` RTCH_C (Type-C composite control) **or** RTCH2 (Type-D traffic, §8) |
| 4–3 functional type (RCCH) | outbound: `00` CAC, others reserved. inbound: `01` long CAC, `11` short CAC |
| 2–1 option (RCCH) | outbound: `00` normal data, `01` idle data (need not be received), `10` common data (optional information), `11` reserved |
| 0 direction | 0 inbound, 1 outbound |

Decoding rule:
- RF type 00, direction 1, functional 00 → **outbound CAC**: run §4 for every option value 00/01/10 (common data
  carries broadcast messages such as ADJ_SITE_INFO). Values as 7-bit numbers: 0x01 normal, 0x03 idle, 0x05 common.
- RF type 00, direction 0 → inbound CAC: ignore (different coding, §3.1).
- RF type 11, direction 1 → composite control channel (Type-C) carrying traffic frames (SACCH/FACCH1/VCH exactly
  as RTCH). TS 1-C: "handled as RCCH" when searching. Mark the station as a control channel; messages arrive on
  SACCH/FACCH1 (VCALL_ASSGN, VCALL_ASSGN_DUP, SRV_INFO, CCH_INFO, ADJ_SITE_INFO, IDLE, DISC are allowed there).
  Type-D uses the same RF type value; tell them apart by the 60-bit field after the LICH: SACCH CRC-6 passes →
  Type-C; SCCH CRC-7 (§8.2) passes → Type-D.

A station whose frames are RF type 00 outbound is a Type-C control channel. One SITE_INFO decoded there gives the
system identity (§5.8).

### 3.3 Scrambler (TS 1-A §4.6) — fix P1
- Applied per frame to every symbol after the FSW (LICH, CAC, E), *not* to FSW, guard, preamble or post field.
  Symbol positions S0…S181 after the FSW; restart from the seed every frame.
- 9-bit register S8…S0, seed S8..S0 = `0 1 1 1 0 0 1 0 0` (= 0x0E4 with S0 as the LSB).
- Per symbol: output = S0. Then shift right by one (S8→S7, …, S1→S0) and load the new S8 with (old S0 XOR old S4).
  Generator x⁹ + x⁴ + 1.
- Output 1 = invert that symbol (flip the sign bit of its dibit: `01`↔`11`, `00`↔`10`); 0 = leave it.
- First 24 outputs: `0010 0111 0010 1010 1100 0011`. All 182 outputs as hex (MSB = S0 output first, last two
  bits of the final hex digit are padding zeros): `272AC37A6E450AD3F6496FC9A9980C651A5FD163ACB3C4`.
- The current repo function yields `0010 0101 0100 0110 1100 1111…` (wrong from the 7th output).

---

## 4. CAC (outbound) channel coding (TS 1-A §4.5.1.1, §4.5.4, §4.5.5)

Encoder order (the decoder undoes it in reverse):

| Step | Bits | What |
|---|---|---|
| 1 | 8 | SR (§4.1), R7 first |
| 2 | 144 | layer-3 data, 18 octets, octet 0 bit 7 first (D143…D0) |
| 3 | 3 | null bits `000` → 155 information bits |
| 4 | 16 | **CRC-16**, generator x¹⁶ + x¹² + x⁵ + 1 (0x1021), over the 155 bits, register preset to all ones (0xFFFF), data entered MSB first, no final inversion, CRC sent MSB (S15) first → 171 |
| 5 | 4 | tail `0000` → 175 |
| 6 | 350 | convolutional code K = 5, rate ½, G1 = 1 + D³ + D⁴, G2 = 1 + D + D² + D⁴, register starts at zero, output per input bit G1 then G2 (the repo's `conv_encode`) |
| 7 | 300 | puncture: matrix row G1 `1111111`, row G2 `1011101`, i.e. in every 14 consecutive coded bits (0-based) drop positions **3 and 11** (X4, X12, X18, X26, … in the standard's 1-based numbering) |
| 8 | 300 | block interleave, 25 rows × 12 columns: punctured bits Y1…Y300 are written row by row (row 1 = Y1…Y12), read column by column → sent order Y1 Y13 Y25 … Y289 Y2 Y14 … Y300. Sent bit k (0-based) = punctured bit (k mod 25)·12 + ⌊k / 25⌋ |
| 9 | | 150 dibits after the LICH, then scrambled (§3.3) |

Decoder: descramble → deinterleave (inverse of step 8) → depuncture (erasures at the dropped positions) → Viterbi
→ check CRC over the first 155 decoded bits against bits 155–170 → SR = bits 0–7, layer 3 = bits 8–151. Reject
the frame on CRC failure (no partial use). Soft decisions are welcome but not required.

Equivalent CRC check used by some decoders: running the same register over all 171 bits gives a fixed residue;
any implementation must agree with the vectors in §9.

### 4.1 SR (structure + RAN), octet before the layer-3 data
| SR bits | Meaning on the outbound RCCH |
|---|---|
| 7 | 1 = head (first frame) of the control-channel superframe (that frame carries BCCH, e.g. SITE_INFO) |
| 6 | 0 = **single** message format (one message, octets 0–17); 1 = **dual** message format (octets 0–8 = message 1, octets 9–17 = message 2) |
| 5–0 | RAN. On a trunked system RAN = site code mod 64 (TS 1-A table 6.3-4); use it as the "colour code" and cross-check it against SITE_INFO |

Dual format always carries two messages, never two of the same type; each half is a complete 9-octet message (short
messages padded with zero octets). Messages longer than 9 octets (SITE_INFO, ADJ_SITE_INFO with more than one site,
VCALL_ASSGN with its optional fields, every DFA assignment §6.2) use the single format.

---

## 5. Layer-3 messages on the outbound RCCH (TS 1-A §6)

Octet 0 of every message: bit 7 F1, bit 6 F2 (spare in every message below; ignore), bits 5–0 message type. Message
types depend on the channel (RCCH outbound vs traffic channel): the table is for the **RCCH outbound** CAC only.

### 5.1 Message types (RCCH outbound, TS 1-A table 6.4-12)

| Type | Alias | Use here |
|---|---|---|
| 0x01 | VCALL_RESP | show ("call request answered"), not a grant |
| 0x02 | VCALL_REC_REQ | paging for an individual call; show |
| 0x03 | VCALL_CONN_RESP | show |
| **0x04** | **VCALL_ASSGN** | grant (§5.2) |
| **0x05** | **VCALL_ASSGN_DUP** | grant, late entry (§5.2) |
| 0x09 | DCALL_RESP | show |
| 0x0A | DCALL_REC_REQ | show |
| **0x0D** | **DCALL_ASSGN_DUP** | data grant, late entry (§5.3) |
| **0x0E** | **DCALL_ASSGN** | data grant (§5.3) |
| **0x10** | **IDLE** | nothing to send; count it for "control channel alive" |
| **0x11** | **DISC** | §5.5 |
| 0x17 | [U] "DST_ID_INFO" / "Digital Station ID" | post-v1.3; ignore |
| **0x18** | **SITE_INFO** | §5.8 |
| **0x19** | **SRV_INFO** | §5.9 |
| **0x1A** | **CCH_INFO** | §5.10 |
| **0x1B** | **ADJ_SITE_INFO** | §5.11 |
| 0x1C | FAIL_STAT_INFO | traffic channel only in v1.3; if seen, §5.12 |
| 0x20 | REG_RESP | registration answer; show only |
| 0x22 | REG_C_RESP | registration clear answer; show only |
| 0x23 | REG_COMM | registration command; show only |
| **0x24** | **GRP_REG_RESP** | §5.6 |
| 0x28 | AUTH_INQ_REQ | ignore |
| 0x30–0x35 | STAT_INQ_REQ, STAT_INQ_RESP, STAT_REQ, STAT_RESP, REM_CON_REQ, REM_CON_RESP | show kind only |
| 0x38, 0x39, 0x3A, 0x3B | SDCALL_REQ (header), SDCALL_REQ (user data), SDCALL_IV, SDCALL_RESP | short data on the RCCH (UPCH); not decoded |
| 0x3F | PROP_FORM | octet 1 = manufacturer number, rest vendor-defined; ignore |

Unknown types: count, do not show.

### 5.2 VCALL_ASSGN (0x04) and VCALL_ASSGN_DUP (0x05), channel-number mode

| Octet / bits | Field |
|---|---|
| 0 | F1, F2, type |
| 1 | CC Option (§5.7): bit 7 emergency, bit 6 inter-system, bit 5 priority paging, 4–0 spare |
| 2 bits 7–5 | Call Type (§5.7) |
| 2 bits 4–0 | Voice Call Option (§5.4) |
| 3–4 | Source Unit ID (16) |
| 5–6 | Destination: Group ID for group call types, Unit ID otherwise (16) |
| 7 bits 7–2 | Call Timer (6) (§5.7) |
| 7 bits 1–0 ‖ 8 | **Channel (10)**: 0 = null, 1–1023 = channel number |
| 9 bits 7–3 (optional) | Location ID Option: bits 7–6 related unit (`10` source, `01` destination), 5–3 spare |
| 9 bits 2–0 ‖ 10–11 (optional) | Location ID without the site code: 2 category bits then the system code (12, 16 or 19 bits used) |
| 12–13 (optional) | Temporary Unit ID |

Optional octets 9–13 appear only for individual calls between systems (CC Option bit 6 = 1); then the message is
14 octets and uses the single format. The two message types have the same layout on the RCCH; `_DUP` repeats the
assignment every Tr_dup (default 0.5 s, 0–3 s) while the call lasts, for late entry. Table 6.4-6/6.4-7: group call →
source = unit, destination = group; individual → calling, called; interconnect → caller or PSTN ID, PSTN ID or
called.

There is **no cipher field in the assignment**: encryption is only known on the traffic channel (§7.3).

### 5.3 DCALL_ASSGN (0x0E) and DCALL_ASSGN_DUP (0x0D)
Same layout as §5.2 with Data Call Option in octet 2 bits 4–0: bit 4 duplex, bits 2–0 transmission mode `000`
4800 bit/s, `010` 9600 bit/s. Emit as a grant with `call = "data"`.

### 5.4 Voice Call Option (5 bits)
| Bit | Field |
|---|---|
| 4 | duplex: 0 half duplex, 1 duplex |
| 3 | spare |
| 2–0 | transmission mode: `000` 4800 bit/s EHR (tune NXDN48), `010` 9600 bit/s EHR (tune NXDN96), `011` 9600 bit/s EFR (NXDN96, full-rate voice), others reserved (show, do not tune) |

### 5.5 DISC (0x11) on the RCCH
| Octet | Field |
|---|---|
| 1 | CC Option |
| 2 bits 7–5 | Call Type; 4–0 spare |
| 3–4 | Source ID |
| 5–6 | Destination ID |
| 7 | Cause (DISC): bit 7 spare, bits 6–4 type, 3–0 indication (§5.7) |
| 8–10 (optional) | Location ID Option + Location ID without site code |

On the RCCH (table 6.4-8): group call → source = TC ID 0xFFF0, destination = a unit; individual → calling/called;
interconnect → PSTN ID, a unit. So an RCCH DISC is addressed to a radio; it is not "this traffic channel is free".

### 5.6 GRP_REG_RESP (0x24)
| Octet | Field |
|---|---|
| 1 | Group Registration Option: bit 7 emergency, bit 6 home/visitor (1 = visitor group ID present), 5–0 spare |
| 2–3 | Destination Unit ID |
| 4–5 | Group ID |
| 6 | Cause (MM) |
| 7–8 (optional, when bit 6 of octet 1 = 1) | Visitor Group ID |

Cause (MM) type `000` "normal": indication `0001` registration accepted, `0100` location accepted / group failed,
`0101` location accepted / group refused, `0110` registration failed, `1000` registration refused. Type `101`
resource unavailable (`0001` network failure, `0010` temporary failure, `0011` congestion, `1111` other), `110`
service unavailable (`0000`, `1111`), `111` procedure error (`0000`, `0001`, `1111`). Use: an "affiliation" event
(unit → group) like the P25/Tier III affiliation events; never needed for following.

### 5.7 Common elements
- **Unit ID (16)**: 0x0000 null; 0x0001–0xFFEF normal; 0xFFF0 TC (the trunking controller); 0xFFF1 PSTN (trunked);
  0xFFF5 PSTN (conventional repeater); 0xFFF2–0xFFF4, 0xFFF6–0xFFFE reserved; 0xFFFF all units.
- **Group ID (16)**: 0x0000 null; 0x0001–0xFFEF normal; 0xFFF0 reserved; 0xFFF1–0xFFFE special; 0xFFFF all groups.
- **Call Type (3)**: `000` broadcast (one-way group), `001` conference (normal group), `010` unspecified (TX_REL
  only), `100` individual, `110` interconnect (PSTN), `111` speed-dial interconnect, `011` / `101` reserved.
  Group = 000 or 001.
- **Call Timer (6)**: 0 unspecified; 1–12 → 15·n s (15–180 s); 13–26 → 180 + 30·(n − 12) s (210–600 s); 27–63
  reserved.
- **Channel (10)**: 0 null, 1–1023.
- **Cipher Type (2)** (traffic-channel VCALL octet 7 bits 7–6, key ID bits 5–0): `00` none, `01` scrambler, `10`
  DES, `11` AES.
- **Cause (DISC)**: type `001` (by unit): `0000` user, `0001` PSTN, `0100` timer, `1111` other; `010` (by TC):
  `0000` TC timer, `1111` other; `101`/`110`/`111` as in Cause (MM) plus `101 0000` channel unavailable and `110
  0001` unsupported service.
- **Location ID (24)**: bits 23–22 category: `00` global (system code 10 bits, site code 12 bits), `10` regional
  (14, 8), `01` local (17, 5), `11` reserved. System code follows the category bits, site code is the low bits.
  All-zero and all-one system/site codes are reserved. (`location()` in the repo is correct.)

### 5.8 SITE_INFO (0x18), single format only — fix P2

| Octet / bits | Field |
|---|---|
| 1–3 | Location ID of this site |
| 4–5 | Channel Structure Information (16): octet 4 bits 7–6 Bn (BCCH frames per superframe, 1–3), bits 5–3 Gn (paging groups, 1–7), bits 2–0 ‖ octet 5 bit 7 Pn (paging frames, 1–15), octet 5 bits 6–4 Mn (multipurpose frames, 0–7), bits 3–0 In (iterations, 1–15) |
| 6–7 | Service Information (16 flags, 1 = offered): octet 6 bit 7 SIF1 multi-site, 6 SIF2 multi-system, 5 SIF3 location registration, 4 SIF4 group registration, 3 SIF5 authentication, 2 SIF6 composite control channel, 1 SIF7 voice call, 0 SIF8 data call; octet 7 bit 7 SIF9 short data, 6 SIF10 status & remote control, 5 SIF11 PSTN, 4 SIF12 IP network, 3–0 spare |
| 8–10 | Restriction Information (24): octet 8 bit 7 access restriction, bit 6 maintenance restriction, bits 3–0 access cycle interval (0 none, n → 20·n frames, 15 = 300 frames); octet 9 bits 7–4 restriction group 4…1, bit 3 location-registration restriction, bit 2 call restriction; octet 10 bit 0 ISO (site temporarily isolated, valid only with SIF1). Other bits spare in v1.3 ([U] later revisions use more, ignore) |
| 11–13 | Channel Access Information (24): all spare in v1.3 (zero). Bit 7 of octet 11 = 1 means DFA mode [U] (§6.2) |
| 14 | Version Number (not specified notation; show as a number) |
| 15 bits 7–4 | Adjacent Site Allocation: number of adjacent sites, 0 = single site, 1–15 |
| 15 bits 3–0 ‖ 16 bits 7–2 | **1st control channel** (10) |
| 16 bits 1–0 ‖ 17 | **2nd control channel** (10), 0 = none |

Emit one `site` event per change (not per repeat): system key (§7.1), RAN, control channels 1 and 2, services
(short labels), adjacent-site count, isolated flag. In DFA mode the octet 15–17 channel fields are not channel
numbers [U]; show the adjacent-site count only.

### 5.9 SRV_INFO (0x19), 9 octets (dual or single)
Octets 1–3 Location ID; 4–5 Service Information (as SITE_INFO 6–7); 6–8 Restriction Information (as SITE_INFO
8–10). Same use as SITE_INFO's fields; also sent on traffic channels.

### 5.10 CCH_INFO (0x1A), 8 octets (dual or single)
| Octet / bits | Field |
|---|---|
| 1–3 | Location ID (the site meant) |
| 4 bit 7 | Curr: the current control channels of this site; both channel fields valid |
| 4 bit 6 | New: the control channel is changing to Control Channel 1 |
| 4 bit 5 | Add: Control Channel 1 is a new candidate control channel of the named site |
| 4 bit 4 | Del: Control Channel 1 is no longer a candidate |
| 4 bits 3–2 | spare (v1.3) |
| 4 bits 1–0 ‖ 5 | Control Channel 1 (10) |
| 6 bits 7–2 | spare |
| 6 bits 1–0 ‖ 7 | Control Channel 2 (10) (valid with Curr only) |

Exactly one of the four flags is set. "New" on the current site = the control channel is about to move: the
control-channel hunter should retune there (if a frequency is known) when the present channel goes quiet.

### 5.11 ADJ_SITE_INFO (0x1B)
Repeated 5-octet entries starting at octet 1:

| Entry octets | Field |
|---|---|
| +0…+2 | Adjacent site Location ID |
| +3 bits 7–2 | Adjacent Site Option (6): bits 7–6 spare, bits 5–2 site number 1–15 (0 reserved) |
| +3 bits 1–0 ‖ +4 | that site's control channel (10) |

Dual format → 1 entry (octets 1–5, octets 6–8 null). Single format → up to 3 entries (octets 1–15, 16–17 null).
Unused entries are zero (Location ID and channel null): stop at the first all-zero entry. Use: list of neighbours
with their control-channel number for the control-channel hunter; no retune by itself.

### 5.12 FAIL_STAT_INFO (0x1C)
Octets 1–3 Location ID; 4–8 Failure Condition Information: octet 4 bit 7 = fail-soft mode, octet 5 = Call Timer,
rest spare. Show "site in fail-soft".

---

## 6. Channel number → frequency

### 6.1 Channel mode (v1.3 standard; `RCN` bit = 0)
The air interface carries only the 10-bit channel number; the frequency plan is programmed into radios. The user
supplies a table per system: channel → downlink Hz (and optionally uplink Hz). This is `Settings.channels` in
trunking.md §10, keyed by the NXDN system key (§7.1). Without an entry: emit the grant with `freq_hz = None`, do
not tune (trunking.md §9 rule 1). Helpers the UI may offer (no protocol facts, plain convenience): fill the table
from "channel 1 = f₀, spacing Δ" and learn the control channel's own number from SITE_INFO/CCH_INFO (its frequency
is the one we are tuned to).

### 6.2 Direct Frequency Assignment, DFA [U]
Later NXDN CAI revisions (cited by both reverse-engineering sources as "Part 1-A v2.0", not public) let the system
broadcast how to compute frequencies. Both sources agree on the following; implement it as optional, behind the
`RCN` bit, and prefer a user table entry when one exists.

- **Channel Access Information** (SITE_INFO octets 11–13, bit numbers within the 24-bit field, 23 = MSB):
  bit 23 RCN (0 channel mode, 1 DFA); bits 22–21 step: `10` = 1250 Hz, `11` = 3125 Hz, `00`/`01` = system-defined
  (unknown → no frequency); bits 20–18 base: `001` = 100 MHz, `010` = 330 MHz, `011` = 400 MHz, `100` = 750 MHz
  (one source; the other has no table entry for `100` and falls back to 450 MHz — treat `100` as uncertain),
  others system-defined (no frequency); remaining bits spare.
- **Frequency** = base + OFN × step (downlink from OFN, uplink from IFN).
- **VCALL_ASSGN / _DUP / DCALL_ASSGN / _DUP in DFA mode**: octet 7 bits 7–2 call timer, **bits 1–0 bandwidth**
  (0 = 6.25 kHz / 4800, 1 = 12.5 kHz / 9600), octets 8–9 **OFN** (16), octets 10–11 **IFN** (16), optional
  location fields from octet 12. The message is ≥ 12 octets, so single format.
- **CCH_INFO in DFA mode**: octet 4 bits 7–4 flags as §5.10, bit 3 CC1 present, bit 2 CC2 present, bits 1–0
  bandwidth 1; octets 5–6 OFN1, 7–8 IFN1; octet 9 bits 1–0 bandwidth 2; octets 10–11 OFN2, 12–13 IFN2.
- **ADJ_SITE_INFO in DFA mode**: 6-octet entries: Location ID (3), octet +3 bits 7–2 option, bits 1–0 bandwidth,
  octets +4…+5 OFN. A CAC single message fits 2 entries.
- DFA state comes from SITE_INFO of the same system; until it is seen, an assignment's octets 7–11 cannot be read
  safely in either mode — hold such grants until SITE_INFO arrives (it is sent every superframe).

---

## 7. Following (delta to trunking.md §7.3, §9, §10)

### 7.1 System key
`"NXDN <category letter> <system>/<site>"` from SITE_INFO, e.g. `NXDN G 5/17` (existing `system()`); before the
first SITE_INFO, `NXDN RAN <n>`. Channel tables, talkgroup lists and lockouts are keyed by the system part (G 5);
one table serves all sites of a system.

### 7.2 Events from the RCCH
| Message | Event | Fields |
|---|---|---|
| VCALL_ASSGN | `grant` | call = group (type 000/001) / private (100) / interconnect shown as private, src, dst, channel, freq_hz, `emergency` = CC Option bit 7, `late_entry` = false, info includes the transmission mode and call timer |
| VCALL_ASSGN_DUP | `grant` | as above, `late_entry` = true. Duplicate of an already reported (system, src, dst, channel) inside 2 × hang → no new event (the existing `seen` list) |
| DCALL_ASSGN(_DUP) | `grant` | call = "data" |
| DISC | `control` (info "service cancelled for <dst>") | **not** `release` (P3) |
| SITE_INFO, SRV_INFO, CCH_INFO, ADJ_SITE_INFO, FAIL_STAT_INFO | `site` / `control` | once per change |
| GRP_REG_RESP | `control` (affiliation) | dst unit, group, cause |
| IDLE | none | refresh "control channel alive" |

A grant whose channel equals the control channel's own number = composite control: stay. Retune rule: transmission
mode `000` → NXDN48 receiver, `010`/`011` → NXDN96 receiver; reserved → do not tune.

### 7.3 Encrypted calls
The assignment does not say whether a call is encrypted. On the traffic channel, VCALL (SACCH/FACCH1, octet 7)
carries Cipher Type (§5.7) and Key ID; `encrypted` = Cipher Type ≠ 0 (already done). Encrypted calls stay muted
and are flagged, never decrypted. The user's "skip encrypted" filter can therefore act only after tuning: on the
first traffic-channel VCALL with Cipher Type ≠ 0, leave and lock out that (system, dst) for the rest of the call
(until its `_DUP` stops for Tr_hold + hang).

### 7.4 IDs
NXDN unit and group IDs are 16-bit numbers; emit them in `src` / `dst` as decimal numbers, as the DMR/P25 paths do,
with the same optional RadioID labelling the app already has. Special IDs (§5.7) are shown by name ("TC", "PSTN",
"all"). Type-D IDs: §8.4. No extra IDs (ESN, temporary/visitor IDs) are shown beyond what is on screen for other
protocols.

---

## 8. Type-D (IDAS distributed trunking) — what can be decoded

Facts from TS 1-E v1.1 (Type-D CAI) and TS 1-F v1.0 (procedures). Type-D has **no control channel**. Each repeater
of a site sends, on its own outbound, an **SCCH** in place of the SACCH. A radio monitors its *home repeater*; the
SCCH tells which repeater a call is on ("Go to Repeater") and which repeaters are free.

### 8.1 Frame
RF channel type `11` ("RTCH2"), same LICH layout as RTCH (§3.2: bits 4–3 `10` = 4-frame superframe SCCH with voice,
`00` = single SCCH with FACCH1, `01` = single SCCH with UDCH2/FACCH3; bits 2–1 steal flags as RTCH). Frame: FSW,
LICH, **SCCH 60 bits** (same position as SACCH), then VCH/FACCH1 as on RTCH. Same FSW, scrambler and seed as §3.3.
Traffic-channel VCALL/TX_REL on FACCH1 keep the Type-C layouts, but their 16-bit IDs are `prefix (5) ‖ ID (11)`.

### 8.2 SCCH coding (TS 1-E §4.5.1.1)
25 information bits → **CRC-7** x⁷ + x³ + 1 (0x09), register preset all ones, MSB first → 32 bits → 4 tail zeros
→ 36 → the same K = 5 rate ½ code → 72 → punctured with the **SACCH** matrix (G1 `111111`, G2 `110110`: drop
positions 5 and 11 of every 12 coded bits) → 60 → interleave 5 rows × 12 columns (the repo's `interleave(b, 12)`,
as SACCH). There is no SR octet: the structure field is inside the 25 bits.

### 8.3 SCCH message (25 bits = octets 0–2 and bit 7 of octet 3)
| Bits | Field |
|---|---|
| 0–1 (octet 0 bits 7–6) | Structure = message: `11` INFO1 (1/4, superframe head), `10` INFO2 (2/4), `01` INFO3 (3/4), `00` INFO4 (4/4, or the single SCCH outside a superframe) |
| 2 (octet 0 bit 5) | Area (anti-interference flag between neighbouring systems on the same frequency; 0 normal) |
| 3–24 | depends on the message, outbound (repeater → radios) below |

Outbound layouts (bit numbers continue from the table above):

| Message | Bits 3–7 (5) | Bits 8–12 (5) | Bits 13–23 (11) | Bit 24 |
|---|---|---|---|---|
| INFO4/INFO2 **Busy Repeater** (ID < 2041) | **Go to Repeater**: 1–30 repeater carrying this call, 31 = end of transmission, 0 with G/U = 1 = REG_COMM | home repeater / destination prefix | destination group or unit ID | G/U: 0 group, 1 unit |
| INFO4 **Idle Repeater** | repeater number 1 | repeater number 2 | 2046 | spare |
| INFO4 **Halt Repeater** (e.g. sending CW ID) | repeater number 1 | repeater number 2 | 2045 | spare |
| INFO4 **Free Repeater** | free repeater 1 | free repeater 2 | 2044 | spare |
| INFO4 **Site ID** | bits 3–4 site type (`01` wide, `10` middle, `11` narrow zone), bits 5–7 [U] | bits 8–12 site code (see Open question 4) | 2041 | spare |
| INFO3 | free repeater 1 | home repeater / source prefix | source unit ID | spare |
| INFO1 | free repeater 1 | free repeater 2 | bits 13–15 call option, bits 16–17 Cipher Type, bits 18–23 Key ID | spare |

Free repeater values: 0 = all busy, 1–30 = repeater number, 31 reserved. Prefix / home repeater: 0 = visitor prefix
(multi-system) or filler, 1–30 sub-group, 31 reserved. Unit/Group ID (11 bits): 0 null, 1–2000 normal, 2001–2040
reserved, 2041 Site ID, 2042 interconnect, 2043 session with TC, 2044 free repeater, 2045 halt, 2046 idle, 2047 all.
System ID (19 bits, in FACCH1/FACCH3 messages, not on SCCH) = integrator code (4) ‖ system code (15).

### 8.4 Following a Type-D site
- User table per site: **repeater number (1–30) → downlink Hz**. Without it, show only.
- Monitor one repeater (the home repeater, or scan the table). A Busy Repeater INFO4/INFO2 with G/U = 0 and Go to
  Repeater 1–30 → `grant` (call = group, dst = `prefix-ID`, channel = repeater number, `trunk = "nxdn-d"`); tune if
  the repeater has a frequency and it is not the current one. Go to Repeater = 31 → `release` for that destination.
- INFO1 Cipher Type ≠ 0 → `encrypted` (flag, stay muted).
- Site ID → `site` event (site type, site code). Idle/Halt/Free → status only.
- IDs: show as `prefix-ID` (e.g. `3-100`); in numeric fields use prefix·2048 + ID, which equals the 16-bit value
  the traffic-channel FACCH1 carries.

---

## 9. Test vectors (computed by the spec author's scratch script from the facts above; not committed)

These vectors are now unit tests in `plugins/channels/dmr/src/nxdn.rs`; see Implementation status.

Common: system G 5/17 (Location ID 0x005011), RAN 17, user channel table {677: 460 212 500 Hz, 316: 460 300 000 Hz}.

### 9.1 Scrambler and LICH
- PN, 182 bits: `272AC37A6E450AD3F6496FC9A9980C651A5FD163ACB3C4` (last 2 bits padding).
- LICH of an outbound normal CAC: 7-bit value 0x01, parity 0 → bits `0000 0010` → symbols before scrambling
  +3 +3 +3 +3 +3 +3 −3 +3, after scrambling **+3 +3 −3 +3 +3 −3 +3 −3**.

### 9.2 W1 — single-format SITE_INFO
- SR `91` (head of superframe, single, RAN 17).
- Layer 3: `18 00 50 11 49 01 93 00 00 00 00 00 00 00 01 2A 95 3C`.
- CRC-16 = `77E6`.
- 300 bits after puncturing, before interleaving:
  `CB20C4D8001AF60CC2ECA7839D15B80000000000000000000000002AEDBDBBD6A31DFCD086C`
- 300 CAC bits as sent (interleaved, before scrambling):
  `AE8019D7A00A82C00B0538034E7C03F274001E2100F321803612403AA0001D65C009803003C`
- LICH + CAC, 316 bits after scrambling (bits = dibits in order, sign bit first):
  `5D77A608B9DD8A82AA682B27388BEC76A9DA5482368BA071A902B492409A88221FEDE2A322322BC`
- Decoded: SITE_INFO, Location G 5/17; channel structure Bn 1, Gn 1, Pn 2, Mn 0, In 1; services multi-site, group
  registration, voice, data; no restrictions; channel mode; version 1; 2 adjacent sites; **1st control channel 677,
  2nd 316**. (Reading octets 16–17 alone gives 316: that is bug P2.)

### 9.3 W2 — dual format: VCALL_ASSGN + ADJ_SITE_INFO
- SR `51` (not head, dual, RAN 17).
- Layer 3: `04 80 22 03 E9 00 C8 12 A5 1B 00 50 12 09 3C 00 00 00`. CRC-16 = `7CBB`.
- 300 punctured: `2DE0DB4CF00562F075992780E75A1976E77487DC037D41AA7996AD4E00000000001DA550BFB`
- 300 sent: `02CC0094DB70A27CB02066707E303E2F25D11C32E5838DB507E869C2DE5D203A8940AF99981`
- 316 after scrambling: `5D770A44A09EF1F88AD4900266F8DC3A9407055334984501053785686962F67F22B2ABEA0D9BB01`
- Message 1: VCALL_ASSGN, **emergency**, conference (group) call, half duplex, **9600 bit/s EHR** (→ NXDN96), source
  1001, group 200, call timer 4 (60 s), **channel 677** → grant 460 212 500 Hz, NXDN96 receiver.
- Message 2: ADJ_SITE_INFO, one entry: G 5/18, site number 2, control channel 316.

### 9.4 W3 — dual format: CCH_INFO + IDLE
- SR `51`. Layer 3: `1A 00 50 11 82 A5 01 3C 00 10 00 00 00 00 00 00 00 00`. CRC-16 = `2B78`.
- 300 punctured: `2DE0C415801AF60CC4D9ADCEF60CAD4E000356000000000000000000000000000006F5994E0`
- 300 sent: `0FC00007F400E220000571002C76001F6D401423A00B640002B3400362A00124C400800A006`
- 316 after scrambling: `5D770748A00DDE88CA88202771888E7CAA374DC23C890089EC82803340A34A8203ACE6AA2208286`
- Decoded: CCH_INFO for G 5/17, flag Curr, control channel 1 = 677, control channel 2 = 316; then IDLE.

### 9.5 Cross-check with trunking.md D1
SR `45`, layer 3 `04 00 20 03 E9 00 C8 10 11 05 00 20 03 E9 00 C8 10 11` → CRC-16 `253E` (unchanged, still valid).

### 9.6 DFA arithmetic [U]
Channel Access Information `CC 00 00` → RCN 1, step 1250 Hz, base 400 MHz. A single-format VCALL_ASSGN
`04 00 20 03 E9 00 C8 11 2A 30 1F 40 00 00 00 00 00 00` → group 200 from 1001, call timer 4, bandwidth 1 (12.5 kHz),
OFN 0x2A30 → downlink **413 500 000 Hz**, IFN 0x1F40 → uplink 410 000 000 Hz.

### 9.7 Type-D SCCH
Busy Repeater INFO4: structure 00, area 0, Go to Repeater 5, destination prefix 3, group 100, G/U 0 → 25 bits
`0000010100011000011001000`, CRC-7 = `03`, 32 bits `05186403`; 60 punctured `005B48BE34B039B`; 60 sent
(interleaved) `609AD3B0C34C0B5`. Decoded: group `3-100` (numeric 6244) is on repeater 5.

### 9.8 Negative tests
- Any single bit of the 171 CRC-covered bits flipped after Viterbi → reject. (Channel errors before Viterbi: 2–3
  scattered bit errors in the 300 sent bits must still decode W1–W3.)
- A frame with LICH 0x08 or 0x18 (inbound long/short CAC, direction 0) → no CAC decode, no event.
- W1–W3 descrambled with the old repo sequence → CRC failure (proves P1 is fixed).

---

## 10. Open questions
1. **DFA** (§6.2): base-frequency code `100` (750 MHz in one source, absent in the other); meaning of step codes
   `00`/`01` and of the remaining Channel Access bits; whether DFA ever appears in a dual-format CAC. Needs the
   current NXDN TS 1-A (v2.x, not public) or a DFA capture.
   Still open: `dfa_hz` returns no frequency for base code `100` and step codes `00`/`01`; DFA is read
   only from single-format CACs.
2. Whether real systems send dual-format CACs at all: both reverse-engineering decoders read only the first message
   of a CAC. If dual messages exist on air, they will silently lose the second message — our decoder handles both.
   Still open for real systems; the decoder reads both halves when SR bit 6 is set
   (`worked_examples_w1_to_w3_messages`).
3. Restriction Information bits beyond v1.3 (one source decodes ratio and delay-extension fields in octet 10 and a
   short-data restriction bit); ignored here.
4. **Type-D Site ID**: the element definition says site code is 8 bits (1–250), the message figure draws it in
   octet 1 bits 7–3 (5 bits) with octet 0 bits 2–0 left blank. Candidate reading: site code = octet 0 bits 2–0 ‖
   octet 1 bits 7–3 (8 bits); one decoder reads only the 5 bits in octet 1. Show both until a capture settles it.
   Still open: the code shows both readings and keys the system by the 8-bit one (`Nxdn::scch`).
5. Type-D Idle Repeater "repeater number 1/2" semantics (own number vs. next free); the standard gives only the
   layout.
6. 0x17 (DST_ID_INFO / Digital Station ID) and vendor messages (PROP_FORM, 0x3F): layouts not public.
7. No off-air NXDN control-channel capture was available; all vectors are synthetic. The first real RCCH recording
   (NXDN48 and NXDN96) should go to `testdata/` with its decoded messages as the reference, and should be used to
   confirm the scrambler fix P1 end to end.
   Still open: no capture yet; the vectors run as synthetic unit tests only.

---

## Sources
Public standards (the implementer may read these):
- NXDN TS 1-A v1.3 (Nov 2011), Common Air Interface, © JVC KENWOOD and Icom, NXDN Forum: §4.3–4.6 (frame, FSW,
  post field, CAC coding figure 4.5-1, transmit order figures 4.5-8 to 4.5-12, CRC 4.5.5, scrambler 4.6 figure
  4.6-1), §5.2 (LICH tables 5.2-1/5.2-2), §6.2–6.5 (formats, SR, message list table 6.4-12, message figures
  6.4-31/32/38/39/41/43/50/53–58, elements 6.5.2–6.5.40). Copy read from
  https://www.qsl.net/k/kb9mwr/projects/dv/nxdn/NXDN-TS-1-A_v0103.pdf
- NXDN TS 1-C v1.3, Trunking Procedures (Type-C): composite control channel §5.1.2, multiple control channels
  §5.1.3, timer table (Tr_dup, Tr_hold). https://www.qsl.net/k/kb9mwr/projects/dv/nxdn/NXDN-TS-1-C_v0103.pdf
- NXDN TS 1-E v1.1 (June 2012), Common Air Interface (Type-D): SCCH coding §4.5.1.1, LICH table 5.2-2, SCCH
  formats §6.2–6.3, SCCH messages §6.5, elements §6.6. https://www.qsl.net/k/kb9mwr/projects/dv/nxdn/NXDN-TS-1-E_v0101.pdf
- NXDN TS 1-F v1.0, Trunking Procedures (Type-D): home/free repeater model (overview only).
  https://www.qsl.net/k/kb9mwr/projects/dv/nxdn/NXDN-TS_1-F_v0100.pdf

Reverse-engineering sources (GPL; read by the spec author only, facts restated in own words, nothing copied):
- DSD-FME, https://github.com/lwvmobile/dsd-fme @ 8c21246: `src/nxdn_deperm.c` (scrambler, CAC puncture and 12×25
  permutation, CRC-16 residue form), `src/nxdn_element.c` (message dispatch and field offsets for SITE_INFO,
  CCH_INFO, ADJ_SITE_INFO, SRV_INFO, VCALL_ASSGN; DFA channel-access fields and assignment layout),
  `src/p25_frequency.c` (DFA base/step tables), `include/nxdn_const.h`.
- SDRTrunk, https://github.com/DSheirer/sdrtrunk @ 9fbbbbe: `module/decode/nxdn/layer1/Frame.java`,
  `layer2/{Interleaver,Scrambler,LICH}.java`, `layer3/coding/{NXDNCRC,PunctureProvider*}.java`,
  `layer3/NXDNMessageType.java`, `layer3/broadcast/{SiteInformation,ServiceInformation,ControlChannelInformation,
  AdjacentSiteInformation}.java`, `layer3/call/{VoiceCallAssignment,Call,CallControl}.java`,
  `layer3/mobility/{GroupRegistration,GroupRegistrationResponse}.java`, `layer3/type/{ChannelAccessInformation,
  LocationID,LocationCategory,Bandwidth,CallTimer,ChannelNotification}.java`, `channel/NXDNChannel{DFA,Lookup}.java`,
  `layer3/scch/{SCCH,SiteID}.java`.
