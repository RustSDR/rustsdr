//! The message layer on top of reassembly (`docs/specs/js8-messaging.md`): command records, who
//! they are for, relay paths, the user's inbox, and a preview of the reply JS8Call would send.
//! Pure (no clock, no I/O) and receive-only: nothing here sends or queues anything.

use crate::message::{
    EOT, Kind, Message, PLACEHOLDER, command_code, command_text, format_snr, has_checksum,
    is_callsign, is_snr_cmd, pack_grid,
};
use crate::modem::Submode;
use serde::{Deserialize, Serialize};

/// One complete directed message, heartbeat or CQ (spec section 2).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    pub from: String,
    /// A callsign, `@ALLCALL`, a group, or `@HB` for heartbeats.
    pub to: String,
    /// T6 command text with its leading space (` SNR?`, `>`, ` MSG TO:`), ` HEARTBEAT` or ` CQ`.
    pub cmd: String,
    /// The number: `-07` for SNR commands, else plain, or empty.
    pub extra: String,
    pub grid: String,
    /// Data text, checksum removed, trimmed.
    pub text: String,
    /// SNR, audio offset (Hz) and DT of the directed (header) frame.
    pub snr: i32,
    pub offset_hz: f64,
    pub dt: f64,
    /// UTC (s) of the period of the first frame, and of the last one.
    pub utc: f64,
    pub end_utc: f64,
    pub submode: Submode,
    /// A LAST flag ended it (false: closed by the 60 s timeout).
    pub last: bool,
    /// The route back, nearest hop first (`R2>R1>ORIG`), for relayed commands; else empty.
    pub path: String,
}

impl Record {
    /// A reassembled message as a record; `None` for free text and lone compound frames. Times and
    /// offset come from [`Message::head`]; SNR, DT and submode are the caller's.
    pub fn from_message(m: &Message) -> Option<Record> {
        let (to, cmd) = match m.kind {
            Kind::Heartbeat => ("@HB".to_string(), " HEARTBEAT".to_string()),
            Kind::Cq => ("@ALLCALL".to_string(), " CQ".to_string()),
            Kind::Directed | Kind::CompoundDirected => {
                (m.to.clone()?, command_text(m.cmd?).to_string())
            }
            _ => return None,
        };
        let extra = match (m.num, m.cmd) {
            (Some(n), Some(c)) if is_snr_cmd(c) => format_snr(n),
            (Some(n), _) => n.to_string(),
            _ => String::new(),
        };
        let text = m.text.trim_end();
        let text = if m.cmd.is_some_and(has_checksum) { text.trim_start() } else { text };
        let head = m.head.unwrap_or(crate::message::Head { start_s: 0.0, at_s: 0.0, freq_hz: 0.0 });
        Some(Record {
            from: m.from.clone()?,
            to,
            cmd,
            extra,
            grid: m.grid.clone().unwrap_or_default(),
            text: text.to_string(),
            offset_hz: head.freq_hz,
            utc: head.start_s,
            end_utc: head.start_s,
            last: m.last,
            ..Default::default()
        })
    }

    /// The line JS8Call shows (1.3 gap 2): `W9XYZ: K1ABC MSG HELLO ♢ `.
    pub fn display(&self) -> String {
        let mut s = format!("{}: {}", self.from, self.to);
        if self.cmd == " CQ" {
            s = format!("{s} {}", self.text);
        } else {
            s += &self.cmd;
            for part in [&self.extra, &self.text] {
                if !part.is_empty() {
                    s = format!("{s} {part}");
                }
            }
        }
        if !self.grid.is_empty() && matches!(self.cmd.as_str(), " CQ" | " HEARTBEAT") {
            s = format!("{s} {}", self.grid);
        }
        if self.last {
            s = format!("{} {EOT} ", s.trim_end());
        }
        s
    }
}

// ---------------------------------------------------------------- callsigns (1.4, 2.1, 3.1)

/// `BASE(c)` (1.4): `K1ABC/P` → `K1ABC`, `VK2/K1ABC` → `K1ABC`.
pub fn base_call(c: &str) -> String {
    let c = c.trim().to_uppercase();
    match c.split_once('/') {
        Some((a, b)) if b.len() >= a.len() => b.to_string(),
        Some((a, _)) => a.to_string(),
        None => c,
    }
}

/// `to` contains `@ALLCALL` or `@HB`.
pub fn is_all_call(to: &str) -> bool {
    to.contains("@ALLCALL") || to.contains("@HB")
}

/// "To me" exactly as JS8Call has it: `to = MYCALL` or `to = BASE(MYCALL)` (so `K1ABC/P` is not
/// to `K1ABC`, but `K1ABC` is to `K1ABC/P`).
pub fn is_to_me(to: &str, my_call: &str) -> bool {
    to == my_call || to == base_call(my_call)
}

fn word_char(c: Option<&u8>) -> bool {
    c.is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// Ends (byte offsets) of the relay-style callsigns (3.1) that start at `s[0]`, in the order a
/// backtracking regex tries them:
/// `(?:[A-Z0-9]{1,4}/)?[A-Z0-9]?[A-Z0-9][0-9][A-Z]{0,3}(?:/[A-Z0-9]{1,4})?`.
fn relay_calls(s: &[u8]) -> Vec<usize> {
    let an = |i: usize| s.get(i).is_some_and(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    let mut starts: Vec<usize> = (1..=4)
        .rev()
        .filter(|&k| (0..k).all(an) && s.get(k) == Some(&b'/'))
        .map(|k| k + 1)
        .collect();
    starts.push(0);
    let mut out = Vec::new();
    for p in starts {
        for opt in [1, 0] {
            let b = p + opt;
            if (opt == 1 && !an(p)) || !an(b) || !s.get(b + 1).is_some_and(u8::is_ascii_digit) {
                continue;
            }
            let letters = (0..3)
                .take_while(|l| s.get(b + 2 + l).is_some_and(u8::is_ascii_uppercase))
                .count();
            for l in (0..=letters).rev() {
                let e = b + 2 + l;
                if s.get(e) == Some(&b'/') {
                    let n = (0..4).take_while(|k| an(e + 1 + k)).count();
                    out.extend((1..=n).rev().map(|k| e + 1 + k));
                }
                out.push(e);
            }
        }
    }
    out
}

/// `w` is exactly one relay-style callsign.
fn is_relay_call(w: &str) -> bool {
    relay_calls(w.as_bytes()).contains(&w.len())
}

/// The callsigns of `*DE*` / `VIA` trailers in `t`, in order of appearance (4.3).
fn trailers(t: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut words = t.split_whitespace().enumerate().peekable();
    while let Some((i, w)) = words.next() {
        if i == 0 || !(w == "*DE*" || w == "VIA") {
            continue;
        }
        if let Some((_, next)) = words.peek() {
            let b = next.as_bytes();
            if let Some(e) = relay_calls(b).into_iter().find(|&e| !word_char(b.get(e))) {
                out.push(next[..e].to_string());
                words.next();
            }
        }
    }
    out
}

/// `from`, then the trailer callsigns of `text` last first: the route back (4.3).
fn path_from(from: &str, text: &str) -> String {
    let mut p = vec![from.to_string()];
    p.extend(trailers(text).into_iter().rev());
    p.join(">")
}

/// A path as JS8Call's inbox shows it (4.4): `R2>R1>ORIG` → `ORIG via R1 via R2`.
pub fn path_display(path: &str) -> String {
    path.split('>').rev().collect::<Vec<_>>().join(" via ")
}

/// The leading relay chain of a `>` record's text (`R2>K1ABC MSG HI` → `[R2, K1ABC]`, `MSG HI`).
fn relay_chain(t: &str) -> (Vec<&str>, &str) {
    let b = t.as_bytes();
    let (mut pos, mut calls) = (0, Vec::new());
    while let Some(e) = relay_calls(&b[pos..])
        .into_iter()
        .find(|&e| matches!(b.get(pos + e), Some(b'>' | b' ') | None))
    {
        calls.push(&t[pos..pos + e]);
        let sep = b.get(pos + e).copied();
        pos = (pos + e + 1).min(t.len());
        if sep != Some(b'>') {
            break;
        }
    }
    (calls, &t[pos..])
}

/// Commands JS8Call answers by itself (T6 "Auto-reply = yes").
const AUTO_REPLY: [u8; 13] = [0, 2, 3, 4, 6, 9, 10, 11, 12, 13, 14, 16, 30];

/// What a relay station does with a `>` record that is to it (4.2, 4.3).
#[derive(Clone, Debug, PartialEq)]
pub enum Hop {
    /// Pass it on with this text.
    Forward(String),
    /// It ends here. `cmd`: the command inside it, re-dispatched with the path.
    Final { path: String, cmd: Option<Box<Record>> },
}

/// Forward or final hop for a `>` record (4.2/4.3).
pub fn relay(r: &Record) -> Hop {
    let t = r.text.as_bytes();
    if let Some(e) = relay_calls(t)
        .into_iter()
        .find(|&e| matches!(t.get(e), Some(b'>' | b' ')) && word_char(t.get(e + 1)))
    {
        return Hop::Forward(format!("{}>{} *DE* {}", &r.text[..e], &r.text[e + 1..], r.from));
    }
    let path = path_from(&r.from, &r.text);
    let cmd = (!r.text.starts_with("ACK"))
        .then(|| split_command(&r.text))
        .flatten()
        .filter(|(code, _)| AUTO_REPLY.contains(code))
        .map(|(code, text)| {
            Box::new(Record {
                cmd: command_text(code).to_string(),
                text,
                path: path.clone(),
                ..r.clone()
            })
        });
    Hop::Final { path, cmd }
}

/// The command at the start of a final hop's text (4.3 step 2): (T6 code, the remaining words).
fn split_command(t: &str) -> Option<(u8, String)> {
    let mut words: Vec<&str> = t.split(' ').collect();
    let w = words[0];
    if w.is_empty() {
        return None;
    }
    let mut code = command_code(&format!(" {w}")).or_else(|| command_code(w))?;
    words.remove(0);
    match (w, words.first().copied()) {
        ("MSG", Some("TO:")) | ("QUERY", Some("MSGS" | "MSGS?" | "CALL")) => {
            code = if w == "MSG" { 10 } else if words[0] == "CALL" { 13 } else { 12 };
            words.remove(0);
        }
        ("MSG", Some(n)) if n.starts_with("TO:") => {
            code = 10;
            words[0] = &n[3..];
        }
        _ => {}
    }
    Some((code, words.join(" ")))
}

/// Seconds as JS8Call writes an age on air (3.2): `NOW`, `15S`, `3M`, `2H`, `1D`.
pub fn age(d: f64) -> String {
    let d = d.max(0.0) as u64;
    match d {
        86_400.. => format!("{}D", d / 86_400),
        3_600.. => format!("{}H", d / 3_600),
        60.. => format!("{}M", d / 60),
        15.. => format!("{}S", d - d % 15),
        _ => "NOW".into(),
    }
}

// ---------------------------------------------------------------- the user's settings (6.1, 6.4, 7.1)

/// The user's JS8Call station settings that change what would be answered (defaults: JS8Call's).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Station {
    /// Joined groups (`@ARES`): messages to them are for the user too.
    pub groups: Vec<String>,
    /// The texts sent for INFO? and STATUS?, and the user's HB, CQ and reply texts (6.4 macros).
    pub info: String,
    pub status: String,
    pub hb: String,
    pub cq: String,
    pub reply: String,
    /// What `<MYVERSION>` says (RustSDR cannot know the user's JS8Call version).
    pub version: String,
    /// Gate 4: with an allow list only those stations are answered; the block list never.
    pub allow: Vec<String>,
    pub block: Vec<String>,
    /// Gate 2: messages to @ALLCALL are ignored (CQ and heartbeats still count).
    pub avoid_allcall: bool,
    /// Heartbeat acknowledgements, stations never acknowledged, and at most once per this many
    /// minutes per station (gate 5).
    pub hb_ack: bool,
    pub hb_block: Vec<String>,
    pub ack_minutes: u32,
    /// No heartbeat acknowledgements while a callsign is selected (in a QSO).
    pub hb_pause_in_qso: bool,
    /// Forward relays and store messages for others.
    pub relay: bool,
    /// Gate 6: nothing is answered after this many minutes without typing (0 = off).
    pub idle_minutes: u32,
}

impl Default for Station {
    fn default() -> Self {
        Self {
            groups: Vec::new(),
            info: String::new(),
            status: "IDLE <MYIDLE> VERSION <MYVERSION>".into(),
            hb: "HB <MYGRID4>".into(),
            cq: "CQ CQ CQ <MYGRID4>".into(),
            reply: "HW CPY?".into(),
            version: String::new(),
            allow: Vec::new(),
            block: Vec::new(),
            avoid_allcall: false,
            hb_ack: true,
            hb_block: Vec::new(),
            ack_minutes: 15,
            hb_pause_in_qso: true,
            relay: true,
            idle_minutes: 0,
        }
    }
}

impl Station {
    /// `to` is a group the user joined.
    pub fn joined(&self, to: &str) -> bool {
        to.starts_with('@') && self.groups.iter().any(|g| g.trim().eq_ignore_ascii_case(to))
    }
}

/// `c` or `BASE(c)` on a callsign list (case and spaces ignored).
pub fn listed(list: &[String], c: &str) -> bool {
    let base = base_call(c);
    list.iter().map(|l| l.trim().to_uppercase()).any(|l| !l.is_empty() && (l == c.trim().to_uppercase() || l == base))
}

/// What the app knows about the moment a request came (gates 6, 10, 11 and the heartbeat checks).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    /// The callsign selected for a reply (a QSO is going on).
    pub selected: Option<String>,
    /// Seconds since the user last typed.
    pub idle_s: f64,
    /// Text in the transmit box.
    pub typing: bool,
    /// A directed message to the user is still arriving; any message is still arriving.
    pub receiving_for_me: bool,
    pub receiving_any: bool,
}

/// 6.4: the macros of an INFO/STATUS/HB/CQ/reply text replaced and upper-cased; true when a value
/// RustSDR cannot know (`<MYVERSION>` with no version set) went in.
pub fn expand(text: &str, call: &str, grid: &str, st: &Station, ctx: &Context) -> (String, bool) {
    let mut approximate = false;
    let mut out = text.to_string();
    let idle = match age(ctx.idle_s).as_str() {
        "NOW" => "0M".to_string(),
        a => a.to_string(),
    };
    let grid = grid.trim().to_uppercase();
    for (token, value) in [
        ("<MYINFO>", st.info.clone()),
        ("<MYSTATUS>", st.status.clone()),
        ("<MYHB>", st.hb.clone()),
        ("<MYCQ>", st.cq.clone()),
        ("<MYREPLY>", st.reply.clone()),
        ("<MYCALL>", call.to_string()),
        ("<MYGRID4>", grid.chars().take(4).collect()),
        ("<MYGRID12>", grid.chars().take(12).collect()),
        ("<MYIDLE>", idle),
        ("<CALL>", ctx.selected.clone().unwrap_or_default()),
    ] {
        out = out.replace(token, &value);
    }
    if out.contains("<MYVERSION>") {
        approximate |= st.version.trim().is_empty();
        out = out.replace("<MYVERSION>", st.version.trim());
    }
    // The texts go in first, so their own macros are replaced once; anything left over goes.
    while let (Some(a), Some(b)) = (out.find('<'), out.find('>')) {
        if b < a {
            break;
        }
        out.replace_range(a..=b, "");
    }
    (out.split_whitespace().collect::<Vec<_>>().join(" ").to_uppercase(), approximate)
}

// ---------------------------------------------------------------- inbox (7.1)

/// ` MSG ID n`, and ` +k` when k more messages wait after it (JS8Call's waiting count); empty for none.
fn msg_id_of(ids: &[u64]) -> String {
    match ids {
        [] => String::new(),
        [n] => format!(" MSG ID {n}"),
        [n, more @ ..] => format!(" MSG ID {n} +{}", more.len()),
    }
}

/// `MSG ID n` or `MSG ID n +k` (as [`msg_id_of`] writes it, without the space): (n, k).
fn waiting_id(text: &str) -> Option<(u64, u64)> {
    let mut w = text.trim().strip_prefix("MSG ID ")?.split_whitespace();
    let n = w.next()?.parse().ok()?;
    let more = match w.next() {
        None => 0,
        Some(k) => k.strip_prefix('+')?.parse().ok()?,
    };
    w.next().is_none().then_some((n, more))
}

/// "X holds message n for you", with how many more it holds.
fn holds(from: &str, n: u64, more: u64) -> String {
    let more = if more > 0 { format!(" (and {more} more)") } else { String::new() };
    format!("{from} holds message {n} for you{more}")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryKind {
    #[default]
    Message,
    /// A relay ended here with plain text (JS8Call shows it but does not file it).
    Relayed,
    /// The answer to `QUERY MSG N`: a stored message fetched from a station.
    Delivered,
    /// A station holds a message for the user.
    Waiting,
    /// Someone asked a station to store a message for the user.
    Overheard,
    /// A relay on its way to the user.
    InTransit,
    Ack,
}

impl EntryKind {
    pub fn label(self) -> &'static str {
        match self {
            EntryKind::Message => "Message",
            EntryKind::Relayed => "Relayed",
            EntryKind::Delivered => "Delivered from store",
            EntryKind::Waiting => "Waiting",
            EntryKind::Overheard => "Overheard deposit",
            EntryKind::InTransit => "In transit",
            EntryKind::Ack => "Ack",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub kind: EntryKind,
    /// Sender as shown: the path per 4.4 for relays (`K2DEF via W9XYZ`).
    pub from: String,
    pub to: String,
    pub path: String,
    pub text: String,
    /// `sent to K1ABC/P`, `originally from K2DEF`, `W9XYZ holds message 42 for you` …
    pub note: String,
    /// A command for the user to send: `W9XYZ MSG [MESSAGE]`, `W9XYZ QUERY MSG 42`.
    pub suggest: String,
    pub utc: f64,
    pub offset_hz: f64,
    /// The receiver's dial frequency then (Hz), filled in by the app; 0 = unknown.
    pub dial_hz: f64,
    pub snr: i32,
    /// Heard this many times (resends within 30 min).
    pub count: u32,
    pub read: bool,
    /// A Waiting entry whose message has since arrived.
    pub closed: bool,
    /// Duplicate key: the record's from, to, command and text.
    pub key: String,
}

impl Entry {
    /// JS8Call's inbox Reply menu: (label, text for the transmit box). To the sender (its path);
    /// and for a message that names its originator (`… FROM K2DEF`), to the originator through the
    /// sender (`MSG TO:`) or directly. The text ends where the message is typed.
    pub fn replies(&self) -> Vec<(String, String)> {
        if !matches!(self.kind, EntryKind::Message | EntryKind::Relayed | EntryKind::Delivered) || self.path.is_empty() {
            return Vec::new();
        }
        let path = &self.path;
        let mut out = vec![(format!("Reply to {}", path_display(path)), format!("{path} MSG "))];
        let orig = self.text.rsplit_once(" FROM ").map(|(_, c)| c.trim()).filter(|c| is_relay_call(c) && *c != path);
        if let Some(o) = orig {
            out.push((format!("Reply to {o} via {}", path_display(path)), format!("{path} MSG TO:{o} ")));
            out.push((format!("Reply to {o}"), format!("{o} MSG ")));
        }
        out
    }
}

/// A message someone asked the user's station to store for another (Held for others).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Held {
    /// RustSDR's own ID: from 1, never reused.
    pub id: u64,
    /// The destination as received (`BASE` is applied only when matching; open question 7).
    pub to: String,
    pub from: String,
    pub path: String,
    pub text: String,
    pub utc: f64,
    /// The user ticked "sent".
    pub delivered: bool,
}

/// What JS8Call would do with a record (7.2).
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The exact upper-cased text it would send.
    Reply(String),
    /// The relay text it would pass on.
    Forward(String),
    /// Why it would stay silent.
    NoReply(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    /// The request as JS8Call shows it.
    pub request: String,
    pub utc: f64,
    pub submode: Submode,
    pub outcome: Outcome,
    /// A heartbeat acknowledgement: goes on a random free offset 500–1000 Hz, not the own one.
    pub hb: bool,
    /// Built with values RustSDR cannot know (`<MYVERSION>`, idle time).
    pub approximate: bool,
    /// Earliest period start (UTC s) it could go out in (6.5).
    pub at: f64,
}

/// Why a reply was not built, for the "would not reply" row.
const NOTHING: &str = "nothing to answer";
const NOT_ALLCALL: &str = "not answered for @ALLCALL";

/// The user's JS8 traffic: inbox entries, messages held for others (both kept on disk), plus
/// what was heard and the reply previews (this session only).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Inbox {
    /// Oldest first.
    pub entries: Vec<Entry>,
    pub held: Vec<Held>,
    pub last_id: u64,
    /// (callsign, SNR, UTC) of every sender decoded, newest last.
    #[serde(skip)]
    pub heard: Vec<(String, i32, f64)>,
    /// All-call senders answered, and when (gate 5).
    #[serde(skip)]
    answered: Vec<(String, f64)>,
    /// Held messages whose recipient was offered a `RETRIEVE MSG`, and when (once per 8 h each).
    #[serde(skip)]
    notified: Vec<(u64, f64)>,
    /// Newest first.
    #[serde(skip)]
    pub previews: Vec<Preview>,
}

impl Inbox {
    /// Takes one record heard while the user is `my_call` (grid `my_grid`), with JS8Call's default
    /// settings. True when what is kept on disk changed.
    pub fn take(&mut self, r: &Record, my_call: &str, my_grid: &str) -> bool {
        self.take_with(r, my_call, my_grid, &Station::default(), &Context::default())
    }

    /// Takes one record: files inbox entries and adds a reply preview under the user's settings
    /// `st` and the moment `ctx`. True when what is kept on disk changed.
    pub fn take_with(&mut self, r: &Record, my_call: &str, my_grid: &str, st: &Station, ctx: &Context) -> bool {
        let me = my_call.trim().to_uppercase();
        if me.is_empty() || r.from.is_empty() {
            return false;
        }
        let missing = r.from == PLACEHOLDER || r.to == PLACEHOLDER;
        if !missing {
            self.heard.retain(|h| h.0 != r.from);
            self.heard.push((r.from.clone(), r.snr, r.utc));
            if self.heard.len() > 200 {
                self.heard.remove(0);
            }
        }
        let before = (self.entries.len(), self.held.len(), self.entries.iter().map(|e| e.count).sum::<u32>());
        if !missing {
            self.file(r, &me, st);
        }
        let preview = self.preview(r, &me, &my_grid.trim().to_uppercase(), st, ctx);
        let answered = preview.as_ref().is_some_and(|p| matches!(p.outcome, Outcome::Reply(_)));
        if let Some(p) = preview {
            self.previews.insert(0, p);
        }
        if !missing && !answered && let Some(p) = self.retrieve_notice(r, ctx) {
            self.previews.insert(0, p);
        }
        self.previews.truncate(50);
        before != (self.entries.len(), self.held.len(), self.entries.iter().map(|e| e.count).sum::<u32>())
    }

    fn add(&mut self, r: &Record, kind: EntryKind, text: &str, note: String, suggest: String) {
        let key = format!("{}|{}|{}|{}", r.from, r.to, r.cmd, r.text);
        // Senders resend when no ACK comes: one entry, counted.
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key && (r.utc - e.utc).abs() < 1800.0) {
            e.count += 1;
            e.utc = r.utc;
            return;
        }
        let path = if r.path.is_empty() { r.from.clone() } else { r.path.clone() };
        self.entries.push(Entry {
            kind,
            from: path_display(&path),
            to: r.to.clone(),
            path,
            text: text.to_string(),
            note,
            suggest,
            utc: r.utc,
            offset_hz: r.offset_hz,
            snr: r.snr,
            count: 1,
            key,
            ..Default::default()
        });
    }

    /// Inbox entries for one record (7.1).
    fn file(&mut self, r: &Record, me: &str, st: &Station) {
        let to_me = is_to_me(&r.to, me);
        let group = st.joined(&r.to);
        // RustSDR extension (2.1): sent to another form of the user's callsign.
        let variant = !to_me && !r.to.starts_with('@') && base_call(&r.to) == base_call(me);
        let mine = to_me || variant || group;
        let sent_to = if variant { format!("sent to {}", r.to) } else { String::new() };
        let reply_to = if r.path.is_empty() { &r.from } else { &r.path };
        match r.cmd.as_str() {
            " MSG" if mine => {
                // A fetched message may end in the holder's next one: `… FROM K2DEF NEXT MSG ID 4 +1`.
                let (text, next) = match r.text.rsplit_once(" NEXT ") {
                    Some((body, tail)) if waiting_id(tail).is_some() => (body, waiting_id(tail)),
                    _ => (r.text.as_str(), None),
                };
                let orig = text
                    .rsplit_once(" FROM ")
                    .map(|(_, c)| c)
                    .filter(|c| is_relay_call(c));
                let suggest = format!("{reply_to} MSG [MESSAGE]");
                match orig {
                    Some(o) => {
                        // shortcut: the answer does not say which ID it was; closes the oldest open Waiting entry from that holder.
                        if let Some(w) = self.entries.iter_mut().find(|e| {
                            e.kind == EntryKind::Waiting && !e.closed && e.key.starts_with(&format!("{}|", r.from))
                        }) {
                            w.closed = true;
                        }
                        let note = [sent_to, format!("originally from {o}")].join(" ").trim().to_string();
                        self.add(r, EntryKind::Delivered, text, note, suggest);
                        if let Some((n, more)) = next {
                            let w = Record { cmd: " YES".into(), text: format!("MSG ID {n}"), ..r.clone() };
                            self.add(&w, EntryKind::Waiting, &w.text, holds(&r.from, n, more), format!("{} QUERY MSG {n}", r.from));
                        }
                    }
                    None => self.add(r, EntryKind::Message, &r.text, sent_to, suggest),
                }
            }
            " MSG TO:" => {
                let (c2, rest) = r.text.split_once(' ').unwrap_or((&r.text, ""));
                let rest = rest.trim();
                if to_me && st.relay {
                    let dup = self.held.iter().any(|h| {
                        h.to == c2 && h.from == r.from && h.text == rest && (r.utc - h.utc).abs() < 1800.0
                    });
                    if !dup && !rest.is_empty() {
                        self.last_id += 1;
                        self.held.push(Held {
                            id: self.last_id,
                            to: c2.to_string(),
                            from: r.from.clone(),
                            path: path_from(&r.from, rest),
                            text: rest.to_string(),
                            utc: r.utc,
                            delivered: false,
                        });
                    }
                } else if r.to == "@APRSIS" && (c2 == me || c2 == base_call(me)) {
                    // An APRS message relayed from APRS-IS (JS8Call's inbound relay): `… DE SENDER`.
                    let sender = rest.rsplit_once(" DE ").map(|(_, c)| c.trim()).filter(|c| !c.is_empty() && !c.contains(' '));
                    let note = format!("from APRS-IS, relayed by {}", r.from);
                    let suggest = sender.map_or(String::new(), |c| format!("@APRSIS CMD :{c:<9}:[MESSAGE]"));
                    self.add(r, EntryKind::Message, rest, note, suggest);
                } else if c2 == me || c2 == base_call(me) {
                    let note = format!("{} asked {} to store for you", r.from, r.to);
                    self.add(r, EntryKind::Overheard, rest, note, String::new());
                }
            }
            ">" if to_me => match relay(r) {
                Hop::Forward(_) => {}
                Hop::Final { cmd: Some(c), .. } => self.file(&c, me, st),
                Hop::Final { path, cmd: None } => {
                    let r = Record { path, ..r.clone() };
                    if r.text.starts_with("ACK") {
                        let note = format!("your message was acknowledged by {}", path_display(&r.path));
                        self.add(&r, EntryKind::Ack, &r.text, note, String::new());
                    } else {
                        let suggest = format!("{} MSG [MESSAGE]", r.path);
                        self.add(&r, EntryKind::Relayed, &r.text, "relayed".into(), suggest);
                    }
                }
            },
            ">" => {
                let (chain, rest) = relay_chain(&r.text);
                let named = |c: &&str| is_to_me(c, me);
                if chain.first().is_some_and(named) || chain.last().is_some_and(named) {
                    let before: Vec<&str> = chain.iter().take_while(|c| !named(c)).copied().collect();
                    let via = std::iter::once(r.to.as_str()).chain(before).collect::<Vec<_>>().join(", ");
                    self.add(r, EntryKind::InTransit, rest, format!("relay to you via {via}"), String::new());
                }
            }
            " YES" | " HEARTBEAT SNR" if mine => {
                if let Some((n, more)) = waiting_id(&r.text) {
                    let note = [holds(&r.from, n, more), sent_to].join(" · ");
                    let note = note.trim_end_matches(" · ").to_string();
                    self.add(r, EntryKind::Waiting, &r.text, note, format!("{} QUERY MSG {n}", r.from));
                }
            }
            // JS8Call's push: a station that holds a message for the user says so when it hears them.
            " " if mine => {
                if let Some(n) = r.text.strip_prefix("RETRIEVE MSG ").and_then(|n| n.trim().parse::<u64>().ok()) {
                    let note = [holds(&r.from, n, 0), sent_to].join(" · ");
                    let note = note.trim_end_matches(" · ").to_string();
                    self.add(r, EntryKind::Waiting, &r.text, note, format!("{} QUERY MSG {n}", r.from));
                }
            }
            " ACK" if mine => {
                let note = [format!("your message was acknowledged by {}", r.from), sent_to].join(" · ");
                self.add(r, EntryKind::Ack, "", note.trim_end_matches(" · ").to_string(), String::new());
            }
            _ => {}
        }
    }

    /// The stored messages for `x` (5.2), oldest first: those for its own callsign, else its base
    /// call's. Personal messages only.
    // shortcut: no group fallback (group messages held for anyone, 48 h, per-callsign delivery); add it if group storage is asked for.
    fn waiting_for(&self, x: &str) -> Vec<u64> {
        let find = |x: &str| {
            let mut ids: Vec<u64> = self
                .held
                .iter()
                .filter(|h| !h.delivered && !h.text.trim().is_empty() && base_call(&h.to).eq_ignore_ascii_case(x))
                .map(|h| h.id)
                .collect();
            ids.sort_unstable();
            ids
        };
        let ids = find(x);
        if ids.is_empty() { find(&base_call(x)) } else { ids }
    }

    /// JS8Call's push of a held message: hearing its recipient, offer `X RETRIEVE MSG n` (shown as a
    /// reply to send, never sent by itself), at most once per message per 8 h, and not during a QSO
    /// or while a message is arriving.
    fn retrieve_notice(&mut self, r: &Record, ctx: &Context) -> Option<Preview> {
        if ctx.selected.is_some() || ctx.receiving_any {
            return None;
        }
        let ids = self.waiting_for(&r.from);
        let n = *ids.iter().find(|n| !self.notified.iter().any(|(id, t)| id == *n && r.utc - t < 8.0 * 3600.0))?;
        self.notified.retain(|(id, _)| *id != n);
        self.notified.push((n, r.utc));
        Some(Preview {
            request: format!("{} heard: message {n} waits for them", r.from),
            utc: r.utc,
            submode: r.submode,
            outcome: Outcome::Reply(format!("{} RETRIEVE MSG {n}", r.from)),
            hb: false,
            approximate: false,
            at: r.end_utc + r.submode.period_s() as f64,
        })
    }

    /// The reply preview for one record (7.2); `None` when the record is not for the user.
    fn preview(&mut self, r: &Record, me: &str, grid: &str, st: &Station, ctx: &Context) -> Option<Preview> {
        let all = is_all_call(&r.to);
        let group = st.joined(&r.to);
        let missing = r.from == PLACEHOLDER || r.to == PLACEHOLDER;
        if !all && !group && !is_to_me(&r.to, me) && !missing {
            return None;
        }
        let mut p = Preview {
            request: r.display(),
            utc: r.utc,
            submode: r.submode,
            outcome: Outcome::NoReply(NOTHING.into()),
            hb: r.cmd == " HEARTBEAT",
            approximate: false,
            at: r.end_utc + r.submode.period_s() as f64,
        };
        let hb = p.hb;
        let outcome = if missing {
            // Gate 1: only shown when the destination is still the user (or unknown).
            if !is_to_me(&r.to, me) && r.to != PLACEHOLDER {
                return None;
            }
            Err("compound callsign missing".to_string())
        } else if all && st.avoid_allcall && !matches!(r.cmd.as_str(), " CQ" | " HB" | " HEARTBEAT") {
            Err("@ALLCALL ignored (your setting)".to_string())
        } else if listed(&st.block, &r.from) {
            Err("blocked (your block list)".to_string())
        } else if st.allow.iter().any(|a| !a.trim().is_empty()) && !listed(&st.allow, &r.from) {
            Err("not on your allow list".to_string())
        } else if st.idle_minutes > 0 && ctx.idle_s > st.idle_minutes as f64 * 60.0 {
            Err(format!("idle: you have not typed for {} min (watchdog)", st.idle_minutes))
        } else if hb && !st.hb_ack {
            Err("heartbeat acknowledgements are off".to_string())
        } else if hb && listed(&st.hb_block, &r.from) {
            Err("on your heartbeat block list".to_string())
        } else if hb && st.hb_pause_in_qso && ctx.selected.is_some() {
            Err("heartbeats paused during a QSO (a callsign is selected)".to_string())
        } else if hb && ctx.receiving_any {
            Err("a message is still arriving".to_string())
        } else {
            self.reply(r, all, grid, &mut p, me, st, ctx).and_then(|o| {
                // Gates 10 and 11 hold directed replies, not heartbeat acknowledgements.
                if hb {
                    Ok(o)
                } else if ctx.typing {
                    Err("you are typing (text in the transmit box)".to_string())
                } else if ctx.receiving_for_me {
                    Err("a message to you is still arriving".to_string())
                } else {
                    Ok(o)
                }
            })
        };
        p.outcome = match outcome {
            Ok(o) => {
                // Gate 5 (checked once a reply exists, so silent commands keep their own reason).
                if all {
                    let limit = st.ack_minutes as f64 * 60.0;
                    if self.answered.iter().any(|(c, t)| *c == r.from && r.utc - t < limit) {
                        Outcome::NoReply(format!("answered this station < {} min ago", st.ack_minutes))
                    } else {
                        self.answered.retain(|(c, _)| *c != r.from);
                        self.answered.push((r.from.clone(), r.utc));
                        o
                    }
                } else {
                    o
                }
            }
            Err(why) => {
                // Unanswerable all-call traffic (every CQ) would only fill the list.
                if all && (why == NOTHING || why == NOT_ALLCALL) {
                    return None;
                }
                Outcome::NoReply(why)
            }
        };
        Some(p)
    }

    /// Sections 4 and 6.2/6.3: the reply text, or why there is none.
    #[allow(clippy::too_many_arguments)]
    fn reply(&self, r: &Record, all: bool, grid: &str, p: &mut Preview, me: &str, st: &Station, ctx: &Context) -> Result<Outcome, String> {
        // Gate 7 and 5.3: relayed requests are answered along the path.
        let req = if r.path.is_empty() { r.from.as_str() } else { r.path.as_str() };
        let requester = req.rsplit('>').next().unwrap_or(req);
        let not_all = |s: String| if all { Err(NOT_ALLCALL.to_string()) } else { Ok(Outcome::Reply(s)) };
        let up = |o: Result<Outcome, String>| {
            o.map(|o| match o {
                Outcome::Reply(s) => Outcome::Reply(s.trim().to_uppercase()),
                Outcome::Forward(s) => Outcome::Forward(s.trim().to_uppercase()),
                n => n,
            })
        };
        let snr = format_snr(r.snr);
        up(match r.cmd.as_str() {
            " SNR?" => not_all(format!("{req} SNR {snr}")),
            " INFO?" | " STATUS?" if all => Err(NOT_ALLCALL.into()),
            " INFO?" | " STATUS?" => {
                let (word, text) = if r.cmd == " INFO?" { ("INFO", &st.info) } else { ("STATUS", &st.status) };
                let (text, approximate) = expand(text, me, grid, st, ctx);
                p.approximate = approximate;
                if text.is_empty() {
                    Err(format!("no {} text set", word.to_lowercase()))
                } else {
                    Ok(Outcome::Reply(format!("{req} {word} {text}")))
                }
            }
            " GRID?" if !all && grid.is_empty() => Err("no grid set (Settings › Transmit › Locator)".into()),
            " GRID?" => not_all(format!("{req} GRID {grid}")),
            " HEARING?" => {
                let calls: Vec<&str> = self
                    .heard
                    .iter()
                    .rev()
                    .map(|h| h.0.as_str())
                    .filter(|c| *c != req)
                    .take(4)
                    .collect();
                not_all([format!("{req} HEARING"), calls.join(" ")].join(" "))
            }
            ">" if all => Err(NOT_ALLCALL.into()),
            ">" | " MSG TO:" if !st.relay => Err("relaying is off (your setting)".into()),
            ">" => match relay(r) {
                Hop::Forward(t) => Ok(Outcome::Forward(t)),
                Hop::Final { .. } if r.text.starts_with("ACK") => {
                    Err("an acknowledgement coming back: nothing to send".into())
                }
                Hop::Final { path, cmd: Some(c) } => {
                    let c = Record { path, ..*c };
                    return self.reply(&c, all, grid, p, me, st, ctx);
                }
                Hop::Final { path, cmd: None } => Ok(Outcome::Reply(format!("{path} ACK"))),
            },
            " MSG TO:" => {
                let stored = r.text.split_once(' ').map_or("", |s| s.1);
                let path = if r.path.is_empty() { path_from(&r.from, stored) } else { r.path.clone() };
                not_all(format!("{path} ACK"))
            }
            " AGN?" if all => Err(NOT_ALLCALL.into()),
            " AGN?" if st.joined(&r.to) => Err("not answered for groups".into()),
            " AGN?" => Err("would repeat your last transmission, which RustSDR does not know".into()),
            " MSG" => not_all(format!("{req} ACK")),
            " QUERY" if all => Err(NOT_ALLCALL.into()),
            " QUERY" => {
                let n = r.text.strip_prefix("MSG ").and_then(|n| n.trim().parse::<u64>().ok());
                let held = n.and_then(|n| self.held.iter().find(|h| h.id == n));
                match held {
                    None => Err(format!("no stored message {}", n.map_or("?".into(), |n| n.to_string()))),
                    Some(h) if h.text.trim().is_empty() => Err("stored message is empty".into()),
                    Some(h) => {
                        let to = base_call(&h.to);
                        if h.to.starts_with('@') || to == requester || to == base_call(requester) {
                            let others: Vec<u64> = self.waiting_for(requester).into_iter().filter(|n| *n != h.id).collect();
                            let next = if others.is_empty() { String::new() } else { format!(" NEXT{}", msg_id_of(&others)) };
                            Ok(Outcome::Reply(format!("{req} MSG {} FROM {}{next}", h.text, h.from)))
                        } else {
                            Err(format!("message {} is not for {requester}", h.id))
                        }
                    }
                }
            }
            " QUERY MSGS" => match self.waiting_for(requester) {
                ids if !ids.is_empty() => Ok(Outcome::Reply(format!("{req} YES{}", msg_id_of(&ids)))),
                _ if all => Err(format!("nothing held for {requester}")),
                _ => Ok(Outcome::Reply(format!("{req} NO"))),
            },
            " QUERY CALL" => {
                let c = r
                    .text
                    .split(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '@' || c == '/'))
                    .find(|w| is_callsign(w) && !(pack_grid(w).is_some() && *w != "RR73"))
                    .ok_or("no callsign in the query")?;
                let now = r.end_utc + r.submode.period_s() as f64;
                match self.heard.iter().rev().find(|h| h.0 == c || base_call(&h.0) == base_call(c)) {
                    Some(h) => Ok(Outcome::Reply(format!("{req} YES {} ({})", format_snr(h.1), age(now - h.2)))),
                    None => Err(format!("{c} not heard")),
                }
            }
            " HEARTBEAT" => {
                // JS8Call heartbeats (and acknowledges them) only at Slow, Normal and Fast.
                if matches!(r.submode, Submode::Turbo | Submode::Ultra) {
                    Err(format!("{} sends no heartbeat acknowledgements", r.submode.name()))
                } else {
                    Ok(Outcome::Reply(format!("{} HEARTBEAT SNR {snr}{}", r.from, msg_id_of(&self.waiting_for(&r.from)))))
                }
            }
            _ => Err(NOTHING.into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Reassembler;
    use crate::modem::Frame;
    use crate::{Submode, build_frames};

    const ME: &str = "K1ABC";
    const GRID: &str = "FN42";

    /// Frames sent in consecutive periods from `t0` at 1500 Hz → records, all at `snr`.
    fn records(frames: &[(&str, u8)], mode: Submode, t0: f64, snr: i32) -> Vec<Record> {
        let mut r = Reassembler::new(mode);
        let p = mode.period_s() as f64;
        let mut out = Vec::new();
        for (k, (t, i3)) in frames.iter().enumerate() {
            let now = t0 + k as f64 * p;
            for m in r.push(&Frame::new(*t, *i3), 1500.0, now) {
                let mut rec = Record::from_message(&m).expect("a record");
                (rec.snr, rec.end_utc, rec.submode) = (snr, now, mode);
                out.push(rec);
            }
        }
        out
    }

    fn one(frames: &[(&str, u8)], snr: i32) -> Record {
        let mut v = records(frames, Submode::Normal, 1_000.0, snr);
        assert_eq!(v.len(), 1, "{v:?}");
        v.remove(0)
    }

    fn reply(inbox: &mut Inbox, r: &Record) -> Option<Outcome> {
        inbox.take(r, ME, GRID);
        // The record's own preview (a RETRIEVE MSG notice may stand in front of it).
        inbox.previews.iter().take(2).find(|p| p.utc == r.utc && p.request == r.display()).map(|p| p.outcome.clone())
    }

    fn says(s: &str) -> Option<Outcome> {
        Some(Outcome::Reply(s.into()))
    }

    /// The frames `build_frames` makes for a reply from K1ABC.
    fn frames_of(text: &str) -> Vec<(String, u8)> {
        build_frames(text, ME, GRID, None, Submode::Normal).into_iter().map(|f| (f.text, f.i3)).collect()
    }

    fn fr(v: &[(&str, u8)]) -> Vec<(String, u8)> {
        v.iter().map(|(t, i)| (t.to_string(), *i)).collect()
    }

    #[test]
    fn base_and_to_me() {
        for (c, b) in [("K1ABC/P", "K1ABC"), ("VK2/K1ABC", "K1ABC"), ("K1ABC/MM", "K1ABC"), ("EA8/DL1XYZ", "DL1XYZ")] {
            assert_eq!(base_call(c), b);
        }
        assert!(!is_to_me("K1ABC/P", "K1ABC"), "the /P quirk");
        assert!(is_to_me("K1ABC", "K1ABC/P"));
        assert!(is_to_me("K1ABC", "K1ABC"));
        assert!(is_all_call("@ALLCALL") && is_all_call("@HB") && !is_all_call("@ARES"));
        assert_eq!(age(17.0), "15S");
        assert_eq!((age(5.0), age(200.0), age(7_300.0), age(90_000.0)), ("NOW".into(), "3M".into(), "2H".into(), "1D".into()));
    }

    #[test]
    fn relay_paths() {
        let r = |from: &str, text: &str| Record { from: from.into(), to: ME.into(), cmd: ">".into(), text: text.into(), ..Default::default() };
        assert_eq!(relay(&r("K2DEF", "K1ABC MSG HI THERE")), Hop::Forward("K1ABC>MSG HI THERE *DE* K2DEF".into()));
        assert_eq!(relay(&r("R1", "R2>K9XX HI *DE* K1ORG")), Hop::Forward("R2>K9XX HI *DE* K1ORG *DE* R1".into()));
        assert_eq!(relay(&r("R2", "HI *DE* K1ORG *DE* R1")), Hop::Final { path: "R2>R1>K1ORG".into(), cmd: None });
        // The spec's 4.3 example uses K1ORIG, which has 4 letters after the digit and so is no
        // relay-style callsign by 3.1: the rule wins, that trailer is not taken.
        assert_eq!(path_from("R2", "HI *DE* K1ORIG *DE* R1"), "R2>R1");
        assert_eq!(path_display("R2>R1>K1ORIG"), "K1ORIG via R1 via R2");
        assert_eq!(path_display("W9XYZ"), "W9XYZ");
        // `VIA` trailers and callsigns ending at punctuation count; a trailer at the start does not.
        assert_eq!(path_from("R2", "HI VIA K1ORG/P, BYE"), "R2>K1ORG/P");
        assert_eq!(path_from("R2", "*DE* K1ORG"), "R2");
        // Final hop with a command: re-dispatched with the path.
        let Hop::Final { cmd: Some(c), .. } = relay(&r("W9XYZ", "MSG TO:K9XX SEE YOU *DE* K2DEF")) else { panic!() };
        assert_eq!((c.cmd.as_str(), c.text.as_str(), c.path.as_str()), (" MSG TO:", "K9XX SEE YOU *DE* K2DEF", "W9XYZ>K2DEF"));
        let Hop::Final { cmd: Some(c), .. } = relay(&r("W9XYZ", "QUERY MSGS")) else { panic!() };
        assert_eq!(c.cmd, " QUERY MSGS");
        // A callsign-shaped first word is forwarded, as JS8Call does (open question 5).
        assert!(matches!(relay(&r("W9XYZ", "73 TNX")), Hop::Forward(_)));
        assert_eq!(relay_chain("R2>K1ABC HI"), (vec!["R2", "K1ABC"], "HI"));
        assert_eq!(relay_chain("K1ABC>MSG HI"), (vec!["K1ABC"], "MSG HI"));
    }

    #[test]
    fn all_32_commands_parse() {
        for code in 0..32u8 {
            let from = if code == 29 { "W9XYZ" } else { "K2DEF" };
            let line = format!("{ME}{} -07 MORE", command_text(code));
            let r = records(
                &build_frames(&line, from, GRID, None, Submode::Normal).iter().map(|f| (f.text.as_str(), f.i3)).collect::<Vec<_>>(),
                Submode::Normal,
                0.0,
                0,
            );
            let r = r.last().unwrap_or_else(|| panic!("{code} {line}"));
            assert_eq!((r.from.as_str(), r.to.as_str(), r.cmd.as_str()), (from, ME, command_text(code)), "{line}");
        }
    }

    #[test]
    fn e1_snr_query() {
        let r = one(&[("VoxlT-uOHm00", 3)], -7);
        assert_eq!((r.display().as_str(), r.cmd.as_str(), r.text.as_str()), ("W9XYZ: K1ABC SNR? ♢ ", " SNR?", ""));
        let mut inbox = Inbox::default();
        assert_eq!(reply(&mut inbox, &r), says("W9XYZ SNR -07"));
        assert!(inbox.entries.is_empty());
        assert_eq!(frames_of("W9XYZ SNR -07"), fr(&[("Vk64SVBkztaO", 3)]));
        assert_eq!(inbox.previews[0].at, 1_015.0);
    }

    #[test]
    fn e2_msg_to_me() {
        let frames = [("VoxlT-uOHma0", 1), ("tYuNk3TyyjcV", 0), ("y9R7++++++++", 2)];
        let r = one(&frames, -10);
        assert_eq!((r.cmd.as_str(), r.text.as_str()), (" MSG", "HELLO FROM DENMARK"));
        assert_eq!(r.display(), "W9XYZ: K1ABC MSG HELLO FROM DENMARK ♢ ");
        assert_eq!((r.utc, r.end_utc), (1_000.0, 1_030.0), "filed with the first frame's time");
        let mut inbox = Inbox::default();
        assert_eq!(reply(&mut inbox, &r), says("W9XYZ ACK"));
        let e = &inbox.entries[0];
        assert_eq!((e.kind, e.from.as_str(), e.path.as_str(), e.text.as_str()), (EntryKind::Message, "W9XYZ", "W9XYZ", "HELLO FROM DENMARK"));
        assert_eq!(e.suggest, "W9XYZ MSG [MESSAGE]");
        assert_eq!(frames_of("W9XYZ ACK"), fr(&[("Vk64SVBkzsu0", 3)]));
        // A resend within 30 min counts, the same message in Fast is the same record.
        let mut again = r.clone();
        again.utc += 600.0;
        inbox.take(&again, ME, GRID);
        assert_eq!((inbox.entries.len(), inbox.entries[0].count), (1, 2));
        let fast = records(&[("VoxlT-uOHma0", 1), ("UBXUuDtposP+", 4), ("mbiV++++++++", 6)], Submode::Fast, 0.0, 0);
        assert_eq!((fast[0].cmd.as_str(), fast[0].text.as_str()), (" MSG", "HELLO FROM DENMARK"));
    }

    #[test]
    fn e3_relay() {
        let mut inbox = Inbox::default();
        let hop1 = one(&[("Vk8lzVBkzsK0", 1), ("iX4+EBNGL7nr", 0), ("zuianGd+++++", 2)], -9);
        assert_eq!((hop1.from.as_str(), hop1.to.as_str(), hop1.cmd.as_str(), hop1.text.as_str()), ("K2DEF", "W9XYZ", ">", "K1ABC MSG HI THERE"));
        assert_eq!(reply(&mut inbox, &hop1), None, "not to me");
        let e = &inbox.entries[0];
        assert_eq!((e.kind, e.note.as_str(), e.text.as_str()), (EntryKind::InTransit, "relay to you via W9XYZ", "MSG HI THERE"));
        assert_eq!(relay(&hop1), Hop::Forward("K1ABC>MSG HI THERE *DE* K2DEF".into()));

        let hop2 = one(&[("VoxlT-uOHmK0", 1), ("vTBWJz7rZyn+", 0), ("zR9BCyxIy8u7", 0), ("sF++++++++++", 2)], -9);
        assert_eq!(hop2.text, "MSG HI THERE *DE* K2DEF");
        assert_eq!(reply(&mut inbox, &hop2), says("W9XYZ>K2DEF ACK"));
        let e = &inbox.entries[1];
        assert_eq!((e.kind, e.from.as_str(), e.path.as_str(), e.text.as_str()), (EntryKind::Message, "K2DEF via W9XYZ", "W9XYZ>K2DEF", "HI THERE *DE* K2DEF"));
        assert_eq!(e.suggest, "W9XYZ>K2DEF MSG [MESSAGE]");
        assert_eq!(frames_of("W9XYZ>K2DEF ACK"), fr(&[("Vk64SVBkzsK0", 1), ("iWdk4fuv4WG6", 2)]));

        // At the relay station W9XYZ, the hop-1 record would be forwarded.
        let mut relay_inbox = Inbox::default();
        relay_inbox.take(&hop1, "W9XYZ", "EN52");
        assert_eq!(relay_inbox.previews[0].outcome, Outcome::Forward("K1ABC>MSG HI THERE *DE* K2DEF".into()));
        // A relayed text without a command, and an ACK coming back.
        let plain = Record { from: "W9XYZ".into(), to: ME.into(), cmd: ">".into(), text: "GOOD LUCK *DE* K2DEF".into(), utc: 5_000.0, ..Default::default() };
        assert_eq!(reply(&mut inbox, &plain), says("W9XYZ>K2DEF ACK"));
        assert_eq!(inbox.entries.last().unwrap().kind, EntryKind::Relayed);
        let ack = Record { text: "ACK *DE* K2DEF".into(), utc: 6_000.0, ..plain };
        assert!(matches!(reply(&mut inbox, &ack), Some(Outcome::NoReply(_))));
        let e = inbox.entries.last().unwrap();
        assert_eq!((e.kind, e.note.as_str()), (EntryKind::Ack, "your message was acknowledged by K2DEF via W9XYZ"));
    }

    #[test]
    fn e4_store_and_forward() {
        let mut inbox = Inbox::default();
        let deposit = one(&[("Vk8lzVBkzse0", 1), ("iX4+EBIH3+Qc", 0), ("ns2vDIhNDgaZ", 2)], -9);
        assert_eq!((deposit.cmd.as_str(), deposit.text.as_str()), (" MSG TO:", "K1ABC SEE YOU AT 1800Z"));
        assert_eq!(reply(&mut inbox, &deposit), None);
        let e = &inbox.entries[0];
        assert_eq!((e.kind, e.note.as_str(), e.text.as_str()), (EntryKind::Overheard, "K2DEF asked W9XYZ to store for you", "SEE YOU AT 1800Z"));
        // What W9XYZ answers K2DEF.
        let mut w9 = Inbox::default();
        w9.take(&deposit, "W9XYZ", "EN52");
        assert_eq!(w9.previews[0].outcome, Outcome::Reply("K2DEF ACK".into()));
        assert_eq!((w9.held[0].to.as_str(), w9.held[0].from.as_str(), w9.held[0].text.as_str()), ("K1ABC", "K2DEF", "SEE YOU AT 1800Z"));

        let hb = one(&[("VoxlT-uOHnqJ", 1), ("vTA7BTAV++++", 2)], -9);
        assert_eq!((hb.cmd.as_str(), hb.extra.as_str(), hb.text.as_str()), (" HEARTBEAT SNR", "-12", "MSG ID 42"));
        assert!(matches!(reply(&mut inbox, &hb), Some(Outcome::NoReply(_))), "HEARTBEAT SNR is not answered");
        let w = &inbox.entries[1];
        assert_eq!((w.kind, w.note.as_str(), w.suggest.as_str()), (EntryKind::Waiting, "W9XYZ holds message 42 for you", "W9XYZ QUERY MSG 42"));
        assert_eq!(frames_of(&w.suggest), fr(&[("Vk64SVBkzsi0", 1), ("vTDqkYMf3+++", 2)]));

        let fetched = one(&[("VoxlT-uOHma0", 1), ("s03+Z8EmN9gK", 0), ("xNk3abcUTfR+", 0), ("vH8CK+++++++", 2)], -9);
        assert_eq!(fetched.text, "SEE YOU AT 1800Z FROM K2DEF");
        assert_eq!(reply(&mut inbox, &fetched), says("W9XYZ ACK"));
        let d = &inbox.entries[2];
        assert_eq!((d.kind, d.note.as_str()), (EntryKind::Delivered, "originally from K2DEF"));
        assert!(inbox.entries[1].closed, "the Waiting entry is closed");
    }

    /// JS8Call-improved's waiting counts (`MSG ID n +k`, `NEXT MSG ID`), its heartbeat speeds and
    /// its `RETRIEVE MSG` push, both as the holder and as the recipient.
    #[test]
    fn waiting_counts_and_retrieve_msg() {
        assert_eq!((msg_id_of(&[]), msg_id_of(&[4]), msg_id_of(&[4, 6, 9])), (String::new(), " MSG ID 4".into(), " MSG ID 4 +2".into()));
        assert_eq!((waiting_id("MSG ID 42"), waiting_id("MSG ID 4 +2"), waiting_id("MSG ID 4 2"), waiting_id("MSG ID")), (Some((42, 0)), Some((4, 2)), None, None));

        // The holder: three messages for W9XYZ.
        let mut inbox = Inbox::default();
        for (id, text) in [(1, "ONE"), (2, "TWO"), (3, "THREE")] {
            inbox.held.push(Held { id, to: "W9XYZ".into(), from: "K2DEF".into(), text: text.into(), ..Default::default() });
        }
        inbox.last_id = 3;
        let at = |utc: f64| Record { from: "W9XYZ".into(), snr: -12, utc, end_utc: utc, submode: Submode::Normal, ..Default::default() };
        let hb = Record { to: "@HB".into(), cmd: " HEARTBEAT".into(), ..at(1_000.0) };
        assert_eq!(reply(&mut inbox, &hb), says("W9XYZ HEARTBEAT SNR -12 MSG ID 1 +2"));
        let q = Record { to: ME.into(), cmd: " QUERY MSGS".into(), ..at(2_000.0) };
        assert_eq!(reply(&mut inbox, &q), says("W9XYZ YES MSG ID 1 +2"));
        let fetch = Record { to: ME.into(), cmd: " QUERY".into(), text: "MSG 1".into(), ..at(3_000.0) };
        assert_eq!(reply(&mut inbox, &fetch), says("W9XYZ MSG ONE FROM K2DEF NEXT MSG ID 2 +1"));
        inbox.held[0].delivered = true;
        inbox.held[1].delivered = true;
        let fetch = Record { text: "MSG 3".into(), ..fetch };
        assert_eq!(reply(&mut inbox, &fetch), says("W9XYZ MSG THREE FROM K2DEF"), "the last one has no NEXT");
        // Ultra and Turbo send no heartbeat acknowledgements.
        for mode in [Submode::Turbo, Submode::Ultra] {
            let hb = Record { submode: mode, utc: 4_000.0 + mode.period_s() as f64, ..hb.clone() };
            assert!(matches!(reply(&mut inbox, &hb), Some(Outcome::NoReply(_))), "{mode:?}");
        }

        // Every new text goes out and comes back as the same record.
        for text in ["W9XYZ HEARTBEAT SNR -12 MSG ID 1 +2", "W9XYZ YES MSG ID 1 +2", "W9XYZ MSG ONE FROM K2DEF NEXT MSG ID 2 +1", "W9XYZ RETRIEVE MSG 3"] {
            let frames: Vec<(String, u8)> = frames_of(text);
            let v: Vec<(&str, u8)> = frames.iter().map(|(t, i)| (t.as_str(), *i)).collect();
            let r = one(&v, -9);
            assert_eq!(format!("{} {}{} {}", r.to, r.cmd.trim(), if r.extra.is_empty() { String::new() } else { format!(" {}", r.extra) }, r.text).replace("  ", " ").trim(), text, "{r:?}");
        }

        // The holder's push: hearing W9XYZ offers the oldest waiting message, once per 8 h, never in a QSO.
        let cq = Record { to: "@ALLCALL".into(), cmd: " CQ".into(), ..at(10_000.0) };
        let mut held = Inbox { held: vec![Held { id: 3, to: "W9XYZ".into(), from: "K2DEF".into(), text: "THREE".into(), ..Default::default() }], ..Default::default() };
        let in_qso = Context { selected: Some("N0ABC".into()), ..Default::default() };
        held.take_with(&cq, ME, GRID, &Station::default(), &in_qso);
        assert!(held.previews.is_empty(), "not during a QSO");
        held.take(&cq, ME, GRID);
        assert_eq!((held.previews[0].outcome.clone(), held.previews[0].request.as_str()), (Outcome::Reply("W9XYZ RETRIEVE MSG 3".into()), "W9XYZ heard: message 3 waits for them"));
        let later = Record { utc: 10_000.0 + 3_600.0, ..cq.clone() };
        held.take(&later, ME, GRID);
        assert_eq!(held.previews.len(), 1, "once per 8 h");
        let next_day = Record { utc: 10_000.0 + 9.0 * 3_600.0, ..cq };
        held.take(&next_day, ME, GRID);
        assert_eq!(held.previews.len(), 2);

        // The recipient: counts, the next message and the push become Waiting entries to fetch.
        let mut mine = Inbox::default();
        let ack = Record { from: "W9XYZ".into(), to: ME.into(), cmd: " HEARTBEAT SNR".into(), extra: "-12".into(), text: "MSG ID 4 +2".into(), utc: 1_000.0, ..Default::default() };
        mine.take(&ack, ME, GRID);
        assert_eq!((mine.entries[0].note.as_str(), mine.entries[0].suggest.as_str()), ("W9XYZ holds message 4 for you (and 2 more)", "W9XYZ QUERY MSG 4"));
        let got = Record { from: "W9XYZ".into(), to: ME.into(), cmd: " MSG".into(), text: "SEE YOU FROM K2DEF NEXT MSG ID 5 +1".into(), utc: 2_000.0, ..Default::default() };
        mine.take(&got, ME, GRID);
        assert!(mine.entries[0].closed);
        let (d, w) = (&mine.entries[1], &mine.entries[2]);
        assert_eq!((d.kind, d.text.as_str(), d.note.as_str()), (EntryKind::Delivered, "SEE YOU FROM K2DEF", "originally from K2DEF"));
        assert_eq!((w.kind, w.note.as_str(), w.suggest.as_str()), (EntryKind::Waiting, "W9XYZ holds message 5 for you (and 1 more)", "W9XYZ QUERY MSG 5"));
        let push = Record { from: "W9XYZ".into(), to: ME.into(), cmd: " ".into(), text: "RETRIEVE MSG 6".into(), utc: 3_000.0, ..Default::default() };
        mine.take(&push, ME, GRID);
        let w = mine.entries.last().unwrap();
        assert_eq!((w.kind, w.note.as_str(), w.suggest.as_str()), (EntryKind::Waiting, "W9XYZ holds message 6 for you", "W9XYZ QUERY MSG 6"));
    }

    /// An APRS message relayed to the user from APRS-IS (`@APRSIS MSG TO:ME … DE SENDER`) is a
    /// message, with the APRS reply to its sender suggested.
    #[test]
    fn aprs_message_relayed_from_aprs_is() {
        let mut inbox = Inbox::default();
        let r = Record { from: "W9XYZ".into(), to: "@APRSIS".into(), cmd: " MSG TO:".into(), text: format!("{ME} HELLO FROM THE MAP DE W1AW-9"), utc: 1_000.0, ..Default::default() };
        inbox.take(&r, ME, GRID);
        let e = &inbox.entries[0];
        assert_eq!((e.kind, e.text.as_str(), e.note.as_str(), e.suggest.as_str()), (EntryKind::Message, "HELLO FROM THE MAP DE W1AW-9", "from APRS-IS, relayed by W9XYZ", "@APRSIS CMD :W1AW-9   :[MESSAGE]"));
        // For someone else: nothing filed.
        let other = Record { text: "K2DEF HELLO DE W1AW".into(), utc: 2_000.0, ..r };
        inbox.take(&other, ME, GRID);
        assert_eq!(inbox.entries.len(), 1);
    }

    /// JS8Call-improved's Message Panel Reply menu: one target, or three when the text names its originator.
    #[test]
    fn inbox_reply_targets() {
        let e = |kind, text: &str| Entry { kind, path: "W9XYZ".into(), text: text.into(), ..Default::default() };
        assert_eq!(e(EntryKind::Message, "HELLO").replies(), [("Reply to W9XYZ".to_string(), "W9XYZ MSG ".to_string())]);
        let three = e(EntryKind::Delivered, "SEE YOU FROM K2DEF").replies();
        let texts: Vec<&str> = three.iter().map(|r| r.1.as_str()).collect();
        assert_eq!(texts, ["W9XYZ MSG ", "W9XYZ MSG TO:K2DEF ", "K2DEF MSG "]);
        assert_eq!(three[1].0, "Reply to K2DEF via W9XYZ");
        // Not a callsign after FROM, or nothing to reply to.
        assert_eq!(e(EntryKind::Message, "COME FROM AFAR").replies().len(), 1);
        assert!(e(EntryKind::Ack, "").replies().is_empty());
        assert!(e(EntryKind::Waiting, "MSG ID 4").replies().is_empty());
    }

    #[test]
    fn e5_query_msgs() {
        let mut inbox = Inbox::default();
        let deposit = Record { from: "K2DEF".into(), to: ME.into(), cmd: " MSG TO:".into(), text: "W9XYZ MEET AT 1800Z".into(), ..Default::default() };
        assert_eq!(reply(&mut inbox, &deposit), says("K2DEF ACK"));
        assert_eq!((inbox.held[0].id, inbox.held[0].to.as_str(), inbox.held[0].text.as_str()), (1, "W9XYZ", "MEET AT 1800Z"));

        let q = one(&[("VoxlT-uOHmm0", 3)], -9);
        assert_eq!(q.cmd, " QUERY MSGS");
        assert_eq!(reply(&mut inbox, &q), says("W9XYZ YES MSG ID 1"));
        assert_eq!(frames_of("W9XYZ YES MSG ID 1"), fr(&[("Vk64SVBkzti0", 1), ("vTA7BO7+++++", 2)]));
        assert_eq!(reply(&mut Inbox::default(), &q), says("W9XYZ NO"));
        assert_eq!(frames_of("W9XYZ NO"), fr(&[("Vk64SVBkzte0", 3)]));

        let fetch = Record { from: "W9XYZ".into(), to: ME.into(), cmd: " QUERY".into(), text: "MSG 1".into(), utc: 2_000.0, ..Default::default() };
        let text = "W9XYZ MSG MEET AT 1800Z FROM K2DEF";
        assert_eq!(reply(&mut inbox, &fetch), says(text));
        assert_eq!(frames_of(text), fr(&[("Vk64SVBkzsa0", 1), ("-X91s2vDIhM+", 0), ("zmSaippjBnId", 0), ("z0++++++++++", 2)]));
        // Someone else may not fetch it.
        let other = Record { from: "N0XYZ".into(), ..fetch.clone() };
        assert!(matches!(reply(&mut inbox, &other), Some(Outcome::NoReply(_))));

        // All-call: YES only when something is held for the asker.
        let all = one(&[("Vk8lzVGGOqm0", 3)], -9);
        assert_eq!((all.from.as_str(), all.to.as_str()), ("K2DEF", "@ALLCALL"));
        assert_eq!(reply(&mut inbox, &all), Some(Outcome::NoReply("nothing held for K2DEF".into())));
        let mut w9 = Record { from: "W9XYZ".into(), ..all };
        w9.utc = 3_000.0;
        assert_eq!(reply(&mut inbox, &w9), says("W9XYZ YES MSG ID 1"));
    }

    #[test]
    fn e6_heartbeat() {
        let hb = one(&[("3+8PChtXOiZO", 3)], -12);
        assert_eq!((hb.from.as_str(), hb.to.as_str(), hb.cmd.as_str(), hb.grid.as_str()), ("W9XYZ", "@HB", " HEARTBEAT", "FN31"));
        let mut inbox = Inbox::default();
        assert_eq!(reply(&mut inbox, &hb), says("W9XYZ HEARTBEAT SNR -12"));
        assert!(inbox.previews[0].hb);
        assert_eq!(frames_of("W9XYZ HEARTBEAT SNR -12"), fr(&[("Vk64SVBkztqJ", 3)]));
        let again = Record { utc: hb.utc + 600.0, ..hb.clone() };
        assert_eq!(reply(&mut inbox, &again), Some(Outcome::NoReply("answered this station < 15 min ago".into())));
        let turbo = Record { submode: Submode::Turbo, from: "N0XYZ".into(), ..hb.clone() };
        assert!(matches!(reply(&mut inbox, &turbo), Some(Outcome::NoReply(_))));
        // With E5's held message.
        let mut held = Inbox::default();
        held.take(&Record { from: "K2DEF".into(), to: ME.into(), cmd: " MSG TO:".into(), text: "W9XYZ MEET AT 1800Z".into(), ..Default::default() }, ME, GRID);
        assert_eq!(reply(&mut held, &hb), says("W9XYZ HEARTBEAT SNR -12 MSG ID 1"));
        assert_eq!(frames_of("W9XYZ HEARTBEAT SNR -12 MSG ID 1"), fr(&[("Vk64SVBkztqJ", 1), ("vTA7BO7+++++", 2)]));
    }

    #[test]
    fn e7_query_call_hearing_grid() {
        let mut inbox = Inbox::default();
        let q = one(&[("VoxlT-uOHmq0", 1), ("v9PddQN9D0wd", 2)], -9);
        assert_eq!((q.cmd.as_str(), q.text.as_str()), (" QUERY CALL", "K2DEF"));
        assert!(matches!(reply(&mut inbox, &q), Some(Outcome::NoReply(_))), "K2DEF not heard");
        // K2DEF heard at −5 dB, 17 s before the reply is built (one period after the query's last frame).
        let now = q.end_utc + 15.0;
        inbox.take(&Record { from: "K2DEF".into(), to: "@HB".into(), cmd: " HEARTBEAT".into(), snr: -5, utc: now - 17.0, ..Default::default() }, ME, GRID);
        let q = Record { utc: q.utc + 1.0, ..q };
        assert_eq!(reply(&mut inbox, &q), says("W9XYZ YES -05 (15S)"));
        assert_eq!(frames_of("W9XYZ YES -05 (15S)"), fr(&[("Vk64SVBkzti0", 1), ("vDIi3IB1W6KP", 2)]));

        let mut inbox = Inbox::default();
        for c in ["N0XYZ", "K2DEF"] {
            inbox.take(&Record { from: c.into(), to: "W1AW".into(), cmd: " SNR?".into(), ..Default::default() }, ME, GRID);
        }
        let h = one(&[("VoxlT-uOHmC0", 3)], -9);
        assert_eq!(reply(&mut inbox, &h), says("W9XYZ HEARING K2DEF N0XYZ"));
        assert_eq!(frames_of("W9XYZ HEARING K2DEF N0XYZ"), fr(&[("Vk64SVBkzsW0", 1), ("iWdk4jojGCG+", 2)]));

        let g = one(&[("VoxlT-uOHmG0", 3)], -9);
        assert_eq!(reply(&mut inbox, &g), says("W9XYZ GRID FN42"));
        assert_eq!(frames_of("W9XYZ GRID FN42"), fr(&[("Vk64SVBkzsy0", 1), ("uskC++++++++", 2)]));
    }

    #[test]
    fn e8_lost_middle_frame() {
        assert!(records(&[("Vk8lzVBkzse0", 1), ("ns2vDIhNDgaZ", 2)], Submode::Normal, 0.0, 0).is_empty());
    }

    #[test]
    fn e9_compound() {
        let r = one(&[("AURtg4xDWiD0", 1), ("J+8PCiY-W+KO", 0), ("t0b-tvC+++++", 2)], -9);
        assert_eq!((r.from.as_str(), r.to.as_str(), r.cmd.as_str(), r.text.as_str()), ("K1ABC/P", "W9XYZ/MM", " MSG", "HI"));
        let mut mm = Inbox::default();
        mm.take(&r, "W9XYZ/MM", GRID);
        assert_eq!(mm.previews[0].outcome, Outcome::Reply("K1ABC/P ACK".into()));
        let mut plain = Inbox::default();
        plain.take(&r, "W9XYZ", GRID);
        assert!(plain.previews.is_empty(), "not to me: no preview");
        assert_eq!((plain.entries[0].kind, plain.entries[0].note.as_str()), (EntryKind::Message, "sent to W9XYZ/MM"));
    }

    #[test]
    fn station_settings_and_gates() {
        let st = Station { info: "QTH <MYGRID12> RIG <MYINFO2>".into(), version: String::new(), ..Default::default() };
        let ctx = Context { idle_s: 200.0, selected: Some("W9XYZ".into()), ..Default::default() };
        assert_eq!(expand(&st.info, ME, "fn42ab", &st, &ctx), ("QTH FN42AB RIG".into(), false));
        assert_eq!(expand("<MYSTATUS>", ME, GRID, &st, &ctx), ("IDLE 3M VERSION".into(), true));
        assert_eq!(expand("<MYCQ> DE <MYCALL> TO <CALL>", ME, GRID, &st, &Context::default()).0, "CQ CQ CQ FN42 DE K1ABC TO");
        // A text that names itself is not expanded forever.
        let me_again = Station { info: "A <MYINFO>".into(), ..Default::default() };
        assert_eq!(expand("<MYINFO>", ME, GRID, &me_again, &ctx).0, "A");
        assert!(listed(&[" k1abc ".into()], "K1ABC/P") && !listed(&["K1ABC".into()], "W9XYZ"));

        let snr = |from: &str| Record { from: from.into(), to: ME.into(), cmd: " SNR?".into(), snr: -7, utc: 100.0, ..Default::default() };
        let ask = |st: &Station, ctx: &Context, r: &Record| {
            let mut inbox = Inbox::default();
            inbox.take_with(r, ME, GRID, st, ctx);
            inbox.previews.first().map(|p| p.outcome.clone())
        };
        let quiet = Context::default();
        assert_eq!(ask(&Station::default(), &quiet, &snr("W9XYZ")), says("W9XYZ SNR -07"));
        let why = |o: Option<Outcome>| match o {
            Some(Outcome::NoReply(w)) => w,
            o => panic!("{o:?}"),
        };
        let blocked = Station { block: vec!["W9XYZ".into()], ..Default::default() };
        assert!(why(ask(&blocked, &quiet, &snr("W9XYZ/P"))).contains("block"));
        let allow = Station { allow: vec!["K2DEF".into()], ..Default::default() };
        assert!(why(ask(&allow, &quiet, &snr("W9XYZ"))).contains("allow"));
        assert_eq!(ask(&allow, &quiet, &snr("K2DEF")), says("K2DEF SNR -07"));
        let idle = Station { idle_minutes: 2, ..Default::default() };
        assert!(why(ask(&idle, &Context { idle_s: 121.0, ..Default::default() }, &snr("W9XYZ"))).contains("idle"));
        assert!(why(ask(&Station::default(), &Context { typing: true, ..Default::default() }, &snr("W9XYZ"))).contains("typing"));
        assert!(why(ask(&Station::default(), &Context { receiving_for_me: true, ..Default::default() }, &snr("W9XYZ"))).contains("arriving"));
        // INFO? with a text, @ALLCALL opt-out, relaying off.
        let info = Station { info: "40M DIPOLE <MYGRID4>".into(), ..Default::default() };
        assert_eq!(ask(&info, &quiet, &Record { cmd: " INFO?".into(), ..snr("W9XYZ") }), says("W9XYZ INFO 40M DIPOLE FN42"));
        assert!(why(ask(&Station::default(), &quiet, &Record { cmd: " INFO?".into(), ..snr("W9XYZ") })).contains("no info text"));
        let avoid = Station { avoid_allcall: true, ..Default::default() };
        let all_q = Record { to: "@ALLCALL".into(), cmd: " QUERY MSGS".into(), ..snr("W9XYZ") };
        assert!(why(ask(&avoid, &quiet, &all_q)).contains("@ALLCALL ignored"));
        let no_relay = Station { relay: false, ..Default::default() };
        assert!(why(ask(&no_relay, &quiet, &Record { cmd: " MSG TO:".into(), text: "K2DEF HI".into(), ..snr("W9XYZ") })).contains("relaying is off"));

        // Heartbeats: acks off, blocked, paused in a QSO, a message arriving, the rate limit.
        let hb = Record { to: "@HB".into(), cmd: " HEARTBEAT".into(), ..snr("W9XYZ") };
        assert_eq!(ask(&Station::default(), &quiet, &hb), says("W9XYZ HEARTBEAT SNR -07"));
        assert!(why(ask(&Station { hb_ack: false, ..Default::default() }, &quiet, &hb)).contains("off"));
        assert!(why(ask(&Station { hb_block: vec!["W9XYZ".into()], ..Default::default() }, &quiet, &hb)).contains("heartbeat block"));
        assert!(why(ask(&Station::default(), &ctx, &hb)).contains("QSO"));
        assert_eq!(ask(&Station { hb_pause_in_qso: false, ..Default::default() }, &ctx, &hb), says("W9XYZ HEARTBEAT SNR -07"));
        assert!(why(ask(&Station::default(), &Context { receiving_any: true, ..Default::default() }, &hb)).contains("arriving"));
        // Typing does not hold a heartbeat acknowledgement.
        assert_eq!(ask(&Station::default(), &Context { typing: true, ..Default::default() }, &hb), says("W9XYZ HEARTBEAT SNR -07"));
        let mut inbox = Inbox::default();
        let five = Station { ack_minutes: 5, ..Default::default() };
        inbox.take_with(&hb, ME, GRID, &five, &quiet);
        inbox.take_with(&Record { utc: 100.0 + 299.0, ..hb.clone() }, ME, GRID, &five, &quiet);
        assert!(matches!(&inbox.previews[0].outcome, Outcome::NoReply(w) if w.contains("< 5 min")));
        inbox.take_with(&Record { utc: 100.0 + 301.0, ..hb.clone() }, ME, GRID, &five, &quiet);
        assert_eq!(inbox.previews[0].outcome, Outcome::Reply("W9XYZ HEARTBEAT SNR -07".into()));

        // A joined group: its messages are filed and answered like the user's own.
        let ares = Station { groups: vec!["@ARES".into()], ..Default::default() };
        let msg = Record { to: "@ARES".into(), cmd: " MSG".into(), text: "NET AT 2000Z".into(), ..snr("W9XYZ") };
        let mut inbox = Inbox::default();
        inbox.take_with(&msg, ME, GRID, &ares, &quiet);
        assert_eq!((inbox.entries.len(), inbox.previews[0].outcome.clone()), (1, Outcome::Reply("W9XYZ ACK".into())));
        let mut not_joined = Inbox::default();
        not_joined.take_with(&msg, ME, GRID, &Station::default(), &quiet);
        assert!(not_joined.entries.is_empty() && not_joined.previews.is_empty());
        assert!(why(ask(&ares, &quiet, &Record { cmd: " AGN?".into(), ..msg.clone() })).contains("groups"));
    }
}
