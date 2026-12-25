# Spec: trunked-radio following (DMR Tier III, Capacity Plus, Connect Plus, Hytera XPT, P25 Phase 1, NXDN) and location data (LRRP, ETSI NMEA/LIP)

- **Spec author:** a spec author (clean room). **Must not implement this spec.** The implementer reads this document,
  the public standards named below and this repo; never the GPL decoders listed under Sources.
- **Sources:** see [Sources](#sources) at the end; each one also has a row in `KNOWLEDGE.md` § Provenance.

Conventions used everywhere below:
- **Bit numbers** count from the first transmitted bit of octet 0 (its most significant bit) as bit 0. "Bits 16–27"
  is a 12-bit field whose first bit is the MSB of octet 2. Values are MSB first.
- A **CSBK** here is the 12-octet BPTC(196,96) payload as `Dmr::data` already has it: octets 0–9 plus a CRC-CCITT
  in octets 10–11 (the repo's `crc_ccitt`, XOR the data-type mask). Octet 0 = LB (bit 0), PF (bit 1), CSBKO (bits
  2–7); octet 1 = FID. Values "0x30" etc. are the 6-bit CSBKO.
- **LCN** = logical channel number (one RF carrier, i.e. one repeater). **LSN** = logical slot number (one TDMA slot):
  LSN = 2·(LCN − 1) + slot, slot ∈ {1, 2}; so LCN = (LSN + 1) / 2 rounded down, slot = 2 − (LSN mod 2).
  **LPCN** = DMR Tier III logical physical channel number (one carrier).
- "Downlink" = what the base transmits and we listen to. Every frequency in an event is a downlink in Hz.
- **[U]** marks a field that comes only from reverse engineering, or where sources disagree. Treat it as a hint:
  decode it, show it, never let it alone trigger a retune unless the text says so.

## Implementation status
- **Implemented in:** `plugins/channels/dmr/src/`: `trunk_dmr.rs` (Tier III, Cap+, Con+, XPT CSBK and Short LC fields), `dmr.rs` (CACH Short LC, MBC, rate ¾ and confirmed data, IP data, UDT, vendor LCs, learned LPCN table, trunk event repeat filter), `fec.rs` (Hamming (17,12), CRC-8, CRC-9, rate ¾ trellis), `lrrp.rs` (IPv4/UDP full and compressed, LRRP, UDT NMEA), `p25.rs` (Phase 1 trunking), `nxdn.rs` (RCCH; see `docs/specs/nxdn-cc.md`), `synth.rs` (encoders). Follower: `crates/sdr-session/src/trunk.rs`; UI: `crates/sdr-app/src/ui/trunk.rs`, `talkgroups.rs`. Demo: `tier3_site`, `capplus_site`, `p25_site` in `plugins/devices/demo/src/scenes.rs` (the Tier III site also sends the LRRP report). Golay words are decoded by the vocoder crate's syndrome decoder (`sdr_vocoder::fec::golay24_decode`, commit d7905fb).
- **Done:** §2.2 state machine (Idle/Tuning/Following/Hang, tune timeout, hang, preemption, grant queue); §3 Tier III incl. Short LC, MBC/CG_AP, C_ALOHA, C_BCAST, P_CLEAR, the 0x38 clash; §4.2, §4.3, §4.5, §4.6 Cap+ and Con+; §5 XPT; §6.1 P25 0x00, 0x02 (both halves), 0x03, 0x04, 0x06, IDEN offsets, deferred grants; §6.2 LC 0x02, TDULC 0x0F; §7 NXDN Type-C and Type-D; §8 IP/UDP, LRRP, UDT NMEA; §10.2 events and fields.
- **Partial:** §9: the follower ranks only emergency above the rest (`Follower::grant_allowed`). The user's lockouts and priorities (`Rule`, `rank` in `lib.rs`) decide playback, not which grant is followed. Hold, kind filters and allow-list are not implemented. §6.1: IDENs are cleared when the site changes, not stored per site key. §10.4 demo: no Con+, XPT or NXDN Type-C site.
- **Not implemented:** §3.6 item 4 (fixed Tier III plan); §4.4 Cap+ neighbour list; P25 0x08/0x09, 0x14 and the fields of manufacturer TSBKs (Motorola and L3Harris ones are named only); Tier III vendor FIDs (§12.7).
- **Real sites:** a Capacity Max site recorded off air sends every CSBK with a checksum that is not the standard one; a CSBK whose CRC fails is read once the identical block repeats within 10 s (SDRTrunk's rule, per opcode and residual there).
- **Deviations from this spec:** channel tables (§10.2) are not in the decoder `Settings`; they live in `Follower::tables`, filled by the user or from a DSD+ `.frequencies` file (`parse_frequencies`).
- **Tests:** `trunk_dmr.rs`: `t1_tv_grant`, `t2_mbc_absolute_grant`, `t3_t4_t5_aloha_bcast_clear`, `opcode_0x38_by_tier`, `c1_c2_capplus_site_status`, `n1_n2_connect_plus_grants`, `x1_x2_xpt`, `short_lc_contents`. `fec.rs`: `short_lc_vectors_t6_t7_c3`, `crc9_and_rate34_trellis_round_trip`, `trellis34_matches_sdrtrunk`, `trellis34_vector_from_p25rs`. `dmr.rs`: `confirmed_block_crc9_vectors`, `rate_1_confirmed_block`, `csbk_alert_check_emergency`, `vendor_voice_lc_addresses`, `repeated_csbk_with_odd_checksum`, `repeated_terminators_report_one_call`. `lrrp.rs`: `l1_lrrp_location`, `l2_ipv4_udp_and_l4_compressed_header`, `l5_short_nmea`, `requests_and_unknown_tokens_do_not_invent_positions`, `lrrp_requests_from_sdrtrunk`, `lip_short_report`, `lip_long_report`. `p25.rs`: `trunking_vectors_p1_to_p7`, `tables_match_sdrtrunk`, `trellis_vector_from_p25rs`, `vendor_tsbks_are_named_once`. `tests.rs`: `dmr_tier3_control_channel_and_lrrp`, `lrrp_packet_vectors_l1_l2_l3`, `capacity_plus_rest_channel`, `p25_control_channel`, `nxdn_type_c_control_channel`. `crates/sdr-session/src/trunk.rs`: `follows_a_grant_on_a_second_receiver_and_comes_back`, `busy_grants_wait_unless_they_outrank_the_call`, `rest_channel_moves_the_control_receiver`, `outside_the_capture_retunes_and_returns`. `crates/sdr-app/tests/ui_render.rs`: `trunked_call_followed_on_the_demo`.
- **`shortcut:` limits in the code:**
  - `trunk_dmr.rs`: XPT site status [U] (no usable second source); Con+ octet 9 = 3 for a private call from one capture; Cap+ continuation blocks joined per §4.2 only. Cap+, Con+ and vendor Short LC fields are checked against SDRTrunk.
  - `dmr.rs`: Hytera private-call IDs cut to 16 bits; RS(12,9) only checks; UDT appended-block CRC not checked; XPT state 3 with address 0 = repeater not present [U]; ISO-8859 parts read as Latin-1. Rate 1 data, the CRC-9 masks and the vendor voice LCs are checked against SDRTrunk's test vectors.
  - `p25.rs`: the 64th NID bit is sent as 0; Motorola and L3Harris TSBKs are named, their fields not read. The Hamming (10,6) and trellis tables match SDRTrunk's.
  - `lib.rs`: a call is ranked per block (~85 ms), so a late-joined call keeps the previous call's rank until its IDs are heard.
  - `crates/sdr-session/src/trunk.rs`: a call whose end was missed is dropped after 60 s without events; DSD+ files take the TX column as downlink.

---

## 1. What is already decoded in `plugins/channels/dmr` (reuse, do not redo)

| Piece | Where | State |
|---|---|---|
| DMR burst, slot type (Golay 20,8), BPTC(196,96), CSBK CRC check with mask 0xA5A5, data header with mask 0xCCCC, voice LC header / terminator (RS(12,9) + masks), embedded LC, CACH TACT (Hamming 7,4) | `dmr.rs` (`Dmr::burst`, `data`, `csbk`, `data_header`, `lc`) | done |
| Tier II CSBK names (0x04, 0x05, 0x07, 0x26, 0x38, 0x3D) | `Dmr::csbk` | done; see §3.6 for the 0x38 clash |
| Unconfirmed rate ½ data blocks, CRC-32 (`crc32_dmr`), defined/raw short data text | `Dmr::data`, `data_done`, `text_of` | done |
| Confirmed data, rate ¾, rate 1, MBC, Short LC in CACH | — | **not done** (marked `shortcut:` in `dmr.rs`) |
| GPS Info full LC (FLCO 8) → `Gps` | `gps_of` | done |
| P25 NID, TSDU of 1–3 TSBKs (rate ½ trellis, CRC), opcodes 0x00, 0x02 (first half only), 0x04, 0x2C, 0x34, 0x3A, 0x3B, 0x3C, 0x3D; `idens[16]` = (base, spacing); `Digital.channel` and `Digital.freq_hz` | `p25.rs` (`P25::tsbk`, `freq`) | done; gaps in §6 |
| P25 LDU1 link control (LCO 0x00, 0x03), TDU/TDULC end a call | `P25::link_control` | done |
| NXDN LICH, SACCH, FACCH1, traffic VCALL (0x01) / TX_REL (0x08) | `nxdn.rs` | done; control channel (RCCH/CAC) **not done** |
| Encoders for tests/demo: `lc_block`, `crc_block`, `data_burst`, `cach`, `p25::tsbk`, `tsbk_encode`, `p25_control`, `facch1_encode`, `sacch_encode` | `dmr.rs`, `p25.rs`, `nxdn.rs`, `synth.rs` | done |

This table is the state before the trunking work. Since then, confirmed data, rate ¾, MBC,
Short LC in CACH, the NXDN control channel and rate 1 data are done.

Data types (TS 102 361-1 table 9.22): 0 PI header, 1 voice LC header, 2 terminator with LC, 3 CSBK, **4 MBC header,
5 MBC continuation**, 6 data header, 7 rate ½ data, **8 rate ¾ data**, 9 idle, **10 rate 1 data**, 11 unified single
block data. CRC masks (table B.21): MBC header 0xAAAA; MBC continuation none; confirmed-data CRC-9 masks: rate ½
0x0F0, rate ¾ 0x1FF, rate 1 0x10F; USBD 0x3333.

---

## 2. Common model: following a trunked call

### 2.1 Roles
- **Control receiver:** sits on the control channel (DMR TSCC, P25 control channel, NXDN RCCH, Con+ control channel)
  or, for the "rest channel" systems without a dedicated control channel (Capacity Plus, XPT, NXDN Type-D), on the
  current rest/free/home repeater. It never leaves in two-receiver mode.
- **Voice receiver:** a second digital channel in the same capture (preferred; see PLAN "trunk following on a
  second receiver inside the same capture") or, in single-receiver mode, the same receiver retuned.

### 2.2 State machine (per voice receiver)

| State | Enter when | Leave when |
|---|---|---|
| `Idle` | start; call ended | a grant/activity passes the filter (§9) → `Tuning` |
| `Tuning` | grant accepted: set frequency and slot | first sync of the expected protocol on the slot → `Following`; nothing within `tune_timeout` (default 1 s) → `Idle` (mark LCN "no signal") |
| `Following` | voice or data heard for the call | release signal (table below) → `Hang`; no burst for the call for `hang` → `Idle`; a higher-priority grant elsewhere and preemption allowed → `Tuning` |
| `Hang` | release signalled, or end-of-transmission without release | new voice for the **same** talkgroup on the same channel → `Following`; `hang` elapsed → `Idle` (single-receiver mode: retune to control/rest) |

`hang` default 2 s, configurable 0–10 s. Rationale: Tier III quasi-transmission trunking holds the channel for
TV_Hangtime (1–60 s, system-defined); NXDN Tr_hold is 0–10 s (default 1 s) for groups and 0–30 s (default 7 s) for
individual calls; P25 and Cap+ do not announce the hang on air.

Release signals per protocol:

| Protocol | Release on the voice channel | Release seen on the control channel |
|---|---|---|
| DMR Tier III | P_CLEAR (0x2E) addressed to ALLMSI, our TG, or our unit; terminator with LC then idle | grant to another call on our LPCN+slot |
| Capacity Plus | terminator with LC, then the slot goes idle; site status (§4.2) no longer lists our LSN | site status without our LSN |
| Connect Plus | Terminate Channel Grant (FID 0x06, 0x0C) | — |
| XPT | terminator; site status shows our LSN idle | — |
| P25 | TDULC with LCO 0x0F (call termination) or TDU after the last LDU2 | grant updates for our TG stop |
| NXDN Type-C | TX_REL (0x08), DISC (0x11) on FACCH1/SACCH | — |

**Late entry** (joining a call already in progress) needs no special state: every system repeats something that says
"TG x is on channel y" while the call lasts — Tier III TV_GRANT with Late_Entry = 1, P25 GRP_V_CH_GRANT_UPDT, NXDN
VCALL_ASSGN_DUP (every Tr_dup, nominally 0.5 s), Cap+ site status, XPT site status. Treat a repeat for the call
already being followed as a refresh (no retune). Tier III: a radio that left a call on purpose must not be pulled
back by Late_Entry = 1 grants; for us that means "a TG the user skipped stays skipped until it changes channel".

### 2.3 Identity of a system
Channel tables, idens and priorities are stored per **system key**:

| Protocol | System key | From |
|---|---|---|
| DMR Tier III | MODEL + NET (+ SITE for per-site tables) | C_SYS_Parms Short LC, C_ALOHA / C_BCAST SYScode |
| Capacity Plus | colour code + user-named site; site number from the rest-channel Short LC | §4 |
| Connect Plus | NET + SITE from Short LC opcode 9/10 [U widths] | §4.6 |
| XPT | colour code + user name | — |
| P25 | WACN + SYSID (+ RFSS + SITE) | NET_STS_BCST, RFSS_STS_BCST |
| NXDN Type-C | Location ID (category, system code, site code) + RAN | SITE_INFO, SR field |

---

## 3. DMR Tier III (ETSI TS 102 361-4 V1.12.1)

### 3.1 Channel roles and the CACH
- A **TSCC** (trunk station control channel) is one or both slots of a carrier. Outbound sync = BS data sync.
  Dedicated TSCCs never carry traffic; *composite* TSCCs may revert to payload when all others are busy; a
  *TSCCAS* (alternate slot) may run on the other slot.
- On a TSCC carrier the CACH continuously carries the **C_SYS_Parms** Short LC; on a carrier where both slots are
  payload it carries **P_SYS_Parms** (any other SLC is allowed on payload too, but never C_SYS_Parms).
- One Short LC needs four CACH bursts (120 ms). The Common_Slot_Counter (0–511) increments each C_SYS_Parms and
  wraps.

### 3.2 Short LC in the CACH (TS 102 361-1 §7.1.4, B.2.3, B.3.3, B.3.7) — new decoder work
- CACH = 24 bits: 7 TACT bits at positions 0, 4, 8, 12, 14, 18, 22 (as in `TACT_POS`) and 17 payload bits at the
  other 17 positions, in increasing position order.
- TACT (after Hamming 7,4) = AT, TC, LCSS (2 bits). LCSS: 1 = first fragment, 3 = continuation, 2 = last fragment,
  0 = single-fragment (not used by Short LC). A Short LC = first, continuation, continuation, last: 4 × 17 = 68 bits.
  The two slots share the CACH, so collect fragments per carrier, not per slot.
- **De-interleave:** transmit bit k (0–67, in reception order) is matrix row k mod 4, column k div 4. The 4 × 17
  matrix: rows 0–2 = 12 information bits + 5 Hamming (17,12,3) parity bits; row 3 = even column parity of rows 0–2.
- **Hamming (17,12,3)** (B.3.3, g(x) = x⁵ + x² + 1 shortened): parity contribution of information bit i (i = 0 is the
  first bit of the row): 11011, 11111, 11101, 11100, 01110, 00111, 10001, 11010, 01101, 10100, 01010, 00101. Fits
  the repo's `Code` struct as `HAMMING_17_12` (k = 12, r = 5). Correct each row, then check the column parity.
- The 36 information bits = Short LC (28 bits) ‖ CRC-8. **CRC-8**: generator x⁸ + x² + x + 1, initial 0, no
  inversion, over the 28 bits MSB first (the repo's `crc(bits, 0x07, 8, 0)`).
- Short LC = SLCO (bits 0–3) ‖ 24 bits of data.

| SLCO | Name | Bits 4–27 |
|---|---|---|
| 0 | Null | — |
| 1 | Activity Update (TS 102 361-2 §7.1.3.2) | TS1 activity (4), TS2 activity (4), TS1 hashed address (8), TS2 hashed address (8) |
| 2 | C_SYS_Parms | MODEL (2), NET+SITE (12) = the 14 MSBs of C_SYScode, Reg (1), Common_Slot_Counter (9) |
| 3 | P_SYS_Parms | MODEL (2), NET+SITE (12), payload channel type (1: 0 normal, 1 composite control channel), Common_Slot_Counter (9) |
| 8 | Hytera XPT (§5.3) when bits 4–11 = 0x68 [U] | — |
| 9 / 10 | Connect Plus traffic / control channel (§4.6) [U] | — |
| 15 | Capacity Plus rest channel (§4.3) when bits 4–11 = 0x10 [U] | — |
| 12–15 | manufacturer selectable (TS 102 361-4 table B.2) | — |

Activity IDs (per slot): 0 none, 2 group CSBK, 3 individual CSBK, 8 group voice, 9 individual voice, 10 individual
data, 11 group data, 12 emergency group voice, 13 emergency individual voice; others reserved. **Hashed address** =
CRC-8 (same polynomial, initial 0) over the 24-bit destination address. Useful on any DMR carrier (Tier II too) to
see which TG is active without decoding the slot.

### 3.3 System Identity Code (C_SYScode, 16 bits; §6.3.2.2.1.1)

| MODEL (bits 15–14) | Name | NET | SITE | PAR |
|---|---|---|---|---|
| 00 | Tiny | 9 bits (bits 13–5) | 3 bits (4–2) | 2 bits (1–0) |
| 01 | Small | 7 bits (13–7) | 5 bits (6–2) | 2 |
| 10 | Large | 4 bits (13–10) | 8 bits (9–2) | 2 |
| 11 | Huge | 2 bits (13–12) | 10 bits (11–2) | 2 |

(Bits numbered 15 = MSB here.) PAR identifies one of up to two TSCCs at a site and is missing from the CACH copy.
Some decoders display NET + 1 and SITE + 1 and split SITE further by DMRLA (registration area); show the raw values
and the 4-hex-digit SYScode.

### 3.4 Outbound TSCC PDUs (FID 0x00)

Grant layouts (all FID 0, octets 0–9; bits 16 onwards):

| CSBKO | Alias | Bits 16–27 | 28 | 29 | 30 | 31 | 32–55 | 56–79 |
|---|---|---|---|---|---|---|---|---|
| 0x30 | PV_GRANT (private voice) | LPCN | slot (0 = TS1, 1 = TS2) | reserved | emergency | offset timing | target (called MS or gateway) | source |
| 0x31 | TV_GRANT (talkgroup voice) | LPCN | slot | Late_Entry | emergency | offset timing | talkgroup | source |
| 0x32 | BTV_GRANT (broadcast TG voice) | LPCN | slot | Late_Entry | emergency | offset timing | talkgroup | source |
| 0x33 / 0x37 | PD_GRANT single / multi item (private data) | LPCN | slot | HI_RATE (1 = dual-slot data) | emergency | offset timing | target | source |
| 0x34 / 0x38 | TD_GRANT single / multi item (TG data) | LPCN | slot | HI_RATE | emergency | offset timing | talkgroup | source |
| 0x35 | PV_GRANT_DX (duplex private voice) | LPCN | slot | reserved | emergency | call direction (0 = target is called MS) | target | call partner |
| 0x36 | PD_GRANT_DX (duplex private data) | LPCN | slot | HI_RATE (0) | emergency | call direction | target | call partner |

LPCN values: 0 = invalid; 1–4094 = a logical channel (single-block CSBK); **4095 = absolute frequencies follow** in
an appended MBC block (§3.5). Duplex grants always use offset timing. A target of ALLMSID (0xFFFFFF), ALLMSIDZ
(0xFFFFFE) or ALLMSIDL (0xFFFFFD) is an all-call.

Other TSCC PDUs:

| CSBKO | Alias | Fields (bits) |
|---|---|---|
| 0x19 | C_ALOHA | 16 reserved; 17 TSCCAS present; 18 site timeslot-synchronised; 19–21 version; 22 offset timing; 23 active network connection; 24–28 mask; 29–30 service function; 31–34 NRand_Wait; 35 Reg; 36–39 backoff; **40–55 C_SYScode**; 56–79 MS address (0 = none) |
| 0x28 | C_BCAST | **16–20 Announcement_type**; 21–34 Broadcast Parms 1 (14); 35 Reg; 36–39 backoff; **40–55 C_SYScode**; 56–79 Broadcast Parms 2 (24) |
| 0x39 | C_MOVE (TSCC moved) | 16–24 reserved; 25–29 mask; 30–34 reserved; 35 Reg; 36–39 backoff; 40–43 reserved; **44–55 LPCN of the new TSCC** (4095 = MV_AP block follows); 56–79 MS address |
| 0x1C | C_AHOY | poll; ignore for following |
| 0x20–0x23 | acknowledgements | ignore for following |
| 0x1A / 0x1B | UDT header (C_UDTHD/C_UDTHU) | see §8.5 (may carry NMEA or LIP location) |

**C_BCAST Announcement_type** (5 bits) and the two parameter fields:

| Type | Alias | Parms 1 (14 bits) | Parms 2 (24 bits) |
|---|---|---|---|
| 0 | Ann_WD_TSCC (announce/withdraw TSCC) | reserved 4, colour code CH1 4, colour code CH2 4, AW_FLAG1 1 (0 add, 1 withdraw), AW_FLAG2 1 | BCAST_CH1 LPCN 12, BCAST_CH2 LPCN 12 (0 = CHNULL) |
| 1 | CallTimer_Parms | T_EMERG_TIMER 9, T_PACKET_TIMER 5 | T_MS-MS_TIMER 12, T_MS-LINE_TIMER 12 (seconds; 0 = MS default; all-ones = infinite) |
| 2 | Vote_Now | 14 MSBs of the assessed TSCC's SYScode | info-valid 1, active connection 1, confirmed priority 3, adjacent priority 3, reserved 4, CH_VOTE LPCN 12 |
| 3 | Local_Time | day 5, month 4, UTC offset hours 4, offset sign 1 | hours 5, minutes 6, seconds 6, day of week 3, offset fraction 2 (0/15/30/45 min), reserved 2 |
| 4 | MassReg | reserved 5, Reg_Window 4, Aloha mask 5 | MS address |
| 5 | **Chan_Freq** (announce LPCN ↔ frequency) | reserved | reserved 12, **CH_ADJ = LPCN being announced** 12; always an MBC with a BC_AP block (§3.5) |
| 6 | Adjacent_Site | 14 MSBs of the neighbour SYScode | info-valid 1, active connection 1, confirmed priority 3, adjacent priority 3, reserved 4, CH_ADJ = neighbour's LPCN 12 |
| 7 | Gen_Site_Params | reserved | current site information 8, reserved 8, network information 8 |
| 30, 31 | manufacturer specific | | |

Ann_WD_TSCC may also be an MBC with absolute frequencies (one TSCC). Vote_Now and Ann_WD_TSCC with LPCN 4095 append
VN_AP / BC_AP blocks of the same shape as CG_AP.

### 3.5 Multi Block Control (MBC) and absolute channel parameters
- An MBC = header (data type 4, LB = 0, CRC with mask 0xAAAA over its 10 octets) + 0–2 intermediate blocks + a last
  block (data type 5, LB = 1). Intermediate blocks have no CRC; the last block's CRC-CCITT (no mask) covers the 10
  octets of every continuation block (header excluded), concatenated in order. Blocks are sent back-to-back on one
  slot. For trunking only header + one last block occurs.
- **CG_AP / MV_AP / VN_AP / BC_AP last block** (bits of that block): 0 LB = 1; 1 PF; 2–7 CSBKO (same as the header);
  8–11 reserved (BC_AP: bits 8–15 reserved instead of the next field); 12–15 **colour code of the destination
  channel**; 16–19 Cdeftype; 20–21 reserved; 22–79 CdefParms; 80–95 CRC.
- **CdefParms, Cdeftype 0** (58 bits): CHAN (LPCN) 12, TXMHz 10, TXKHz 13, RXMHz 10, RXKHz 13. Other Cdeftypes are
  reserved: ignore.
  - MS transmit (uplink) = TXMHz MHz + TXKHz × 125 Hz; **MS receive (our downlink) = RXMHz MHz + RXKHz × 125 Hz**.
  - Valid range 50–999 MHz; KHz fields 0 … 7999 (0 … 999 875 Hz).
- Every absolute PDU (grant, C_MOVE, Chan_Freq announcement) also teaches **LPCN → (downlink, uplink, colour code)**:
  store it in the system's channel table so later single-block grants for that LPCN resolve.

### 3.6 LPCN → frequency, in order of preference
1. Absolute parameters in the same PDU (CG_AP/MV_AP).
2. The learned table from earlier absolute PDUs and C_BCAST Chan_Freq.
3. A user table per system: LPCN → downlink Hz (Annex C "flexible channel plan").
4. A user "fixed channel plan" (Annex C.1.1.2): MS Tx = f_base + (LPCN − 1) × separation; MS Rx = MS Tx − split when
   the plan says "MS Tx is high", + split when "MS Tx is low". Separation codes 0–7 = 5, 6.25, 10, 12.5, 15, 20, 25,
   30 kHz; split 0–50 MHz in 2.5 kHz steps. Downlink = MS Rx.
5. Otherwise emit the grant with `freq_hz` = none; the follower cannot tune.

Clash to fix while adding this: `Dmr::csbk` names (FID 0, 0x38) "BS outbound activation" (Tier II). On a carrier
whose CACH carries C_SYS_Parms/P_SYS_Parms, 0x38 is TD_GRANT_MI. Decide by "this carrier is Tier III" (an SLC 2 or 3
was heard, or a C_ALOHA was seen).

### 3.7 Payload channel PDUs (outbound, on the voice carrier)

| CSBKO | Alias | Meaning for us |
|---|---|---|
| 0x30–0x38 | P_GRANT | same layout as the TSCC grant: either announces the current call before its first transmission (same values) or **swaps** the call to another channel (new LPCN/slot, all other fields kept) → retune |
| 0x2E | P_CLEAR | bits 16–27 LPCN to go to (**0 = back to the TSCC last confirmed**; 4095 = MBC); 28–30 reserved; 31 G/I (1 = target is a TG); 32–55 target (ALLMSI 0xFFFED4 = everyone, then G/I = 0); 56–79 source (TSI 0xFFFECA). Ends the call |
| 0x2F | P_PROTECT | ignore |

The voice itself is ordinary TS 102 361-2 voice (voice LC header, embedded LC, terminator with LC); the existing
call tracking in `Dmr` applies unchanged. On a Tier III payload channel the source/destination of the voice LC must
match the grant; if they differ, a new call started on that slot.

### 3.8 Call following, Tier III
1. On the TSCC, decode C_SYS_Parms, C_ALOHA, C_BCAST (learn TSCC list, neighbours, Chan_Freq table, call timers).
2. On TV_GRANT/BTV_GRANT/PV_GRANT (and data grants if data following is on): resolve LPCN (§3.6), apply the filter
   (§9), tune to the downlink, listen on slot = bit 28 + 1.
3. Follow; on P_GRANT swap retune; on P_CLEAR → `Hang` (LPCN 0) or retune (LPCN ≠ 0); on C_MOVE (control receiver)
   retune the control receiver.
4. Late_Entry = 1 grants refresh the call (§2.2).

Timers worth showing (Annex A): TV_Hangtime 1–60 s, TV_Item 10–60 s, TD_Hangtime 1–60 s, T_MS-MS 1–4094 s.

Addresses (Annex A.4): gateways 0xFFFEC0–0xFFFED7 (PSTNI C0, PABXI C1, LINEI C2, IPI C3, SUPLI C4, SDMI C5, REGI C6,
MSI C7, DIVERTI C9, TSI CA, DISPATI CB, STUNI CC, AUTHI CD, GPI CE, KILLI CF, PSTNDI D0, PABXDI D1, LINEDI D2,
DISPATDI D3, ALLMSI D4, IPDI D5, DGNAI D6, TATTSI D7), ALLMSIDL 0xFFFFFD, ALLMSIDZ 0xFFFFFE, ALLMSID 0xFFFFFF,
ADRNULL 0. Show them by name instead of as numbers.

Not covered: Motorola Capacity Max and other vendor Tier III variants (FID ≠ 0 CSBKs on a Tier III TSCC): show as
"csbk opcode n (feature set f)" as today.

---

## 4. Motorola Capacity Plus and Connect Plus (no public specification)

Everything in this section comes from reverse engineering (see Sources). Field positions marked [U] differ between
sources or are unexplained. Motorola's feature set ID is **0x10** for Capacity Plus / Capacity Max and **0x06** for
Connect Plus.

### 4.1 Capacity Plus model
- Single-site: up to 8 repeaters (LCN 1–8 → LSN 1–16). No dedicated control channel. One idle slot is the **rest
  channel** (given as an LSN). Idle radios sit on the rest channel.
- The rest channel transmits **Site Status** CSBKs (§4.2) listing every active LSN and its talkgroup, and the CACH
  of every Cap+ carrier carries a **rest channel** Short LC (§4.3).
- A call starts **on the rest channel itself**; the system then moves the rest channel to another idle slot and
  announces the new rest LSN. There is no grant message: activity appears in the site status.
- LCN → frequency is **never sent over the air**: the user supplies a table LCN → downlink Hz per site. Both slots
  of an LCN share the frequency.
- Multi-site (Linked Capacity Plus): adds a neighbour list (§4.4) and a wide-area voice LC (§4.5).

### 4.2 Site Status CSBK (FID 0x10, CSBKO 0x3E)
- Bits 16–17 **segment / fragment indicator**: 3 = single block, 2 = first of several, 1 = last, 0 = middle.
- Bit 18 = slot this CSBK was sent in [U]; **bits 19–23 rest LSN** (5 bits, as SDRTrunk reads it).
- From bit 24 a variable list (all on the concatenated message):
  1. Octet: activity bitmap for LSN 1–8 (MSB = LSN 1). For each set bit, in order, one octet = the **talkgroup**
     (8 bits) active on that LSN.
  2. Octet: activity bitmap for LSN 9–16, followed by one TG octet per set bit. The octet is always there
     (SDRTrunk).
  3. Octet: private/data flag; its first bit set (0x80 or 0x90 seen) means a private/data bitmap follows.
  4. Octet: bitmap of LSN 1–8 carrying private or data calls, then one **16-bit target radio ID** per set bit
     (SDRTrunk reads no bitmap for LSN 9–16).
- **Multi-block**: when the list does not fit, segments 2 → 0 … → 1 follow on the same slot; each continuation
  contributes its **octets 3–9** (7 octets), appended after the 10 octets of the first block. Parse the activity list
  only once the last segment arrived; show "active, TG not yet known" before that.
- Talkgroup IDs are 8 bits and radio IDs 16 bits here; voice LCs on the traffic channel carry the full 24-bit fields
  (§4.5), whose upper bits are normally 0. Store tables by the 8/16-bit value.

### 4.3 Rest channel Short LC (SLCO 15, bits 4–11 = 0x10)
Bits 12–14 unknown; **bits 15–19 rest LSN**; **bits 20–24 site number** (both as SDRTrunk reads them); bits 25–27
unknown. Carried on every carrier of the site, so a voice receiver always knows where the rest
channel went.

### 4.4 Neighbour list CSBK (FID 0x10, CSBKO 0x3B) [U]
Bits 16–17 fragment indicator; 19–23 rest LSN; 24 asynchronous flag; 25–28 this site number; 29–31 neighbour
count; then up to six (neighbour site 4 bits, neighbour rest LSN 4 bits) pairs at bits 32 + 8·i.

### 4.5 Cap+ voice link control (full LC with FID 0x10)
- FLCO 0 group voice, FLCO 3 private voice: same address positions as the standard LC (bits 24–47 target, 48–71
  source); bits 16–23 are Motorola service options (bit 17 of the LC, 0x40 in octet 2, = encrypted, as in the
  standard LC already decoded) [U for the other option bits].
- FLCO 4 wide-area (Linked Cap+) group voice: bits 16–23 service options; 24–39 unknown; **40–47 talkgroup (8
  bits)**; 48–50 unused; **51–55 rest LSN**; **56–71 source radio (16 bits)** [U].
- FLCO 0x10 Capacity Max group voice: the standard layout (SDRTrunk). FLCO 0x20 / 0x23 (group / private with
  "RAS"), 0x21 encryption parameters, other Capacity Max variants: show, do not interpret [U].
- Existing `Dmr::lc` already accepts FLCO 0/3 for any FID ("manufacturer feature sets keep this layout"): keep that.

Other FID 0x10 CSBKs seen: 0x1F/0x20 call alert / ack, 0x29/0x2A enhanced data revert window announcement / grant
(target radio 16 bits at bits 24–39, window 40–47, superframe 48–55), 0x3C unknown, **0x3D Cap+ preamble** (bit 17
TG/radio flag, bits 18–22 blocks to follow, target 16 bits at 40–55, source 16 bits at 64–79) [U].

### 4.6 Connect Plus
- Has a **dedicated control channel** (both slots of one repeater) and traffic repeaters; LCN → frequency from a user
  table (LCN 1–15).
- Short LC opcode 10 = "this is a control channel", opcode 9 = "this is a traffic channel"; both carry network and
  site: one source reads NET = bits 4–15 (12 bits), SITE = bits 16–23; another NET = bits 8–15 [U]. Opcode 10 is
  sent with bit 0 set but is still standard-format, not a vendor SLC.

| CSBKO (FID 0x06) | Name | Fields |
|---|---|---|
| 0x01 | Neighbour report | octets 2–6: low 6 bits of each = neighbour site ID (0 = none) [U] |
| 0x03 | **Voice channel user (grant)** | 16–39 source (24); 40–63 talkgroup or target (24); **64–67 LCN; 68 slot (0 = TS1, 1 = TS2)**; 69–71 unknown; 72–79 call options: 2 = group, 3 = private (observed) [U] |
| 0x06 | Data channel grant | 16–39 target; 40–43 LCN; 44 slot; 48–55 unknown |
| 0x0C | **Terminate channel grant** (on the traffic channel: go back) | 16–39 target; rest unknown |
| 0x11 / 0x12 | registration request / response | source 16–39, target 40–63 |
| 0x18 | talkgroup affiliation | radio 16–39, talkgroup 40–63 |
| 0x1C / 0x1D | data revert window announcement / grant | [U] |

(The 5-bit value at bits 64–68 equals LSN + 1; LCN = bits 64–67 and slot = bit 68 is the same thing.)
Following: grant 0x03 → tune LCN, slot; Terminate 0x0C on that slot or `hang` → back.

---

## 5. Hytera XPT (extended pseudo trunking) [U throughout]
Public facts are thin; covered here as far as two decoders agree. Feature set **0x68** (sometimes 0x08).

### 5.1 Model
Repeaters (LCN 1–8 or more; LSN as in §2) share free-repeater information; idle radios sit on their **home
repeater**; a call goes to the **free repeater** announced on air. LCN → frequency is a user table.

### 5.2 Site status CSBK (FID 0x68, CSBKO 0x0A)
- **Bits 0–1 = sequence number** (they replace LB/PF): 0 = repeaters 1–3, 1 = repeaters 4–6, 2 = repeaters 7–9.
- Bits 16–19 **free repeater** (LCN; 0 = all busy).
- Bits 20–31: six 2-bit slot states, LSN order (repeater A slot 1, A slot 2, B slot 1, …): 0 idle; 1 never observed;
  2 individual call (voice or data); 3 group call when the address byte is non-zero, otherwise "repeater not present".
- Bits 32–79: six 8-bit **hashed addresses**, same LSN order. For individual calls the hash is CRC-8 (x⁸+x²+x+1,
  initial 0) over the 16-bit target; for group calls one decoder shows the byte directly as the talkgroup. Lockout
  and priority tables for XPT must therefore be keyed by this 8-bit value.
- LSN of entry i (0–5) in sequence s = 6·s + i + 1.

### 5.3 XPT Short LC (SLCO 8, bits 4–11 = 0x68)
Bits 12–15 free repeater; 16–19 priority-call repeater; 20–27 priority-call hashed address (only zeros observed).

### 5.4 XPT link control
- FLCO 3 with FID 0x68: target 16 bits at bits 32–47, source 16 bits at 56–71 (Hytera full LC layout). FLCO 0 with
  FID 0x68: the standard 24-bit layout (SDRTrunk `HyteraGroupVoiceChannelUser`).
- **FLCO 9 "XPT channel grant"**: bits 16–19 = repeater (LCN) carrying the call; target 32–47; source 56–71. A
  captured example was a terminator with LC (vector X2), so it probably tells radios on one repeater where the call
  continues.
- FLCO 0x30 Hytera terminator; FLCO 4–8 alias/GPS variants: show only.
- XPT preamble CSBK (FID 0x68, 0x3D): free repeater bits 32–35, priority repeater 36–39, target 40–55, priority
  hash 56–63, source 64–79.

Following XPT: from the site status pick an active LSN whose (hashed) address passes the filter; tune its LCN/slot;
return to the home repeater (user setting) on terminator + `hang`.

---

## 6. P25 Phase 1 (TIA-102.AABB/AABC as publicly summarised; existing `p25.rs`)

### 6.1 TSBK
12 octets: octet 0 = LB (bit 0, last block of the TSDU), P (bit 1, protected), opcode (bits 2–7); octet 1 = MFID
(0 = standard); octets 2–9 arguments; 10–11 CRC (already checked by `tsbk_decode`). Argument bits below are TSBK bits
(16 = MSB of octet 2).

**Channel** (16 bits) = channel identifier (4 bits, selects an IDEN entry) ‖ channel number (12 bits).

| Opcode | Alias | Fields | Today |
|---|---|---|---|
| 0x00 | GRP_V_CH_GRANT | 16–23 service options (bit 16 emergency, bit 17 encrypted, bit 18 duplex, bit 19 packet mode, 21–23 priority); 24–39 channel; 40–55 group; 56–79 source | done |
| 0x02 | GRP_V_CH_GRANT_UPDT | 16–31 channel A; 32–47 group A; **48–63 channel B; 64–79 group B** (B may repeat A) | only A |
| 0x03 | GRP_V_CH_GRANT_UPDT_EXP | 16–23 service options; 24–31 reserved; 32–47 downlink channel; 48–63 uplink channel; 64–79 group | missing |
| 0x04 | UU_V_CH_GRANT | 16–31 channel; 32–55 target; 56–79 source | done |
| 0x06 | UU_V_CH_GRANT_UPDT | same layout as 0x04 | missing |
| 0x08 / 0x09 | TELE_INT_V_CH_GRANT / _UPDT | service options, channel, call timer, address | optional |
| 0x14 | SNDCP data channel grant | data; optional | missing |
| 0x33 | IDEN_UP_TDMA | Phase 2 carriers: identifier 16–19, channel type 20–23, offset sign 24, offset 25–37, spacing 38–47, base 48–79 | not covered (Phase 2) |
| 0x34 | IDEN_UP_VU | identifier 16–19; bandwidth 20–23 (4 = 6.25 kHz, 5 = 12.5 kHz); **offset sign 24 (1 = +)**; **offset 25–37 in units of the channel spacing**; spacing 38–47 × 125 Hz; base 48–79 × 5 Hz | base/spacing done, offset missing |
| 0x3A | RFSS_STS_BCST | 16–23 LRA; 27 active network connection; 28–39 SYSID; 40–47 RFSS; 48–55 site; 56–71 control channel; 72–79 service class | done |
| 0x3B | NET_STS_BCST | 16–23 LRA; 24–43 WACN; 44–55 SYSID; 56–71 control channel; 72–79 service class | done |
| 0x3C | ADJ_STS_BCST | neighbour site and its control channel | done |
| 0x3D | IDEN_UP | identifier 16–19; bandwidth 20–28 × 125 Hz; **offset sign 29 (1 = +); offset 30–37 × 250 kHz**; spacing 38–47 × 125 Hz; base 48–79 × 5 Hz | base/spacing done, offset missing |

The "Today" column is the state before the work. Now 0x02 (both halves), 0x03, 0x06, the IDEN offsets
and IDEN_UP_TDMA (`docs/specs/p25p2.md`) are done; 0x08/0x09 and 0x14 are not. Grants without an IDEN wait in
`P25::unresolved`. IDENs are not stored per site key: they are cleared when RFSS_STS_BCST names another site.

**Frequency:** downlink = base + channel number × spacing (identifier's IDEN entry). Uplink = downlink + offset (sign
applied); an IDEN_UP_VU offset magnitude of 0 means "no uplink/simplex" for us. Store IDEN entries **per site key**
(WACN, SYSID, RFSS, site): adjacent sites may define the same identifier differently. A grant whose identifier has no
IDEN yet: keep the grant, emit `freq_hz` = none, and resolve when the IDEN arrives (IDENs repeat every few seconds).

Manufacturer TSBKs (MFID ≠ 0): Motorola and L3Harris ones are named, their fields not read; others are skipped. Optional: Motorola (MFID 0x90) opcode 0x02 "group regroup channel
grant" and 0x03 "channel update" (patch groups) use the same channel field positions as 0x00/0x02.

### 6.2 Voice channel link control (LDU1, TDULC)
- LCO 0x00 group voice user, 0x03 unit-to-unit (done).
- **LCO 0x02 group voice channel update** (on the voice channel: other TGs active elsewhere; octets 1–8 = channel A,
  group A, channel B, group B, as TSBK 0x02 bits 16–79).
- **LCO 0x0F call termination** in a TDULC: the call is over (release → `Hang`).
- Encrypted (service option bit 17 or LC protected flag): show and follow only if the user allows encrypted calls.

### 6.3 Following P25
Control channel: learn IDENs, NET/RFSS status. On 0x00/0x02/0x03/0x04/0x06 → resolve, filter, tune; LDU1 confirms;
TDULC/TDU or `hang` → back. Grant updates for the followed TG are refreshes. Phase 2 (TDMA) traffic channels: see
`docs/specs/p25p2.md` §10 (superseding "do not tune"): follow channel type 3, emit the grant without tuning for other
TDMA types.

---

## 7. NXDN (NXDN TS 1-A v1.3 CAI, TS 1-C v1.3 Type-C trunking, TS 1-F v1.0 Type-D)

### 7.1 Type-C control channel (RCCH) framing — new decoder work in `nxdn.rs`
- LICH (already decoded): RF channel type 00 = RCCH; functional type (bits 4–3) 00 = CAC outbound; option bits
  (2–1): 00 normal, 01 idle, 10 common (optional) data.
- Outbound RCCH frame (384 bits): FSW 20, LICH 16, **CAC 300**, E 24, post 24.
- **CAC coding** (TS 1-A §4.5.1.1): SR (8) ‖ layer-3 data (144 bits = 18 octets) ‖ 3 null bits = 155 bits →
  **CRC-16** x¹⁶ + x¹² + x⁵ + 1 over those 155 bits, shift register preset to all ones, no inversion → append 16
  CRC bits and 4 zero tail bits (175) → the same K = 5 rate ½ code as SACCH/FACCH1 (G1 = 1 + D³ + D⁴, G2 = 1 + D +
  D² + D⁴; `conv_encode`) → 350 bits → puncture with the 7-column pattern G1 row 1111111, G2 row 1011101 (drop the
  2 zeros per 14 bits) → 300 bits → interleave "depth 25": 25 rows of 12 bits written row by row, read column by
  column, i.e. the repo's `interleave(b, 12)` (SACCH is depth 5 = `interleave(…, 12)` over 60 bits, FACCH1 depth 9 =
  `interleave(…, 16)`, so the same reading applies). The scrambler applies as on traffic frames.
- **SR**: bits 7–6 structure (bit 7 = head of superframe, bit 6 = dual-message format), bits 5–0 RAN (= site code
  mod 64 on trunked systems).
- Dual format: octets 0–8 = message 1, octets 9–17 = message 2. Single format: one message in octets 0–17. Octet 0
  of each message = F1, F2, message type (6 bits).

### 7.2 Type-C messages used for following

| Type | Alias | Layout (octets of the message) |
|---|---|---|
| 0x04 | **VCALL_ASSGN** | 1 CC option; 2 call type (3 bits) ‖ voice call option (5 bits); 3–4 source unit ID; 5–6 destination group or unit ID; **7 bits 7–2 call timer (6), 7 bits 1–0 ‖ 8 = channel (10 bits)**; optional 9–13 location ID option/ID, temporary unit ID |
| 0x05 | **VCALL_ASSGN_DUP** | same as 0x04 on the RCCH (late entry, every Tr_dup) |
| 0x0E / 0x0D | DCALL_ASSGN / DCALL_ASSGN_DUP | data call assignment (same idea) |
| 0x10 | IDLE | — |
| 0x11 | DISC | release (on traffic channel FACCH1 too) |
| 0x18 | SITE_INFO | 1–3 location ID; 4–5 channel structure information; 6–7 service information; 8–10 restriction information; 11–13 channel access information; 14 version; 15 adjacent site allocation; 16–17 1st/2nd control channel |
| 0x19 | SRV_INFO | location ID, service and restriction information |
| 0x1A | CCH_INFO | 1–3 location ID; 4: bit 7 current, 6 new, 5 add, 4 delete; 4–5 control channel 1; 6–7 control channel 2 (10-bit channels in the low bits) |
| 0x1B | ADJ_SITE_INFO | up to 3 (CAC single) entries of: location ID 3 octets, option 1 octet, control channel |
| 0x1C | FAIL_STAT_INFO | site out of service |

Call types: 0 broadcast (one-way group), 1 conference (group), 2 unspecified (TX_REL only), 4 individual, 6
interconnect, 7 speed-dial interconnect. Call timer: 0 = unit default, 1–12 = 15 s steps (15–180 s), 13–26 = 30 s
steps from 210 s to 600 s. Channel 0 = null, 1–1023.

**Location ID** (24 bits): category (bits 23–22): 00 global (system code 10 bits, site code 12 bits), 10 regional
(14, 8), 01 local (17, 5); 11 reserved.

**Channel → frequency:** NXDN v1.3 sends only the 10-bit channel number; the mapping is programmed into radios, so
the user supplies a table channel → downlink Hz per system. (Later NXDN revisions add direct frequency assignment;
not covered.)

### 7.3 Following NXDN Type-C
On VCALL_ASSGN / _DUP → filter → tune the channel; the traffic channel already decodes VCALL/TX_REL; leave on TX_REL
+ `hang`, DISC, or Tr_hold expiry. A grant whose channel equals the RCCH's own channel is a composite-control case:
stay.

### 7.4 Type-D (IDAS distributed trunking) — summary only
No control channel: every radio has a **home repeater**; an idle home repeater sends an "Idle Repeater" message and
the site ID on its SCCH; a call goes to the **free repeater** that the home repeater announces (also in TX_REL on a
traffic channel). Message layouts are in TS 1-F §8 and the SCCH in TS 1-A; they were not extracted for this spec.
**Not covered** beyond: user table repeater ID → frequency, monitor the home repeater, follow the free repeater.

---

## 8. Location data

### 8.1 DMR packet data path (TS 102 361-1 §8, -3 §5)
1. **Data header** (data type 6, mask 0xCCCC, already decoded): octet 0 bit 7 G/I, bit 6 A (response requested),
   bit 5 header compression, bit 4 POC MSB, bits 3–0 DPF; octet 1 bits 7–4 **SAP**, bits 3–0 POC low; octets 2–4
   destination LLID; 5–7 source LLID; octet 8 bit 7 F (full message), bits 6–0 blocks to follow; octet 9:
   unconfirmed = reserved 4 + FSN 4; confirmed = S 1, N(S) 3, FSN 4.
   SAP: 0 UDT, 2 TCP/IP header compression, **3 UDP/IP header compression**, **4 IP**, 5 ARP, 9 proprietary,
   10 short data.
2. **Blocks** (same slot, contiguous):

| DPF | Data type | Octets per block | Block layout |
|---|---|---|---|
| unconfirmed (2) | rate ½ (7) | 12 | user data |
| unconfirmed | rate ¾ (8) | 18 | user data |
| unconfirmed | rate 1 (10) | 24 | user data |
| confirmed (3) | rate ½ | 12 | octet 0 bits 7–1 serial number (DBSN), bit 0 + octet 1 = CRC-9; 10 data octets |
| confirmed | rate ¾ | 18 | same 2-octet prefix + 16 data octets |
| confirmed | rate 1 | 24 | same + 22 data octets |

   The **last block** ends with the 32-bit message CRC (`crc32_dmr`, sent least significant octet first). User data
   = total − 4 − POC pad octets (pad sits before the CRC).
3. **CRC-9** (B.3.10): message = block data bits (for the last block including the message CRC) followed by the 7
   serial-number bits; generator x⁹ + x⁶ + x⁴ + x³ + 1, initial 0, result inverted (XOR 0x1FF), then XOR the data
   type mask (rate ½ 0x0F0, rate ¾ 0x1FF, rate 1 0x10F). The 9 bits are octet 0 bit 0 (MSB) then octet 1.
4. **Rate ¾ trellis** (TS 102 361-1 §B.2.4, public): 144 data bits as 48 tribits + a 000 flush tribit → 8-state FSM
   whose next state is the input tribit → 49 constellation points → 98 dibits; interleave = the same point order the
   repo's P25 TSBK interleaver uses (points r, r + 4, … for r = 0…3). Implement from tables B.7–B.9 of the
   standard; decode with a Viterbi over the 8 states.
5. **IP**: SAP 4 = a full IPv4 header (20 octets, no options) + UDP (8) + payload. SAP 3 = compressed header in the
   first block (TS 102 361-3 §7.2.3): IPv4 identification 16; SAID 4; DAID 4; opcode bit 1; SPID 7; opcode bit 1;
   DPID 7; then optional 16-bit ports: if SPID = 0 the source port follows; if DPID = 0 the destination port follows
   (after the source port if both); otherwise payload starts. SPID/DPID 1 = port 5016 (ETSI text), 2 = 5017 (ETSI
   LIP); 0x5F–0x7F manufacturer. SAID/DAID 0 = radio network, 1 = USB network, 2 (DAID) = group network.
   Reconstructed addresses = network ID ‖ 24-bit LLID; MOTOTRBO uses network 12 for radios (radio 2380101 =
   0x245145 → 12.36.81.69) and 225 for groups.
6. **UDP ports**: 4001 Motorola LRRP, 4005 ARS (registration), 4007 TMS (text), 4004 XCMP, 4008 telemetry,
   4009 OTAP, 4012 battery management, 4013 job tickets; 5016 ETSI text (UTF-16BE); 5017 ETSI LIP (TS 100 392-18-1);
   P25 49198 Tier 2 location (LRRP-like). Decode only 4001 (and 5017 if LIP is added); report the rest by name.

### 8.2 Motorola LRRP (UDP port 4001)
Token IDs and lengths below were checked against SDRTrunk's `lrrp/token` classes and its unit-test packets: 0x55 is
15 octets, 0x69 is 11 (3-octet altitude), 0x6C is in 1/100 mph, 0x54 and the other flag tokens have no value; 0x6A
and 0x70 are unknown. Responses are types 0x07, 0x0B, 0x0D, 0x11 and 0x15; every other type is a request.
- Octet 0 = message type; octet 1 = number of octets that follow; then tokens.

| Type | Message |
|---|---|
| 0x04 / 0x05 | immediate location request (0x05 seen) |
| 0x07 | immediate location response |
| 0x09 / 0x0B | triggered location start request / response |
| 0x0D | triggered location (periodic report) |
| 0x0F / 0x11 | triggered location stop request / response |
| 0x14 / 0x15 | protocol version request / response |

Odd types are responses/reports (from the radio); requests come from the dispatcher.

**Response tokens** (token byte, then value bytes):

| Token | Value bytes | Meaning |
|---|---|---|
| 0x22 | 1 length octet n, then n octets | request ID (echoes the request) |
| 0x23 | 1 | unknown |
| 0x34 | 5 | **timestamp, UTC**: year 14 bits, month 4, day 5, hour 5, minute 6, second 6 |
| 0x36 | 1 | protocol version |
| 0x37 | 1 or 2 | result code: first bit of the first value byte set → 15-bit code over two bytes, else a 7-bit code. 0 success, 0x0A invalid command, 0x0F unknown error, 0x10 no GPS, 0x16 duplicate request, 0x200 GPS initialising |
| 0x38 | 0 | success |
| 0x51 | 10 | circle-2d: latitude 4, longitude 4, radius 2 (metres; one source scales × 0.01) |
| 0x54, 0x55 | 14–15 | circle-3d: latitude, longitude, radius, altitude, altitude accuracy [U: lengths differ] |
| 0x56 | 1 | **heading**, value × 2 degrees |
| 0x66 | 8 | **point-2d: latitude 4, longitude 4** |
| 0x69, 0x6A | 9–11 | point-3d: latitude, longitude, altitude (1 to 3 octets) [U] |
| 0x6C | 2 | horizontal speed [U: units disagree — one source 0.01 mph, another raw/255 m/s; show raw] |
| 0x70 | 2 | vertical speed [U] |

- **Latitude**: bit 31 = south, bits 30–0 magnitude; degrees = magnitude × 180 / 2³² (one source uses 2³² − 1;
  differences are below 1e-7°). **Longitude**: 32-bit two's complement × 360 / 2³². Accept |lat| ≤ 90, |lon| ≤ 180.
- **Request tokens** (dispatcher → radio): 0x22 request ID as above; integer parameters are 7-bit varints (high bit
  of each octet = more octets follow, most significant group first: 0x84 0x58 = 600): 0x31 trigger interval
  (seconds), 0x78 trigger distance, 0x42 / 0x44 unknown; 0x4A trigger condition (1 octet); 0x34 periodic flag (no
  value); 0x61, 0x73 one octet each; other single octets (0x50, 0x51, 0x52, 0x54, 0x57, 0x62, 0x64, 0x3A) are flags
  naming fields wanted in the report.
- Unknown tokens: stop parsing (lengths unknown) and report what was read.

Emit a position as the existing `Gps` on a `data` event with `src` = source LLID, plus `heading_deg`, `speed_raw`,
`time` when present.

### 8.3 ETSI short location on UDT (Tier III) and TS 102 361-4 Annex B.3.6
UDT header (CSBKO 0x1A outbound / 0x1B inbound, MBC-like header + 1–4 appended blocks): octet 0 G/I, A, reserved,
format; octet 1 SAP 4 ‖ **UDT format** 4; 2–4 target; 5–7 source; octet 8 pad nibble 5 + reserved 1 + UAB 2
(appended blocks − 1); octet 9 SF, PF, opcode. UDT format 5 = **NMEA**:
- Short NMEA (UAB 0, one appended block, bits): C 1 (encrypted), NS 1 (1 = north), EW 1 (1 = east), Q 1 (fix valid),
  SPEED 7 (knots, 127 = more than 126), NDEG 7, NMIN 6, NMINF 14 (ten-thousandths of a minute), EDEG 8, EMIN 6, EMINF
  14, UTC hours 5, UTC minutes 6, UTC tens of seconds 3 (0–5).
- Long NMEA specified (UAB 1, two blocks): the same, with UTC seconds 6, and block 2 = spare 7, COG 9 (degrees),
  spare 64.
- Latitude = NDEG + (NMIN + NMINF/10000)/60, negative if NS = 0; longitude likewise with EW.
UDT format 6 = IP address; LIP over UDT (up to 46 octets, TS 100 392-18-1): not covered. LIP over UDP 5017: the short
and long location reports, starting at the 2-bit PDU type (no protocol identifier octet), as SDRTrunk reads them.
Embedded "GPS Info" full LC (FLCO 8) is already decoded.

---

## 9. Priority, lockout and hold

A talkgroup/radio table per system key (§2.3): `id → {label, priority 1–9 (1 = highest), mode}` where mode ∈
{normal, lockout, hold, record-only}. Keys are the numbers the protocol actually carries: 24-bit DMR, 16-bit P25 TG /
24-bit P25 unit, 16-bit NXDN, **8-bit Cap+ TG / 16-bit Cap+ radio**, **8-bit XPT hash**.

Decision for each grant/activity (in order):
1. Unknown frequency → show, do not tune.
2. Lockout → ignore (also its late-entry repeats).
3. Hold set → only the held ID passes; everything else is ignored.
4. Kind filters (user settings): private calls, data calls, encrypted calls, emergency (emergency always passes
   unless locked out; it is treated as priority 0).
5. Allow-list mode (optional) → only listed IDs pass.
6. If idle → follow. If already following: follow the new one only when its priority is strictly higher **and**
   preemption is on; otherwise queue it (remember the latest grant per TG for `queue_age`, default 3 s; when the
   current call ends, take the highest-priority still-fresh entry). Equal priority never preempts.

Per protocol, the "grant" that feeds this is: Tier III TV/BTV/PV/(data) grants; Cap+ each active LSN of a site
status; Con+ 0x03; XPT each active LSN of a site status; P25 0x00/0x02 (both halves)/0x03/0x04/0x06; NXDN
VCALL_ASSGN/_DUP.

---

## 10. Implementation notes for RustSDR

### 10.1 Where the parsing goes (`plugins/channels/dmr/src`)
Done as listed, except per-site IDEN tables. "Today" below means before that work.
- `fec.rs`: add `HAMMING_17_12` (§3.2 parity table), a Short-LC de-interleave + CRC-8 check, the DMR rate ¾ trellis
  encoder/Viterbi (§8.1.4) and CRC-9.
- `dmr.rs`:
  - `Dmr::burst`: the CACH payload bits are dropped today; collect them per carrier by LCSS into 68 bits and decode
    the Short LC (`cach()` in the encoder must gain a payload argument for tests/demo).
  - `Dmr::data`: accept data types 4/5 (MBC header/continuation, assembled per slot), 8 and 10 (rate ¾ / rate 1),
    and confirmed blocks (strip DBSN + CRC-9). `data_done`: when SAP is 3 or 4, parse IPv4/UDP (or the compressed
    header) and dispatch port 4001 to an LRRP parser (new file `lrrp.rs`, protocol-independent so P25 port 49198 can
    reuse it).
  - `Dmr::csbk`: split into a Tier III table (FID 0), Cap+ (FID 0x10), Con+ (FID 0x06), XPT (FID 0x68). Keep the
    feature-set dispatch flat; a new file `trunk_dmr.rs` holding the field extraction keeps `dmr.rs` readable.
  - The CSBK repeat filter keys on octets 0–1 and 4–9 and **ignores octets 2–3**; for grants octets 2–3 hold the
    LPCN, slot and Late_Entry, so two grants of the same TG to different channels would be merged. Include octets
    2–3 for FID 0 opcodes 0x30–0x39, 0x2E and for the vendor grants.
  - `Dmr::lc`: FID 0x10 FLCO 4 (wide-area), FID 0x68 FLCO 9 (XPT channel grant).
- `p25.rs`: second half of 0x02, opcodes 0x03 and 0x06, LC 0x02 and TDULC 0x0F, IDEN offsets, IDEN tables per site
  key, deferred resolution of grants (§6.1).
- `nxdn.rs`: RCCH: `cac_decode` next to `sacch_decode` (§7.1), messages 0x04/0x05/0x11/0x18/0x1A/0x1B.

### 10.2 Events
Keep the single `digital` event type (`Digital`), adding kinds and a few optional fields:

| kind | When | Fields used |
|---|---|---|
| `grant` | any channel assignment / activity from §9's list | `protocol`, `call` (group/private/data), `src`, `dst` (talkgroup or target), `channel` (LPCN/LCN/LSN/P25 channel/NXDN channel as u16), `slot` (DMR target slot), `freq_hz` (downlink, none if unknown), `encrypted`, new `system: Option<String>` (key of §2.3, e.g. "DMR T3 small 37/3", "P25 BEE00-3A1 1/4", "NXDN G 5/17", "Cap+ site 1"), new `trunk: Option<String>` (tier3, capplus, conplus, xpt, p25, nxdn), new `emergency: bool`, new `late_entry: bool` |
| `release` | P_CLEAR, Con+ terminate, P25 call termination, NXDN DISC/TX_REL | `protocol`, `channel`, `slot`, `dst` |
| `site` | identity/plan learned or changed: C_SYS_Parms, C_ALOHA SYScode, C_MOVE, IDEN_UP*, NET/RFSS status, SITE_INFO, Cap+ rest LSN change, XPT free repeater | `system`, `channel` (control/rest), `freq_hz`, `info` |
| `data` (existing) | LRRP / NMEA position | `gps`, plus new `heading_deg`, `speed_raw` |

Report each distinct grant once per `seen` window (P25 already does this with 10 s); a change of channel for the
same TG is a new grant.

Settings (`Settings` in `lib.rs`): `channels: Vec<(u16, f64)>` (LCN/LPCN/NXDN channel → downlink Hz) and, for
Tier III, an optional fixed plan (§3.6 item 4). Not done this way: the channel tables live in
`Follower::tables` per system key, and the decoder resolves only what the air interface gives. No fixed plan yet. Frequencies the air interface gives (P25 IDEN, DMR absolute
parameters) need no settings.

### 10.3 Following
Implemented as `Follower` in `crates/sdr-session/src/trunk.rs`, driven by `crates/sdr-app/src/ui/trunk.rs`.
It runs §2.2; of §9 it has only emergency-first ranking, preemption and the queue (see Implementation status).

The decoder only reports; a **trunk follower** outside the plugin (session layer, next to where channels are created)
consumes `grant`/`release`/`site`, runs §2.2 and §9, and either places a second `digital` channel at the grant's
offset inside the current capture (preferred) or retunes the device (single receiver), with `protocol` and `slot`
preset on the voice channel. The talkgroup table and priorities live with the follower, keyed by `system`.

### 10.4 Demo radio (`plugins/devices/demo/src/scenes.rs`, encoders in `synth.rs`)
Each system needs a control/rest emitter and a voice emitter on another frequency inside the same span. All encoders
exist except where noted.

| System | Control/rest emitter | Voice emitter | New encoder work |
|---|---|---|---|
| DMR Tier III | BS carrier, CC 1: slot 1 = TSCC repeating C_ALOHA, C_BCAST Ann_WD_TSCC, a TV_GRANT (TG 9 → LPCN 5 slot 2) and Late_Entry repeats; CACH = C_SYS_Parms | LPCN 5 carrier: voice on slot 2 (`dmr_voice`), then P_CLEAR | `cach()` payload, MBC (for a CG_AP variant), Short LC encoder |
| Capacity Plus | rest LCN 1 slot 1: site status 0x3E every 60 ms listing the call; CACH rest-channel SLC | LCN 2 slot 1: group voice with FID 0x10 LC | Short LC encoder |
| Connect Plus | control carrier: 0x03 grants | traffic carrier: voice, then 0x0C | none |
| XPT | home repeater: site status 0x0A, SLC 8 | free repeater: voice, terminator with FLCO 9 | Short LC encoder |
| P25 | `p25_control` with IDEN_UP + GRP_V_CH_GRANT + updates | `p25_voice` on the granted frequency, TDULC 0x0F | TDULC with LCO 0x0F if not present |
| NXDN Type-C | RCCH frames carrying SITE_INFO + VCALL_ASSGN/_DUP | traffic channel `nxdn_voice` + TX_REL | CAC encoder (§7.1) |
| LRRP | — | DMR data on a Tier II repeater: data header + rate ½ blocks of vector L1 | `dmr_ip_data` helper (header + blocks + CRC-32) |

Use the test-vector values below for the demo too, so a demo capture doubles as an end-to-end test.

---

## 11. Test vectors

C = constructed by the spec author from this text (computed with a scratch script, not committed); R = real capture
bytes quoted in a decoder's comments or tests (source in the row); checks were recomputed by the author.
DMR CSBK octets 10–11 already include the 0xA5A5 mask; P25 CRCs are the repo's `crc_ccitt` as `p25::tsbk` uses it.

### DMR Tier III
| # | Input | Decoded | Result |
|---|---|---|---|
| T1 (C) | CSBK `B1 00 00 58 00 00 09 24 51 45 89 14` | TV_GRANT, LPCN 5, slot 2, not late entry, not emergency, aligned timing, TG 9, source 2380101 | with user table {5: 438.6625 MHz} → grant 438 662 500 Hz slot 2 |
| T2 (C) | MBC header (DT 4) `31 00 FF F0 00 00 09 24 51 45 A0 C2` (mask 0xAAAA) + last block (DT 5) `B1 01 00 01 5A F0 FA 36 D4 B4 FD C8` (CRC unmasked) | TV_GRANT LPCN 4095 → CG_AP: colour code 1, Cdeftype 0, CHAN 5, TX 431 MHz + 500 × 125 Hz, RX 438 MHz + 5300 × 125 Hz | grant downlink **438 662 500 Hz**, uplink 431 062 500 Hz, slot 1, CC 1; table learns LPCN 5 |
| T3 (C) | CSBK `99 00 25 00 00 52 8D 00 00 00 89 2F` | C_ALOHA: site TS-synchronised, version 1, active connection, SYScode 0x528D = Small, NET 37, SITE 3, PAR 1, Reg 0 | `site` event "DMR T3 small 37/3" |
| T4 (C) | CSBK `A8 00 00 08 00 52 8D 00 10 00 E8 F9` | C_BCAST type 0 Ann_WD_TSCC: CC CH1 = 1, add, BCAST_CH1 LPCN 1, CH2 none, SYScode 0x528D | TSCC list += LPCN 1 |
| T5 (C) | CSBK `AE 00 00 00 FF FE D4 FF FE CA FF 8F` | P_CLEAR: LPCN 0, G/I 0, target ALLMSI, source TSI | `release`; voice receiver → `Hang` → back to TSCC |
| T6 (C) | Short LC 28 bits `2528C64`, CRC-8 `AF` | SLCO 2 C_SYS_Parms: SYScode MSBs 0x14A3 (= 0x528D without PAR), Reg 0, slot counter 100 | four CACH payloads (17 bits each, in order) `0A720 1B0E4 1B799 1C6A0` |
| T7 (C) | Short LC `1803F00`, CRC `27` | Activity Update: TS1 group voice, hash 0x3F (= CRC-8 of TG 9), TS2 idle | CACH payloads `000B9 11594 0199C 130F5` |

### Capacity Plus
| # | Input | Decoded | Result |
|---|---|---|---|
| C1 (R: dsd-fme `dmr_csbk.c` comment) | CSBK `BE 10 E1 00 00 00 00 00 00 00 4E 15` (CRC verified) | site status, single block, rest LSN 1, no activity | rest = LCN 1 slot 1 |
| C2 (C) | CSBK `BE 10 C3 A0 0B 16 00 00 00 00 75 A9` | single block, rest LSN 3; LSN 1 TG 11, LSN 3 TG 22 | with table {1: 455.0125 MHz, 2: 455.0375 MHz}: TG 11 → 455 012 500 Hz slot 1; TG 22 → 455 037 500 Hz slot 1 |
| C3 (C) | Short LC `F100308`, CRC `77` | SLCO 15, FID 0x10, rest LSN 3, site 1 | CACH payloads `15332 00DBC 0199C 1FACC` |

### Connect Plus
| # | Input | Decoded | Result |
|---|---|---|---|
| N1 (R: dsd-fme `dmr_csbk.c` comment) | CSBK `83 06 01 B9 DA 00 04 C0 28 02 AA FF` (CRC verified) | voice channel user: source 113114, TG 1216, LCN 2, slot 2, options 2 (group) | table {2: f} → grant f, slot 2 |
| N2 (R: same) | CSBK `83 06 02 4D E7 01 D0 77 10 03 C2 CA` (CRC verified) | source 151015, target 118903, LCN 1, slot 1, options 3 (private) | private grant (follow only if private calls are on) |

### Hytera XPT
| # | Input | Decoded | Result |
|---|---|---|---|
| X1 (C) | CSBK `0A 68 23 00 00 34 00 00 00 00 29 B4` | site status, sequence 0, free repeater 2, LSN 2 state 3 with address 52, others idle | TG 52 active on LCN 1 slot 2 |
| X2 (R: SDRTrunk `HyteraXptChannelGrant` comment) | full LC `49 68 50 10 00 34 00 2A F9` + parity `1A 77 0C` — the parity checks as RS(12,9) with the **terminator** mask 0x999999 (`lc_block(lc, MASK_TERMINATOR)`) | FLCO 9, FID 0x68, repeater 5, TG 52, source 11001 | call continues on LCN 5 |

### P25
| # | Input (TSBK) | Decoded | Result |
|---|---|---|---|
| P1 (C) | `3D 00 13 22 D0 64 0A 25 10 A2 86 A3` | IDEN_UP id 1, BW 12.5 kHz, offset −45 MHz, spacing 12.5 kHz, base 851.00625 MHz | iden 1 stored |
| P2 (C) | `80 00 00 10 0A 03 E9 12 D6 87 40 10` (LB set) | GRP_V_CH_GRANT, no options, channel 1-10, TG 1001, source 1234567 | **851 131 250 Hz** (uplink 806 131 250 Hz) |
| P3 (C) | `34 00 25 86 40 64 05 5D 4A 80 EF C4` | IDEN_UP_VU id 2, BW 12.5 kHz, offset +400 × 12.5 kHz = +5 MHz, spacing 12.5 kHz, base 450.000 MHz | iden 2 stored |
| P4 (C) | `82 00 10 0A 03 E9 20 28 07 D2 3C AA` | GRP_V_CH_GRANT_UPDT: TG 1001 on 1-10, TG 2002 on 2-40 | 851 131 250 Hz and **450 500 000 Hz** |
| P5 (C) | `84 00 20 28 74 CB B1 12 D6 87 58 3F` | UU_V_CH_GRANT channel 2-40, target 7654321, source 1234567 | 450 500 000 Hz |
| P6 (C) | `BA 00 01 13 A1 01 04 10 02 70 15 05` | RFSS_STS_BCST LRA 1, active connection, SYSID 0x3A1, RFSS 1, site 4, control 1-2, class 0x70 | control 851 031 250 Hz |
| P7 (C) | `BB 00 01 BE E0 03 A1 10 02 70 68 45` | NET_STS_BCST WACN 0xBEE00, SYSID 0x3A1, control 1-2 | system key "BEE00-3A1" |

### NXDN Type-C
| # | Input | Decoded | Result |
|---|---|---|---|
| D1 (C) | SR `45`; CAC layer 3 (dual format) `04 00 20 03 E9 00 C8 10 11 05 00 20 03 E9 00 C8 10 11`; CRC-16 over SR + 144 + 3 zero bits = `253E` | RAN 5, dual message; VCALL_ASSGN conference (group) call, source 1001, group 200, call timer 4 (60 s), channel 17; then VCALL_ASSGN_DUP with the same values | with table {17: 460.2125 MHz} → grant 460 212 500 Hz |

### Location
| # | Input | Decoded | Result |
|---|---|---|---|
| L1 (C) | LRRP `07 19 22 03 00 00 01 34 1F AB 1A A3 DE 66 4F 2F 0C A5 08 EF FD 3C 56 2D 6C 01 2C` | immediate location response, request ID 0x000001, 2026-12-13 10:15:30 UTC, lat raw 0x4F2F0CA5, lon raw 0x08EFFD3C, heading 45 × 2 = 90°, speed raw 0x012C | **55.676100° N, 12.568300° E** (±1e-6) |
| L2 (C) | IPv4/UDP around L1: `45 00 00 37 00 01 00 00 40 11 10 E9 0C 24 51 45 0C 00 00 64 0F A1 0F A1 00 23 00 00` + L1 | 12.36.81.69:4001 → 12.0.0.100:4001, UDP checksum 0 | dispatch to LRRP |
| L3 (C) | DMR data header (DT 6) `02 41 00 00 64 24 51 45 85 00 90 F7`; five rate ½ blocks: `45 00 00 37 00 01 00 00 40 11 10 E9` / `0C 24 51 45 0C 00 00 64 0F A1 0F A1` / `00 23 00 00 07 19 22 03 00 00 01 34` / `1F AB 1A A3 DE 66 4F 2F 0C A5 08 EF` / `FD 3C 56 2D 6C 01 2C 00 4D 88 1F 57` | unconfirmed, SAP 4 (IP), POC 1, dst LLID 100, src LLID 2380101, F = 1, 5 blocks; 55 data octets + 1 pad + CRC-32 0x571F884D (`crc32_dmr`, LSB first) | L2 → L1 position for source 2380101 |
| L4 (C) | compressed header (SAP 3) start `00 01 00 00 00 0F A1 0F A1` | IPv4 ID 1, SAID 0, DAID 0, opcode 00, SPID 0, DPID 0 → source port 4001, destination port 4001; payload follows | same LRRP payload |
| L5 (C) | Short NMEA appended UDT block, first 10 octets `71 4D E8 58 70 32 20 F5 14 7B` | C 0, NS 1, EW 1, Q 1, SPEED 10, NDEG 55, NMIN 40, NMINF 5660, EDEG 12, EMIN 34, EMINF 980, 10 h, 15 min, tens-of-seconds 3 | 55.676100° N, 12.568300° E, 10 kn, 10:15:30 UTC |

Not available: real Tier III, P25, NXDN control-channel captures. The first such recording should be added to
`testdata/` with its decoded grants as the reference.

All vectors above run as unit tests (names in Implementation status). Still no real capture.

---

## 12. Open questions / uncertainties
1. Capacity Plus: rest LSN width (4 or 5 bits) in the site status and the Short LC; site-number bits in the Short LC;
   the meaning of the private/data flag octet; whether TG IDs above 255 exist (status carries 8 bits).
   Still open: the code reads the LSN 9-16 bitmap as always present and the private/data list as flag,
   bitmap, 16-bit IDs (`shortcut:` in `trunk_dmr::capplus_active`).
2. Connect Plus: NET width in Short LC 9/10; meaning of the call-option octet beyond 2/3; neighbour report layout.
3. XPT: state value 1; group-call address = TG low byte or hash; whether FLCO 9 appears only in terminators; FID
   0x08 vs 0x68 differences.
   Still open: the code takes state 3 with address 0 as "repeater not present" (`shortcut:` in `dmr.rs`).
4. LRRP: speed units; altitude and circle-3d layouts; type 0x04 vs 0x05 for immediate requests; whether the length
   octet can be a varint for long messages.
5. P25: service-option bit meanings beyond emergency/encrypted/duplex/packet/priority; behaviour of offset 0 in
   IDEN_UP (simplex vs "no offset").
6. NXDN: CAC interleave direction was taken to match the existing SACCH convention; confirm with a real RCCH frame.
   Type-D message layouts not extracted.
   **Resolved:** the direction is confirmed against the standard figures (`docs/specs/nxdn-cc.md` P6;
   tests `interleaver_matches_figure`, `worked_examples_w1_to_w3_coding`). Type-D SCCH layouts are in nxdn-cc.md §8
   and decoded (`type_d_scch_vector`). A real RCCH frame is still missing.
7. Tier III: vendor systems (Capacity Max, Hytera Tier III) may use FID ≠ 0 grants; not covered.
   Still open. The 0x38 clash of §3.6 is settled in code: 0x38 is TD_GRANT_MI only on a carrier known to
   be Tier III (`opcode_0x38_by_tier`).

---

## Sources
Public standards (implementer may read these too):
- ETSI TS 102 361-1 V2.7.1 (2026-05), DMR air interface: data types (table 9.22), CRC masks (B.21/B.22), MBC (§7.4),
  Short LC in CACH (§7.1.4, B.2.3), Hamming (17,12,3) (B.3.3), CRC-8 (B.3.7), CRC-9 (B.3.10), rate ¾ trellis (B.2.4),
  data headers and blocks (§8.2), SAP (table 9.31), UDT format (table 9.51).
  https://www.etsi.org/deliver/etsi_ts/102300_102399/10236101/02.07.01_60/
- ETSI TS 102 361-2 V2.5.1 (2023-05): Activity Update Short LC (§7.1.3.2).
  https://www.etsi.org/deliver/etsi_ts/102300_102399/10236102/02.05.01_60/
- ETSI TS 102 361-3 V1.3.1 (2017-10): UDP/IPv4 header compression (§5.6, §7.2), text port 5016, LIP port 5017.
  https://www.etsi.org/deliver/etsi_ts/102300_102399/10236103/01.03.01_60/
- ETSI TS 102 361-4 V1.12.1 (2023-07), Tier III trunking: CACH/C_SYS_Parms (§5.1), SYScode structure (§6.3.2.2.1.1),
  voice payload procedures and late entry (§6.6.2.3–6.6.2.4), all PDUs in §7.1.1, Announcement_type (§7.2.19),
  CdefParms (§7.2.42), timers and addresses (Annex A), opcode list (B.1), SLCO list (B.2), NMEA UDT (B.3.6),
  channel plans (Annex C), hunting (Annex D). https://www.etsi.org/deliver/etsi_ts/102300_102399/10236104/01.12.01_60/
- NXDN TS 1-A v1.3 (Common Air Interface), TS 1-C v1.3 (Type-C trunking procedures), TS 1-F v1.0 (Type-D trunking
  procedures), © JVC KENWOOD and Icom, published openly by the NXDN Forum (its own download page asks for a contact
  form); copies read from https://www.qsl.net/k/kb9mwr/projects/dv/nxdn/ : CAC coding, LICH, SR, RCCH formats,
  message types and layouts, Location ID, channel, call timer, Tr_* timers, Type-D home/free repeater model.
- P25: TSBK and link-control layouts from general knowledge of TIA-102.AABB/AABC as already used in `p25.rs`,
  cross-checked field-by-field against SDRTrunk (below).

Reverse-engineering sources (GPL or mixed licence; read by the spec author only, facts restated):
- dsd-fme, https://github.com/lwvmobile/dsd-fme @ 8c21246: `src/dmr_csbk.c` (Cap+ 0x3E/0x3B/0x3A, Con+ 0x01/0x03/
  0x06/0x0C, XPT 0x0A, P_CLEAR handling, real CSBK bytes used for C1, N1, N2), `src/dmr_flco.c` (Short LC: Activity
  Update, SYS_Parms, Con+ 9/10, Cap+ 15, XPT 8), `src/dmr_pdu.c` (UDP port table, LRRP token parsing: position, time,
  heading, speed), `src/dsd_main.c` (default 1 s trunking hang time).
- SDRTrunk, https://github.com/DSheirer/sdrtrunk @ 23af7ae: `module/decode/dmr/message/data/csbk/motorola/*`
  (Cap+ site status, neighbours, preamble, data revert; Con+ voice/data grant, terminate, affiliation, registration),
  `.../csbk/hytera/*` (XPT site state, preamble, adjacent sites), `.../lc/shorty/*` (Cap+ rest, Con+ control/traffic,
  XPT short LCs), `.../lc/full/motorola/*`, `.../lc/full/hytera/*` (wide-area Cap+ LC, XPT channel grant and its
  sample bytes used for X2), `.../lc/LCOpcode.java`, `.../csbk/Opcode.java`, `.../message/type/Vendor.java` (feature
  set IDs), `dmr/channel/DMRLsn.java` (LSN ↔ LCN/slot), `module/decode/ip/*` (UDP port dispatch, LRRP header, packet
  types, token table, Point2d/3d, Circle2d/3d, Heading, Speed, Timestamp, Identity, Response codes, VarInt),
  `module/decode/p25/phase1/message/tsbk/standard/osp/*` (P25 grant, grant update, explicit update, UU grant, RFSS/NET
  status, IDEN_UP/IDEN_UP_VU/IDEN_UP_TDMA field positions and scaling), `.../tsbk/Opcode.java`.
