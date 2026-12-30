# Spec: JS8Call message layer (directed commands, inbox, relay, auto-reply preview)

- **Spec author:** a spec author (clean room). **Must not implement this spec.**
- **Implementer:** the implementer. Implement from this document, `js8.md` and `js8-tables.md` only; never open the JS8Call sources.
- **Sources:** JS8Call, https://github.com/js8call/js8call at commit `a7ff1be0b389` (GPL-3.0), the same commit `js8.md` was written from. Files read for facts only: `mainwindow.cpp` (command processing, auto-replies, relay, store-and-forward, heartbeat acknowledgement, transmit queue, macros, `since`), `varicode.cpp` (command table and sets, SNR format, callsign/grid helpers, checksums), `Inbox.cpp` / `Inbox.h` (inbox store), `messagewindow.cpp` (inbox display and reply), `messagereplydialog.cpp`, `Radio.cpp` (base callsign), `Configuration.cpp` (defaults only), `TransmitTextEdit.cpp` (upper-casing). Nothing was copied; tables of commands, formats and constants are reproduced as facts. Row in `KNOWLEDGE.md` § Provenance.
- **Worked examples** (section 9) were produced with **our own** `js8` crate (`build_frames`, `unpack`, `Reassembler`), which reproduces the reference vectors TV1–TV8 of `js8.md` bit for bit. The reply texts in them were derived by hand from the rules in this spec. They were not run through real JS8Call (open question 1).
- **Ground rules:** RustSDR is receive-first (`PURPOSE.md`). This spec adds decoding, display, an inbox, and a **preview** of the text JS8Call *would* send. Nothing here transmits, queues a transmission or keys a radio. The preview is text for the user to copy into their own transmitter software.
  - The `js8` crate still sends nothing. The app adds a **Send** button next to Copy. It hands the reply to RustSDR's existing JS8 transmit box, and the reply goes out in the next period only on that click. `PURPOSE.md` and `TRANSMISSION.md` now describe this one transmit path: a licensed operator's own rig, an explicit click, the built-in band plan. Nothing is ever sent automatically.

## Implementation status

- **Implemented in:** `crates/js8/src/directed.rs` (`Record`, `Inbox`, relay, reply preview; pure, no clock or I/O). Header-frame lookup and the `record` field of the `js8` event: `plugins/channels/js8/src/lib.rs`. Inbox UI under the JS8 compose box, saved as `js8_inbox.json` in the config folder (desktop only): `crates/sdr-app/src/ui/js8inbox.rs`.
- **Done:** sections 1.3 (both gaps), 1.4, 2, 2.1 with the inbox-only variant, 3, 3.1, 3.2, 4 (forward, final hop, path, display), 5.3, 6.2, 7.1 entry kinds, the 30-minute duplicate rule, read flags, the Reply menu of an inbox message (JS8Call-improved's Message Panel: to the sender, and for a message ending `FROM ORIG`, to ORIG through the sender with `MSG TO:` or to ORIG directly; it starts the text in the transmit box), 7.2 (reply text, its frames, own offset or random free 500–1000 Hz, earliest period, Copy), 8.
- **Done (settings):** 7.1 settings as `directed::Station` (Settings › Transmit › JS8 station): joined groups, info, status, HB/CQ/reply texts, version string, allow and block lists, avoid @ALLCALL, HB acknowledgements with their own block list, the per-station rate limit (default 15 min), pause during a QSO, relaying, an idle watchdog. 6.4 macros (`directed::expand`). 6.1 gates 2, 4, 5, 6, 10 and 11 and the heartbeat checks of 6.3 use `directed::Context` from the app (picked callsign, time since typing, text in the box, messages still arriving). Messages to a joined group are filed and answered like the user's own (AGN? not for groups).
- **Partial:**
  - `<MYVERSION>` is the user-entered version string; a reply that needs it while it is empty is marked approximate.
  - 5.2: personal messages only. There is no group fallback.
- **Not implemented:** automatic replies (on purpose: a reply goes out only on Send, see Ground rules).
- **Tests:** `crates/js8/src/directed.rs`: `e1_snr_query` … `e9_compound` (the worked examples of section 9), `base_and_to_me`, `relay_paths`, `all_32_commands_parse`, `station_settings_and_gates`. `crates/sdr-app/tests/ui_render.rs`: `js8_inbox_and_reply_preview`. `plugins/channels/js8`: `decodes_a_two_frame_message_from_iq` (the header frame's period is kept).
- **Deviations from this spec:**
  - 4.3: the example path `R2>R1>K1ORIG` does not follow the spec's own rule 3.1 (see the note in 4.3).
  - 7.2: there is a Send button (see Ground rules).
- **`shortcut:` limits in the code:**
  - `directed.rs`: an answer to `QUERY MSG` closes the oldest open Waiting entry from that holder, because the answer does not carry the ID.
  - `directed.rs`: there is no group fallback in 5.2 (group messages held for anyone, 48 h).
  - `js8inbox.rs`: automatic replies are left out on purpose. A reply goes out only on Send.

Terminology:

- **Frame:** what our decoder outputs for one JS8 signal in one period. That is 12 FRAME64 characters (72 payload bits) plus the 3-bit `i3` flags, i.e. 75 bits after the CRC-12 has been checked and removed. (The request called these "77-bit frames". JS8 has 72 + 3, not FT8's 77.)
- **Command record:** one complete reassembled directed message (section 2).
- `MYCALL` is the user's callsign as entered in RustSDR. `BASE(x)` is the base callsign (section 1.4).
- Quoted on-air text is shown exactly, including spaces. `·` marks a space where it matters.

---

## 1. Recap of the frame layer (already implemented)

All of this is specified in `js8.md` §2.2, §3 and tables T6–T8, and implemented in `crates/js8/src/message.rs`. It is repeated here only as far as the message layer depends on it.

### 1.1 Frame flags and frame types

| `i3` bit | Value | Name | Meaning |
|---|---|---|---|
| bit 72 | 4 | DATA | Fast-data frame (Fast, Turbo, Slow only): the whole payload is JSC text |
| bit 73 | 2 | LAST | Last frame of a message |
| bit 74 | 1 | FIRST | First frame of a message |

`i3 = 3` is a single-frame message, and `i3 = 0` is a middle frame.

| Payload bits 0–2 (DATA clear) | Type | Carries |
|---|---|---|
| `1xx` (Normal only) | Normal data | bit 1: 0 = Huffman (T5), 1 = JSC; then text and padding |
| `000` | Heartbeat / CQ | 50-bit sender (compound encoding), 16-bit extra (bit 15 = CQ flag, bits 0–14 = grid15), 3-bit CQ index (T8) |
| `001` | Compound | 50-bit callsign + grid15: supplies a `<....>` in the next directed frame |
| `010` | Compound directed | 50-bit TO callsign + packed command and number in the extra field |
| `011` | Directed | 28-bit FROM, 28-bit TO, 5-bit command (T6), FROM-/P bit, TO-/P bit, 6-bit number |

Callsign packing (28-bit standard, 50-bit compound) is in `js8.md` §3.2.1–3.2.2, grid packing in §3.2.3, numbers in §3.2.4, the group table in T7.

### 1.2 How a typed line becomes frames (`js8.md` §3.7)

`TO` + command (+ SNR number) → one directed frame, or a compound frame plus a compound directed frame if either callsign is compound. The rest of the line becomes data frames. If the command is checksummed (T6: codes 5, 9, 10, 11, 12, 13, 24), the sender appends `·` + 3-character CRC-16 checksum (`js8.md` §3.8) to that rest, but only if the rest is not empty. Heartbeats and CQs are single heartbeat frames. Free text with no directed header becomes `MYCALL:·` + text in data frames.

### 1.3 Reassembly (`js8.md` §3.9; `Reassembler` in `message.rs`)

One buffer is kept per audio offset (±10 Hz for Normal, ±16 Hz Fast, ±32 Hz Turbo, ±10 Hz Slow). A directed frame without LAST, or one with `<....>`, opens the buffer. Compound frames fill in `<....>` (the first one fills FROM, the next fills TO). Data frames are appended. On LAST the texts are joined, trailing whitespace is removed and the checksum is checked (a failure discards the message silently). A buffer idle for 60 s is closed as if LAST had arrived, and dropped after 90 s.

**What the existing code already does, and what this spec needs on top.** `Reassembler::push` returns a `Message` with `from`, `to`, `cmd` (T6 code), `num`, `grid` and `text` (checksum removed). That is the input to everything below. Two gaps:

1. **SNR, offset and time of the request.** JS8Call answers `SNR?` and acknowledges heartbeats with the SNR of the **directed (header) frame**. It files messages with the UTC time of the **earliest** frame and the offset of the directed frame. Today the plugin event (`plugins/channels/js8/src/lib.rs`, `event`) reports the SNR and offset of the frame that *completed* the message. For a single-frame request such as `SNR?` or a heartbeat they are the same. For multi-frame messages the buffer must also keep the header frame's SNR, offset, DT and UTC. Done. `Message::head` keeps the UTC of the first frame and the time and offset of the header frame. The plugin keeps the frames of the last two minutes and takes the SNR and DT from the header frame. `Record` carries `utc` (first frame) and `end_utc` (last frame).
2. **Display line.** JS8Call shows a complete command as `FROM: TO` + command text (T6, with its leading space) + (`·` + number text, if any) + (`·` + message text, if any). When the last frame has LAST, the line is right-trimmed and `·♢·` is appended. Example: `W9XYZ: K1ABC MSG HELLO FROM DENMARK ♢ `. (The number text is `format_snr` for codes 25 and 29, otherwise the plain integer.) Done: `Record::display`.

### 1.4 Base callsign

`BASE(c)`: if `c` contains `/`, split at the **first** `/`. If the part after it is at least as long as the part before it, keep the part after. Otherwise keep the part before. Upper-case the result. Examples: `K1ABC/P` → `K1ABC`, `VK2/K1ABC` → `K1ABC`, `K1ABC/MM` → `K1ABC`, `EA8/DL1XYZ` → `DL1XYZ`.

---

## 2. The command record

Each delivered message (from reassembly, or a single directed/heartbeat/CQ frame) becomes one record:

| Field | Content |
|---|---|
| `from` | Sender callsign (compound resolved). |
| `to` | Destination: a callsign, `@ALLCALL`, a group (`@…`), or `@HB` for heartbeats. |
| `cmd` | T6 command text **including its leading space** (first T6 entry for the code): `·SNR?`, `·MSG`, `·MSG·TO:`, `>`, `·`, … Heartbeat → `·HEARTBEAT`, CQ → `·CQ`. |
| `extra` | The number as text (`-07`, `+12` for codes 25/29, else plain), or empty. |
| `grid` | From heartbeat/CQ/compound frames, else empty. |
| `text` | Data text: trailing whitespace removed, checksum and the space before it removed, leading whitespace removed for checksummed commands. |
| `snr`, `offset`, `dt`, `utc`, `submode` | From the header frame (1.3 gap 1). |
| `last` | Whether a LAST flag was seen (false if closed by the 60 s timeout). |
| `path` | Relay path (section 4), filled in during processing. Empty otherwise. |

Heartbeat frames become `from` → `@HB`, `·HEARTBEAT`, with the grid. CQ frames become `from` → `@ALLCALL`, `·CQ`, with the grid, and `text` = the CQ text from T8.

A record whose `from` or `to` is still `<....>` (the compound frame never arrived) is shown but otherwise ignored.

### 2.1 Who a record is for

Evaluated in this order:

| Name | Rule (exact JS8Call behaviour) |
|---|---|
| **all-call** | `to` contains the substring `@ALLCALL` or `@HB`. |
| **to me** | `to` equals `MYCALL` exactly, or equals `BASE(MYCALL)`. Note the asymmetry: if `MYCALL = K1ABC` and `to = K1ABC/P`, it is **not** to me. If `MYCALL = K1ABC/P` and `to = K1ABC`, it **is** to me. |
| **group** | `to` is exactly one of the groups the user has joined (setting; e.g. `@GROUP/1`, `@ARES`). |

A record that is none of these is only logged (heard list, heard-by graph, grids). JS8Call gives it no inbox entry and no reply.

**RustSDR extension (inbox only, never the reply preview):** also treat a record as *addressed to me (variant)* when `BASE(to) = BASE(MYCALL)` but it is not "to me". Show these in the inbox with a "sent to K1ABC/P" note, because JS8Call itself would ignore them.

---

## 3. Command semantics and how to parse `text`

On-air forms are shown from the sender's keyboard (what is typed), then what the receiver's record holds.

| Code | Typed | Record `cmd` / `extra` / `text` | Meaning, and what a receiver does |
|---|---|---|---|
| 0 | `CALL SNR?` (or `CALL?`) | `·SNR?` / – / – | Asks for a signal report. Auto-reply (6.2). |
| 1 | `CALL DIT DIT` | `·DIT·DIT` | Two dits. Nothing. |
| 2 | `CALL NACK` | `·NACK` | Negative acknowledgement. Nothing. |
| 3 | `CALL HEARING?` | `·HEARING?` | Which stations do you hear? Auto-reply. |
| 4 | `CALL GRID?` | `·GRID?` | What is your grid? Auto-reply. |
| 5 | `R1>R2>…>FINAL TEXT` | `>` / – / `R2>…>FINAL TEXT` | Relay (section 4). |
| 6 | `CALL STATUS?` | `·STATUS?` | Asks for the status text. Auto-reply. |
| 7 | `CALL STATUS TEXT` | `·STATUS` / – / text | The sender's status. Display. |
| 8 | `CALL HEARING C1 C2 …` | `·HEARING` / – / `C1 C2 …` | Stations the sender hears. **Every** receiver logs "from heard Ci" for each callsign in the text (callsign token rule, 3.1). |
| 9 | `CALL MSG TEXT` | `·MSG` / – / text | A message **for CALL's inbox**. Section 5. |
| 10 | `CALL MSG TO: C2 TEXT` (`TO:C2` also works) | `·MSG·TO:` / – / `C2 TEXT` | "Store TEXT for C2 at your station." Section 5. |
| 11 | `CALL QUERY MSG N` | `·QUERY` / – / `MSG N` | "Send me stored message N." Section 5. |
| 12 | `CALL QUERY MSGS` (or `QUERY MSGS?`) | `·QUERY·MSGS` / – / – | "Do you hold messages for me?" Section 5. |
| 13 | `CALL QUERY CALL C2` | `·QUERY·CALL` / – / `C2` | "Have you heard C2?" Auto-reply. |
| 14 | `CALL ACK` | `·ACK` | Acknowledgement (of MSG, MSG TO:, relay). Nothing. |
| 15 | `CALL GRID LOC` | `·GRID` / – / `FN42…` | The sender's grid. **Every** receiver records it for the sender (Maidenhead tokens `AA00`, `AA00AA`, … in the text; `RR73` is not a grid). |
| 16 | `CALL INFO?` | `·INFO?` | Asks for the info text. Auto-reply. |
| 17 | `CALL INFO TEXT` | `·INFO` / – / text | The sender's info. Display. |
| 18–23 | `FB`, `HW CPY?`, `SK`, `RR`, `QSL?`, `QSL` | – | Conversation words. Nothing. |
| 24 | `CALL CMD TEXT` | `·CMD` / – / text | Generic command. JS8Call does nothing with it. |
| 25 | `CALL SNR -07` | `·SNR` / `-07` | Signal report (usually a reply). Display. |
| 26, 27 | `CALL NO`, `CALL YES …` | `·NO`, `·YES` / – / text | Answers. `YES MSG ID N` and `YES ±NN (AGE)` are replies (section 5, 6.2). |
| 28 | `CALL 73` | `·73` | Goodbye. Nothing. |
| 29 | `CALL HEARTBEAT SNR -07 [MSG ID N]` | `·HEARTBEAT·SNR` / `-07` / `MSG ID N` or empty | Heartbeat acknowledgement (6.3). |
| 30 | `CALL AGN?` | `·AGN?` | "Repeat your last transmission." Auto-reply. |
| 31 | `CALL TEXT` | `·` / – / text | Directed free text (chat). Display. |

### 3.1 Callsign token (used by relay, `*DE*` trailers, `HEARING`, `QUERY CALL`)

A **relay-style callsign** is, in order:

1. an optional prefix of 1–4 characters from `A-Z0-9` followed by `/`;
2. a base: optionally one `A-Z0-9`, then one `A-Z0-9`, then one digit `0-9`, then 0–3 letters `A-Z`;
3. an optional suffix of `/` followed by 1–4 characters from `A-Z0-9`.

It must start at a word boundary. Matching follows ordinary regex backtracking. An equivalent pattern is `(?:[A-Z0-9]{1,4}/)?[A-Z0-9]?[A-Z0-9][0-9][A-Z]{0,3}(?:/[A-Z0-9]{1,4})?`.

Note that a token of just two digits or a digit-letter pair such as `73`, `5W` or `9A` fits the base too.

For `HEARING` lists and `QUERY CALL`, use a looser rule: take tokens of `@`/`A-Z`/`0-9`/`/` that are valid callsigns by `js8.md` §3.2 (standard or compound), and skip anything that is a Maidenhead grid. For `QUERY CALL` only the **first** such callsign counts.

### 3.2 Numbers in text

- **SNR text:** a sign is always shown and at least two digits: `+00`, `+05`, `+12`, `-07`, `-24`. Values outside −60…+60 give an empty string. (`format_snr` in `message.rs` already does this.)
- **Message ID:** decimal, no padding, ≥ 1.
- **Age** (`QUERY CALL` reply), from seconds `d` since last heard: `d ≥ 86400` → `⌊d/86400⌋D`; `d ≥ 3600` → `⌊d/3600⌋H`; `d ≥ 60` → `⌊d/60⌋M`; `d ≥ 15` → `(d − d mod 15)S`; else `NOW`. JS8Call builds it in lower case (`15s`, `now`), but its send box upper-cases everything, so on air it is `15S`, `NOW`, `3M`, `2H`, `1D`.

---

## 4. Relay (`>`)

### 4.1 Writing a relay path

The sender types `R1>FINAL TEXT`, or a chain `R1>R2>…>FINAL TEXT`. Callsigns are joined by `>` with no spaces, and a space separates the final callsign from the text. On air this is one directed frame `MYCALL → R1` with command `>` (code 5), then data frames carrying `R2>…>FINAL TEXT` + `·` + checksum (example: `js8.md` "More frame-builder outputs", `W9XYZ>K2DEF HI THERE`). The TEXT may itself begin with a command word: `R1>FINAL SNR?`, `R1>FINAL MSG HELLO`, `R1>FINAL MSG TO: C2 HELLO`, `R1>FINAL QUERY MSGS`, `R1>FINAL GRID?`.

### 4.2 At a relay station (record `cmd = >`, to me, not all-call, relaying not switched off)

Let `T` = record text. If `T` starts with a relay-style callsign (3.1) immediately followed by `>` or a space, and the character after that `>`/space is a letter, digit or underscore (a word boundary), **and** the record is not addressed to a joined group:

- It is a forward. Build `T'` = `T` with that one `>`/space separator replaced by `>`. The station sends **`T'·*DE*·FROM`**, where FROM is the record's sender.
- Example: from K2DEF, text `K1ABC MSG HI THERE` → forward text `K1ABC>MSG HI THERE *DE* K2DEF`. On air: `W9XYZ → K1ABC`, `>`, data `MSG HI THERE *DE* K2DEF` + checksum.
- The relay station sends no ACK to the originator. It only forwards.

Otherwise this station is the **final hop** (4.3).

Consequence of the rule: at every hop the next callsign is followed by `>` in the forwarded text, so the receiver of the forward again sees a `>` command. The trailers accumulate: `… *DE* ORIG *DE* R1 *DE* R2`.

### 4.3 Final hop: building the return path

**Path** = the record's FROM, then the callsigns of all trailers **in reverse order of appearance**, joined by `>`. A trailer is whitespace, then `*DE*` or `VIA`, then whitespace, then a relay-style callsign (3.1) that ends at a word boundary. The path is therefore the route back, nearest hop first, ending with the originator.

Example: final text `HI *DE* K1ORIG *DE* R1` received from R2 → path `R2>R1>K1ORIG`.

The implementation gives `R2>R1` for this text. `K1ORIG` has four letters after the digit, so it is not a relay-style callsign by 3.1, and its trailer is not taken. With a 3-letter suffix, `HI *DE* K1ORG *DE* R1` gives `R2>R1>K1ORG` (test `relay_paths` in `directed.rs`). The implementation follows the rule in 3.1; the example does not match that rule.

Then, unless `T` starts with `ACK`:

1. Each callsign in the path is logged as heard "through" FROM (third-party; JS8Call files these with SNR −64).
2. Read the first word `w` of `T` (split on single spaces).
   - If `·w` is a T6 command (`SNR?`, `MSG`, `QUERY`, `GRID?`, …), drop `w`.
   - Then if `w` was `MSG` and the next word is `TO:`, the command is `·MSG·TO:` and `TO:` is dropped. If the next word starts with `TO:` (as in `TO:C2`), the command is `·MSG·TO:` and the word is replaced by what follows `TO:`.
   - If `w` was `QUERY` and the next word is `MSGS` or `MSGS?`, the command is `·QUERY·MSGS` and that word is dropped. If the next word is `CALL`, the command is `·QUERY·CALL` and that word is dropped.
   - (`w` itself may also already be a full T6 text such as `?`.)
3. If the resulting command is an **auto-reply** command (T6 "Auto-reply = yes": codes 0, 2, 3, 4, 6, 9, 10, 11, 12, 13, 14, 16, 30), a new record is processed **immediately, ahead of anything else**. It has the same `from`/`to`/offset/SNR/time, `cmd` = that command, `text` = the remaining words joined by single spaces (**trailers included**), and `path` = the path. Section 6 then answers it. For every command except `·MSG…` and `·QUERY…`, the reply is addressed to the **path** instead of FROM.
4. Otherwise the reply is **`PATH·ACK`**. The text is displayed but **not** filed in JS8Call's inbox. (JS8Call's compile switch for storing plain relays is off. RustSDR files them anyway, 7.1.)

If `T` starts with `ACK` (an acknowledgement that came back along a path), nothing is sent. RustSDR shows it as a delivery confirmation.

Replies addressed to a path (`R2>R1>K1ORIG ACK`, `R2>R1>K1ORIG SNR -05`) are themselves relays: when sent they become `MYCALL → R2`, `>`, data `R1>K1ORIG ACK` + checksum, and they travel back hop by hop.

### 4.4 Display of a path

JS8Call's inbox "From" column shows the path reversed and joined with `·via·`. Path `R2>R1>K1ORIG` → `K1ORIG via R1 via R2`. A path with one callsign shows just that callsign.

---

## 5. Store-and-forward and JS8Call's inbox

### 5.1 The inbox store (per station, local)

JS8Call keeps one local database of records. Each record has:

- an **ID**: one integer sequence for the whole database, starting at 1, increasing, never reused (SQLite AUTOINCREMENT). IDs are only meaningful at the station that holds them; the `N` in `MSG ID N` is that station's row number.
- a **type**: `UNREAD`, `READ`, `STORE` or `DELIVERED`;
- **params**: `UTC` (`yyyy-MM-dd hh:mm:ss`), `TO`, `FROM`, `PATH`, `TDRIFT`, `FREQ` (dial + offset, Hz), `DIAL`, `OFFSET`, `CMD`, `SNR`, `SUBMODE`, plus optional `GRID`, `EXTRA` and `TEXT`.

| Type | Created when | `TO` | `FROM` | `CMD` | `PATH` |
|---|---|---|---|---|---|
| `UNREAD` | A `·MSG` arrives that is to me or to a joined group (not all-call), directly or as a relayed final-hop command | as received | the record's sender (for relays, the **last hop**, not the originator) | `·MSG·` (note the trailing space) | path (4.3); just FROM if direct |
| `READ` | The user opens an `UNREAD` record | unchanged | unchanged | unchanged | unchanged |
| `STORE` | A `·MSG·TO:` arrives (to me or to a joined group, not all-call, relaying on); or the user stores a message locally for a station | `BASE(C2)` | the record's sender (for relays, the last hop) | `·MSG·TO:` (local store: `·MSG·`) | path from `*DE*`/`VIA` trailers in the stored text |
| `DELIVERED` | A `STORE` record was sent out in answer to `QUERY MSG N` | unchanged | unchanged | unchanged | unchanged |

`TEXT` is stored exactly as received after checksum removal: trimmed, with any `*DE* …` trailers left in. For `MSG TO:` the text is split on single spaces. The first word is C2, and the rest, joined with single spaces and trimmed, is the stored text.

### 5.2 "Is there a message for X?" (next message ID)

For callsign X, the next message is the lowest ID among the first 10 `STORE` records whose `TO` matches X (SQL `LIKE`, so case-insensitive) and whose trimmed `TEXT` is non-empty. If there is none, the same search is repeated with `BASE(X)`.

For group G and callsign X, the next group message is the lowest-ID `STORE` record with `TO` matching G, non-empty text, `UTC` within the **last 48 hours**, and **not yet delivered to X**. Group messages are delivered once per callsign and stay `STORE`.

### 5.3 The on-air dialogue

| Step | On air (typed by) | Answered by the holding station (if it auto-replies, 6.2) |
|---|---|---|
| Deposit | `ORIG: HOLDER MSG TO: DEST TEXT` | `ORIG ACK`. If relayed, `PATH ACK`, where PATH comes from the trailers in TEXT. |
| Ask | `DEST: HOLDER QUERY MSGS` | `DEST YES MSG ID N`, or `DEST NO` if none. With more than one waiting, `DEST YES MSG ID N +K`: K more after N (JS8Call-improved's waiting count). Sent to `@ALLCALL`: only `YES` replies; stations with nothing stay silent. Sent to a joined group G: if no personal message, look for a group message for G. |
| Heartbeat | `DEST: @HB HEARTBEAT GRID` | `DEST HEARTBEAT SNR ±NN MSG ID N` (the `MSG ID N` part only if a message waits, `+K` when K more wait; 6.3) |
| Push | the holder hears DEST | `DEST RETRIEVE MSG N` (free text): JS8Call-improved sends it every 15 min for a recipient heard in the last 15 min, once per message per 8 h, not while a callsign is selected or a message is arriving. RustSDR offers it as a reply to send when it hears DEST, under the same limits. DEST files it as Waiting. |
| Fetch | `DEST: HOLDER QUERY MSG N` | `DEST MSG TEXT FROM ORIGFROM`, followed by `NEXT MSG ID M` (and `+K`) when more wait for DEST. Answered only if record N exists, has non-empty text, and its `TO` equals the requester or `BASE(requester)`, or `TO` is a group (starts with `@`). The record is marked `DELIVERED` once the reply is actually queued and sent (personal), or the requester is added to the group record's delivered list (group). Record N may be of any type. |
| Receipt | `HOLDER: DEST MSG TEXT FROM ORIGFROM` | DEST files it as `UNREAD` (FROM = HOLDER) and replies `HOLDER ACK`. |

For a request that arrived over a relay path, "requester" is the **last** callsign of the path (the originator), and the reply is addressed to the path: `PATH YES MSG ID N`, `PATH MSG TEXT FROM ORIGFROM`.

`ORIGFROM` is the stored record's `FROM` param, which is the **last hop** that deposited it. For a relayed deposit, the real originator appears only in the `*DE*` trailer inside TEXT.

### 5.4 Replying from JS8Call's inbox

The inbox "Reply" button fills the send box with **`PATH·MSG·[MESSAGE]`**, where PATH is the record's stored path (just FROM for a direct message). `[MESSAGE]` is a placeholder the user types over. Example: `W9XYZ>K2DEF MSG [MESSAGE]`.

---

## 6. Auto-reply rules (what JS8Call sends by itself)

### 6.1 Gates, in order

For each record, after it has been logged and displayed, these checks run in order. The first one that fails ends processing with no reply. The **preview reason** to show is in brackets.

1. `from` or `to` still `<....>` → stop [compound callsign missing].
2. All-call, the user has "avoid @ALLCALL" on (default **off**), and `cmd` is not `·CQ`, `·HB` or `·HEARTBEAT` → stop [@ALLCALL ignored].
3. Not all-call, not to me, not a joined group → stop [not for you].
4. An allow list is set and neither `from` nor `BASE(from)` is on it → stop [not on allow list]. `from` or `BASE(from)` is on the block list → stop [blocked].
5. All-call and this station's all-call/heartbeat was already answered within the last 15 minutes → stop [answered this station < 15 min ago].
6. The idle watchdog has tripped → stop [idle].
7. Relayed auto-reply command (has `path`) other than `·MSG…` / `·QUERY…`: address the reply to `path`.
8. Build the reply (6.2), or handle a heartbeat (6.3). No reply text → stop.
9. All-call and auto-reply is off → stop. For a reply to me/a group with auto-reply **off**, JS8Call still puts the text in the send box but does not key up [auto-reply off: text offered, not sent].
10. Text in the user's send box → stop [you are typing].
11. Another message addressed to me is still being received (an open reassembly buffer whose `to` is me) → stop [incoming message in progress].
12. All-call: remember this station for gate 5.
13. Queue the reply. If "confirm auto-replies" is on (default **on**), a dialog asks first and gives up after 90 s.

Defaults (JS8Call, for the preview's settings): auto-reply on at start-up = on, confirm = on, relay disabled = off, avoid @ALLCALL = off, heartbeat pause during QSO = on, callsign aging = 0 (off), groups = none, allow/block lists = empty, status text = `IDLE <MYIDLE> VERSION <MYVERSION>`, info text = empty.

### 6.2 Reply table

`REQ` = the record's `from`, or the path (gate 7 and section 5.3). `SNR` = the request's SNR as measured by our receiver, formatted per 3.2. Replies marked † are never sent for all-call records; ‡ means not for groups either.

| Request `cmd` | Condition | Exact reply text |
|---|---|---|
| `·SNR?` † | – | `REQ SNR SNR`, e.g. `W9XYZ SNR -07` |
| `·INFO?` † | info text non-empty | `REQ INFO ` + info with macros expanded (6.4) |
| `·STATUS?` † | status text non-empty | `REQ STATUS ` + status with macros expanded |
| `·GRID?` † | grid set | `REQ GRID ` + the **whole** configured grid (4–12 characters, as entered) |
| `·HEARING?` † | – | `REQ HEARING` then `·C` for up to 4 callsigns from the heard list, most recently heard first. Skip the requester (compared with the exact `from` string; for a relayed request that is the path, so nobody is skipped). Skip calls older than the aging limit if aging is on. With no calls the reply is just `REQ HEARING`. |
| `>` † | relaying on | forward or final hop, section 4 |
| `·MSG·TO:` † | relaying on | file `STORE`; reply `FROM ACK`, or `PATH ACK` if the text carried trailers |
| `·AGN?` ‡ | the user transmitted before | the full text of the last transmission, right-trimmed. **RustSDR cannot know this**: preview shows "would repeat your last transmission". |
| `·MSG` † | – | file `UNREAD`; reply `FROM ACK`, or `PATH ACK` if the path has more than one callsign |
| `·QUERY` † | text is `MSG N` and 5.3 conditions hold | `REQ MSG TEXT FROM ORIGFROM[ NEXT MSG ID M[ +K]]` |
| `·QUERY·MSGS` | auto-reply on | `REQ YES MSG ID N[ +K]` (5.2; group fallback), else `REQ NO` (not for all-call) |
| `·QUERY·CALL` | auto-reply on; the first callsign in text was heard (exact or base match) within aging | `REQ YES SNR (AGE)`, with SNR and age of the **last time that station was heard** (3.2). Not heard: no reply. |
| `·HEARTBEAT` | 6.3 | `FROM HEARTBEAT SNR SNR[ MSG ID N[ +K]]` |
| `·ACK`, `·NACK`, `·CMD`, `·HEARTBEAT·SNR`, `·CQ`, all others | – | none |

Every reply text is upper-cased before it is sent (the send box upper-cases). The preview must show the upper-cased text.

### 6.3 Heartbeat acknowledgement

Sent for a `·HEARTBEAT` record only if all of these hold. Gates 1–6 of 6.1 apply; gates 9–13 do not, except confirmation.

- the current submode can send heartbeats (Normal, Fast, Slow; **not** Turbo or Ultra);
- heartbeat mode, auto-reply and heartbeat acknowledgements are all switched on;
- no reassembly buffer is open at all (any offset). This is JS8Call's "intelligent" HB ACK: no acknowledgement while message traffic is in the passband;
- if "pause heartbeats during QSO" is on (default), no callsign is selected in the UI;
- the sender (or its base) is not on the heartbeat block list.

Text: `FROM HEARTBEAT SNR SNR`, followed by `·MSG ID N` if 5.2 finds a message for FROM (or, for a joined-group heartbeat, a group message), and `·+K` when K more wait. Then trimmed. Example: `W9XYZ HEARTBEAT SNR -12`, or `W9XYZ HEARTBEAT SNR -12 MSG ID 1`. After queueing, the station is remembered for gate 5 (15 min). On air this is a directed frame with code 29 and number −12, plus data `MSG ID 1` (no checksum).

### 6.4 Macros in INFO / STATUS

Before sending, each of these tokens is replaced by its value, and the value is upper-cased:

| Token | Value |
|---|---|
| `<MYCALL>` | user's callsign |
| `<MYGRID4>`, `<MYGRID12>` | first 4 / 12 characters of the grid |
| `<MYINFO>`, `<MYSTATUS>` | info / status text (themselves macro-expanded once) |
| `<MYHB>`, `<MYCQ>`, `<MYREPLY>` | the user's custom HB / CQ / reply texts |
| `<MYVERSION>` | the JS8Call version, without `-devel` / `-rc` |
| `<MYIDLE>` | time since the user last typed, in the age format of 3.2, with `NOW` → `0M` |
| `<CALL>`, `<SNR>`, `<TDELTA>` | the selected callsign, its SNR (if > −31), its time delta in `N ms` |

After that, any remaining `<…>` token is deleted. RustSDR cannot know `<MYVERSION>` or `<MYIDLE>`: the preview uses a user-entered version string (empty by default) and `0M`, and marks the reply "approximate".

### 6.5 Timing and offset

- **Directed replies** go out on the user's **own current transmit offset**, as normal-priority messages, in the first period that starts after the reply is queued (and confirmed, if confirmation is on). JS8Call decodes and queues within the first seconds of the next period, and may still start late within the late-start window (`js8.md` §1.5, about 2 s into a Normal period). So the earliest reply is in the period right after the request's last frame. Usually it is the one after that, or whenever the user confirms.
- **Heartbeat acknowledgements** go on a **random free offset between 500 and 1000 Hz** (50 Hz slots, free = nothing heard within ±50 Hz in the last 30 s), or on the user's own offset if "heartbeat anywhere" is on. Their priority is just above low, so the "no low-priority transmission within 30 s" rule does not hold them back.
- Multi-frame replies take one period per frame (`js8.md` §1.5).

---

## 7. What RustSDR builds (no automatic sending)

### 7.1 Inbox (messages for the user)

Settings: `MYCALL`, grid, joined groups (default none), info text, status text, version string, "heartbeat acknowledgements" (default on), "relaying" (default on), "avoid @ALLCALL" (default off). If the app already holds a station callsign and grid (e.g. `TxPrefs` in `crates/sdr-app/src/ui/transmit.rs`), reuse them rather than adding a second copy. The inbox uses `TxPrefs` call and grid. The other settings live in `directed::Station` (Settings › Transmit › JS8 station; see Implementation status).

Entries are created from records (section 2), one per event:

| Entry kind | Trigger | Shown |
|---|---|---|
| **Message** | `·MSG` to me / a joined group (direct), **or** a relay final hop to me whose command is `·MSG` (4.3 step 3) | from (path shown per 4.4), to, UTC, dial+offset, SNR, text |
| **Relayed text** | relay final hop to me, not a command, not starting with `ACK` (JS8Call shows these but does not file them) | as Message, labelled "relayed" |
| **Delivered from store** | `·MSG` to me whose text ends with `·FROM·<callsign>` (the 5.3 fetch answer), optionally followed by `·NEXT·MSG·ID·M[·+K]` | as Message, without the `NEXT` part. Also show "originally from <callsign>", and close the matching *Waiting* entry from the same holder. A `NEXT` part files a new *Waiting* entry for M. |
| **Waiting at a station** | `·YES` to me with text `MSG ID N[ +K]`, `·HEARTBEAT·SNR` to me with text `MSG ID N[ +K]`, or free text `RETRIEVE MSG N` to me | "HOLDER holds message N for you", with "(and K more)". Suggested command `HOLDER QUERY MSG N`. |
| **Overheard deposit** | any `·MSG·TO:` (to anyone) whose first text word equals `MYCALL` or `BASE(MYCALL)` | "ORIG asked HOLDER to store for you: TEXT". The ID is not known (it is assigned privately by HOLDER). |
| **In transit** | any `>` record (to anyone) whose relay chain in the text names `MYCALL` as next or final hop | "relay to you via R1 …" |
| **Held for others** | `·MSG·TO:` addressed to me (someone asked *my* station to store) | RustSDR assigns its own ID: next integer, starting at 1, never reused. Used by the QUERY MSGS / QUERY MSG / HB previews. Marked delivered when the user ticks "sent". |
| **Ack** | `·ACK` to me, or a relay final hop to me whose text starts with `ACK` | "your message was acknowledged by …" |

Rules:

- Records that fail their checksum never arrive (reassembly drops them). Nothing is filed.
- Store text exactly as received (trailers included). Display may additionally list the parsed path.
- **Duplicates:** the same `from`, `to`, `cmd` and `text` within 30 minutes updates the existing entry ("heard 2×") instead of adding one. (RustSDR choice: senders resend when no ACK arrives. JS8Call files every copy.)
- Unread/read flag per entry, cleared when the entry is opened (as JS8Call does).
- The "addressed to me (variant)" extension of 2.1 applies to Message, Waiting and Ack entries.
- Persist the inbox across restarts in the app's data directory, like other per-user state. Callsigns are public amateur identifiers, but the inbox is the user's own traffic: never send it anywhere.

### 7.2 Auto-reply preview

For every record that is to me, all-call, or to a joined group, run sections 4 and 6 with the user's settings, the receiver's heard list and the **Held for others** store, and show **one** of:

- **Would reply:** the exact upper-cased reply text; the frames our `build_frames(reply, MYCALL, grid, None, submode)` produces (12 characters + `i3` each, for checking); where (own offset, or "random free 500–1000 Hz" for HB acks); the earliest period start (UTC) per 6.5; and "after your confirmation" when confirm is on. Provide a "copy text" button. ~~Never a send button.~~ The app also shows a Send button. It passes the reply to the JS8 transmit box and sends it in the next period, only when clicked (`crates/sdr-app/src/ui/js8inbox.rs`). See Ground rules.
- **Would forward (relay):** the forward text of 4.2.
- **Would not reply:** the bracketed reason from 6.1, or the 6.2/6.3 condition that failed.

Also offer, as a convenience and not as an auto-reply: the inbox reply template `PATH MSG [MESSAGE]` (5.4), and the fetch command `HOLDER QUERY MSG N` for Waiting entries.

The heard list used for `HEARING?`/`QUERY CALL` is RustSDR's own (every `from` decoded, with last SNR and UTC). It approximates what the user's JS8Call has heard.

---

## 8. Parsing checklist for the implementer

1. Reassembler output → record (section 2), keeping the header frame's SNR/offset/UTC.
2. Classify (2.1).
3. For `>`: forward-or-final (4.2/4.3). For a final hop with a command, re-dispatch as that command with the path.
4. File inbox entries (7.1).
5. Compute the preview (7.2).
6. Display line (1.3 gap 2).

---

## 9. Worked examples (test vectors)

User: `MYCALL = K1ABC`, grid `FN42`, Normal submode, all settings at their defaults, auto-reply on, heartbeat mode and HB acks on. Other stations are fictional (W9XYZ, K2DEF, N0XYZ). Frames are as our decoder outputs them (`text`, `i3`) and arrive in consecutive periods at the same offset. "Preview frames" are what `build_frames` makes for the reply text with `my_call = K1ABC`, `grid = FN42`, no selected call, Normal.

### E1. SNR query → SNR report

| Frame | `i3` | Display |
|---|---|---|
| `VoxlT-uOHm00` | 3 | `W9XYZ: K1ABC SNR? ` |

Record: from `W9XYZ`, to `K1ABC`, cmd `·SNR?`, text empty. Our SNR of this frame: −7 dB. To me.
Preview: **`W9XYZ SNR -07`**, own offset, next period. Preview frames: `Vk64SVBkztaO` (3). This matches the frame in `js8.md` TV7 with FROM/TO swapped: here `K1ABC: W9XYZ SNR -07 `.

### E2. MSG to me (inbox)

| Frame | `i3` | Display |
|---|---|---|
| `VoxlT-uOHma0` | 1 | `W9XYZ: K1ABC MSG ` |
| `tYuNk3TyyjcV` | 0 | `HELLO FROM DENMARK 2` |
| `y9R7++++++++` | 2 | `93` |

The joined data is `HELLO FROM DENMARK 293`. The checksum `293` = CRC-16 of `HELLO FROM DENMARK`, which is OK. Record: cmd `·MSG`, text `HELLO FROM DENMARK`. Display line `W9XYZ: K1ABC MSG HELLO FROM DENMARK ♢ `.
JS8Call files: type `UNREAD`, TO `K1ABC`, FROM `W9XYZ`, PATH `W9XYZ`, CMD `·MSG·`, TEXT `HELLO FROM DENMARK`.
Inbox: Message from W9XYZ. Preview: **`W9XYZ ACK`**. Preview frames: `Vk64SVBkzsu0` (3). Reply template: `W9XYZ MSG [MESSAGE]`.

The same message in **Fast**: `VoxlT-uOHma0` (1), `UBXUuDtposP+` (4), `mbiV++++++++` (6). Same record.

### E3. Relay K2DEF → W9XYZ → K1ABC

Hop 1 (overheard, K2DEF typed `W9XYZ>K1ABC MSG HI THERE`):

| Frame | `i3` | Display |
|---|---|---|
| `Vk8lzVBkzsK0` | 1 | `K2DEF: W9XYZ> ` |
| `iX4+EBNGL7nr` | 0 | `K1ABC MSG HI T` |
| `zuianGd+++++` | 2 | `HERE K7T` |

Record: from K2DEF, to W9XYZ, cmd `>`, text `K1ABC MSG HI THERE` (checksum `K7T` OK). Not to me. Inbox: **In transit** "relay to you via W9XYZ". At W9XYZ, 4.2 gives the forward text `K1ABC>MSG HI THERE *DE* K2DEF`.

Hop 2 (W9XYZ's forward):

| Frame | `i3` | Display |
|---|---|---|
| `VoxlT-uOHmK0` | 1 | `W9XYZ: K1ABC> ` |
| `vTBWJz7rZyn+` | 0 | `MSG HI THERE *DE` |
| `zR9BCyxIy8u7` | 0 | `* K2DEF 9H` |
| `sF++++++++++` | 2 | `S` |

Record: from W9XYZ, to K1ABC, cmd `>`, text `MSG HI THERE *DE* K2DEF` (checksum `9HS` OK). To me, and the text does not start with a relay-style callsign, so this is the final hop. Path = `W9XYZ>K2DEF`. First word `MSG` → command `·MSG`, text `HI THERE *DE* K2DEF`.
JS8Call files: `UNREAD`, FROM `W9XYZ`, PATH `W9XYZ>K2DEF`, TEXT `HI THERE *DE* K2DEF`. The From column shows `K2DEF via W9XYZ`.
Preview: **`W9XYZ>K2DEF ACK`**. Preview frames: `Vk64SVBkzsK0` (1), `iWdk4fuv4WG6` (2), whose data is `K2DEF ACK QQH`. Reply template: `W9XYZ>K2DEF MSG [MESSAGE]`.

### E4. MSG TO: store-and-forward, ending in K1ABC's inbox

1. Deposit (overheard):

| Frame | `i3` | Display |
|---|---|---|
| `Vk8lzVBkzse0` | 1 | `K2DEF: W9XYZ MSG TO: ` |
| `iX4+EBIH3+Qc` | 0 | `K1ABC SEE YOU A` |
| `ns2vDIhNDgaZ` | 2 | `T 1800Z SKK` |

Record: from K2DEF, to W9XYZ, cmd `·MSG·TO:`, text `K1ABC SEE YOU AT 1800Z` (checksum `SKK` OK). W9XYZ files `STORE`: TO `K1ABC`, FROM `K2DEF`, PATH `K2DEF`, TEXT `SEE YOU AT 1800Z`, with some local ID (say 42). W9XYZ replies `K2DEF ACK` (frame `VoxlT-uY+qu0`, 3).
Inbox: **Overheard deposit** "K2DEF asked W9XYZ to store for you: SEE YOU AT 1800Z". No preview, because the record is not to me.

2. K1ABC heartbeats later. W9XYZ acknowledges:

| Frame | `i3` | Display |
|---|---|---|
| `VoxlT-uOHnqJ` | 1 | `W9XYZ: K1ABC HEARTBEAT SNR -12 ` |
| `vTA7BTAV++++` | 2 | `MSG ID 42` |

Record: cmd `·HEARTBEAT·SNR`, extra `-12`, text `MSG ID 42`. Inbox: **Waiting at W9XYZ**, ID 42. Suggested command `W9XYZ QUERY MSG 42`, frames `Vk64SVBkzsi0` (1), `vTDqkYMf3+++` (2) (data `MSG 42 XZI`). Auto-reply preview: none (`·HEARTBEAT·SNR` is not answered).

3. After K1ABC sends the query, W9XYZ answers:

| Frame | `i3` | Display |
|---|---|---|
| `VoxlT-uOHma0` | 1 | `W9XYZ: K1ABC MSG ` |
| `s03+Z8EmN9gK` | 0 | `SEE YOU AT 1800` |
| `xNk3abcUTfR+` | 0 | `Z FROM K2DEF ` |
| `vH8CK+++++++` | 2 | `+.7` |

Record: cmd `·MSG`, text `SEE YOU AT 1800Z FROM K2DEF` (checksum `+.7` OK). Inbox: **Delivered from store**, originally from K2DEF. It closes the "Waiting at W9XYZ #42" entry. Preview: **`W9XYZ ACK`** (`Vk64SVBkzsu0`, 3). W9XYZ marks record 42 `DELIVERED`.

### E5. QUERY MSGS to me, with a message held for the asker

Earlier, K2DEF sent `K1ABC MSG TO: W9XYZ MEET AT 1800Z` (to me). RustSDR filed it under **Held for others** as ID 1 (TO `W9XYZ`, FROM `K2DEF`, text `MEET AT 1800Z`). Preview of that deposit: `K2DEF ACK`.

| Frame | `i3` | Display |
|---|---|---|
| `VoxlT-uOHmm0` | 3 | `W9XYZ: K1ABC QUERY MSGS ` |

Preview: **`W9XYZ YES MSG ID 1`**. Frames: `Vk64SVBkzti0` (1), `vTA7BO7+++++` (2). With an empty store: **`W9XYZ NO`** (`Vk64SVBkzte0`, 3).
Then `W9XYZ: K1ABC QUERY ` + `MSG 1` (+ checksum) → preview **`W9XYZ MSG MEET AT 1800Z FROM K2DEF`**. Frames: `Vk64SVBkzsa0` (1), `-X91s2vDIhM+` (0), `zmSaippjBnId` (0), `z0++++++++++` (2), checksum `7N/`. Record 1 becomes delivered once the user ticks "sent".
All-call variant `K2DEF: @ALLCALL QUERY MSGS ` (`Vk8lzVGGOqm0`, 3): preview "YES" only if something is held for K2DEF, otherwise **would not reply**.

### E6. Heartbeat from another station

| Frame | `i3` | Display |
|---|---|---|
| `3+8PChtXOiZO` | 3 | `W9XYZ: @HB HEARTBEAT FN31 ` |

Record: from W9XYZ, to `@HB`, cmd `·HEARTBEAT`, grid FN31; all-call. SNR −12. Preview: **`W9XYZ HEARTBEAT SNR -12`** (`Vk64SVBkztqJ`, 3), on a random free offset 500–1000 Hz. With E5's held message: **`W9XYZ HEARTBEAT SNR -12 MSG ID 1`** (`Vk64SVBkztqJ` (1), `vTA7BO7+++++` (2)). A second heartbeat from W9XYZ within 15 min → would not reply [answered this station < 15 min ago]. In Turbo → would not reply.

### E7. QUERY CALL, HEARING?, GRID?

- `W9XYZ: K1ABC QUERY CALL ` + `K2DEF K/U`: frames `VoxlT-uOHmq0` (1), `v9PddQN9D0wd` (2). Text `K2DEF`. K2DEF was last heard 17 s ago at −5 dB → **`W9XYZ YES -05 (15S)`**, frames `Vk64SVBkzti0` (1), `vDIi3IB1W6KP` (2). Not heard → would not reply.
- `W9XYZ: K1ABC HEARING? ` (`VoxlT-uOHmC0`, 3). Heard list, newest first: W9XYZ, K2DEF, N0XYZ → **`W9XYZ HEARING K2DEF N0XYZ`** (requester skipped). Frames `Vk64SVBkzsW0` (1), `iWdk4jojGCG+` (2).
- `W9XYZ: K1ABC GRID? ` (`VoxlT-uOHmG0`, 3) → **`W9XYZ GRID FN42`**. Frames `Vk64SVBkzsy0` (1), `uskC++++++++` (2).

### E8. Lost middle frame

E4 step 1 with `iX4+EBIH3+Qc` missing: the joined data `T 1800Z SKK` fails its checksum. No record, no inbox entry, no preview. (Our `Reassembler` already returns nothing here; checked.)

### E9. Compound callsigns

`K1ABC/P` typed `W9XYZ/MM MSG HI`: frames `AURtg4xDWiD0` (1, compound `K1ABC/P`), `J+8PCiY-W+KO` (0, compound directed `W9XYZ/MM MSG`), `t0b-tvC+++++` (2, `HI DCQ`). Record: from `K1ABC/P`, to `W9XYZ/MM`, cmd `·MSG`, text `HI`.

- For a user `W9XYZ/MM`: to me → preview **`K1ABC/P ACK`**.
- For a user `W9XYZ`: **not** to me (2.1 asymmetry), so no preview. Inbox shows it as "addressed to me (variant)".

---

## Open questions

1. **No black-box check against real JS8Call.** Reply texts are derived from reading the source, and frames come from our own builder. A test that feeds E1–E7 as audio into JS8Call (auto-reply on, confirmation on) and compares the text it offers would settle exact spacing and case.
2. **Forks and versions.** Only `js8call/js8call` @ `a7ff1be0b389` was read. JS8Call-improved and older 2.2.x may differ: the heartbeat-ack text was `ACK`/`SNR` in older versions behind a compile switch, `HB` vs `HEARTBEAT`, and group messaging (48 h window) is recent.
3. **Message IDs.** On-air IDs are the holder's private database row numbers. RustSDR's **Held for others** IDs only match what the user's own software would answer if the user keeps the store in RustSDR. If the user runs JS8Call alongside, its IDs win, and the preview should say "ID from RustSDR's store".
   Still open: **Held for others** IDs come from RustSDR's own store (`Held.id`, from 1, never reused). The preview does not yet say "ID from RustSDR's store".
4. **SNR agreement.** Previews quote our SNR estimate (`js8.md` §5.4). It may differ by 1–2 dB from the user's JS8Call. The −60 dB floor question of `js8.md` open question 4 applies.
   Still open: our SNR estimator differs from `js8.md` §5.4 (see the Implementation status in `js8.md`). It floors at −60 dB.
5. **Relay-callsign false positives.** By the reference rule, a final-hop text starting with a callsign-shaped word such as `73 TNX` or `5W UP` is forwarded to "station" `73`/`5W`. We reproduce this in the preview (it is what JS8Call would do). The display could flag it.
   **Resolved:** reproduced as specified. `73 TNX` is forwarded (test `relay_paths`). The display does not flag it.
6. **Base-callsign asymmetry.** JS8Call does not treat `TO = K1ABC/P` as "to me" for `MYCALL = K1ABC`. We follow it for previews and add the inbox-only variant (2.1). The product owner should confirm that the variant is wanted.
   **Resolved:** implemented as specified. `is_to_me` follows JS8Call, and the inbox adds a "sent to …" entry for the variant (test `e9_compound`). Product confirmation is still to come.
7. **Group calls with `/`.** `MSG TO:` stores `BASE(C2)`, which turns a group like `@GROUP/1` into `@GROUP`. That is probably a reference bug. We store C2 as received for display and apply `BASE` only when matching.
   **Resolved:** `Held.to` keeps C2 as received; `BASE` is applied only when matching (`next_id`, the `QUERY` reply in `directed.rs`).
8. **AGN? and macros.** The preview cannot know the user's last transmission, `<MYVERSION>` or the real idle time. These are marked approximate or unavailable.
   **Resolved:** `AGN?` gives "would not reply" with the reason that RustSDR does not know the last transmission. `STATUS?` is marked approximate. `INFO?` gives "no info text set".
9. **Transmit code present.** `crates/sdr-app/src/ui/transmit.rs` already contains a JS8/FT8 transmit path, while `PURPOSE.md` and the brief for this spec say receive-only. This spec adds no send path. Whether the preview's "copy" may hand text to that compose box is a product decision outside this spec.
   **Resolved:** the preview has Copy and Send. Send hands the text to the JS8 transmit box and sends it only on that click (`js8inbox.rs`). `PURPOSE.md` now describes this transmit path.
