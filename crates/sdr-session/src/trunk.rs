//! Trunked-radio call following (docs/specs/trunking.md §2, §9, §10.3). The digital-voice
//! decoder only reports `grant`, `release` and `site` events; this state machine stays on the
//! control (or rest) channel and follows calls: a second digital receiver on the voice frequency
//! when it lies inside the current capture, otherwise the radio is retuned and comes back to the
//! control channel when the call ends. Pure logic: the frontend feeds it events and carries out
//! the [`Action`]s, so it runs the same under the desktop app, the CLI or a test.

use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A channel assignment (`digital` event of kind `grant`).
#[derive(Clone, Debug, PartialEq)]
pub struct Grant {
    /// As the decoder names it: DMR, P25, NXDN48, NXDN96.
    pub protocol: String,
    /// tier3, capplus, conplus, xpt, p25 or nxdn.
    pub trunk: String,
    pub system: String,
    /// group, private or data.
    pub call: String,
    pub src: u32,
    pub dst: u32,
    pub channel: Option<u16>,
    /// DMR time slot of the call.
    pub slot: Option<u8>,
    pub freq_hz: Option<f64>,
    pub encrypted: bool,
    pub emergency: bool,
    /// P25 Phase 2: the traffic channel's scrambling seed, for the receiver that follows it.
    pub p25_seed: Option<u64>,
}

impl Grant {
    pub fn from_event(p: &Value) -> Option<Self> {
        (p["kind"] == "grant").then(|| Self {
            protocol: p["protocol"].as_str().unwrap_or("").into(),
            trunk: p["trunk"].as_str().unwrap_or("").into(),
            system: p["system"].as_str().unwrap_or("").into(),
            call: p["call"].as_str().unwrap_or("").into(),
            src: p["src"].as_u64().unwrap_or(0) as u32,
            dst: p["dst"].as_u64().unwrap_or(0) as u32,
            channel: p["channel"].as_u64().map(|c| c as u16),
            slot: p["slot"].as_u64().map(|s| s as u8),
            freq_hz: p["freq_hz"].as_f64(),
            encrypted: p["encrypted"] == true,
            emergency: p["emergency"] == true,
            p25_seed: p["p25_seed"].as_u64(),
        })
    }

    fn same_call(&self, o: &Grant) -> bool {
        (&self.system, &self.call, self.dst) == (&o.system, &o.call, o.dst)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Idle,
    /// Tuned to a grant, waiting for the call's first signal.
    Tuning,
    Following,
    /// The call was released or went quiet: wait `hang_s` for it to continue.
    Hang,
}

/// What the frontend has to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Add the voice receiver: a `digital` channel at `offset_hz` from the centre.
    Open { offset_hz: f64, settings: Value },
    /// Move the voice receiver (it is open, or being opened).
    Move { offset_hz: f64, settings: Value },
    /// Remove the voice receiver.
    Close,
    /// Retune the radio (single-receiver mode; back to the control channel afterwards).
    Center { hz: f64 },
    /// Put the control receiver on this frequency (TSCC moved, Cap+ rest channel moved).
    Control { hz: f64 },
}

/// A capture: its centre, its sample rate and where the control receiver listens.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct View {
    pub center_hz: f64,
    pub rate: f64,
    pub control_hz: f64,
}

pub struct Follower {
    /// How long a released or quiet call is waited for before going back (spec default 2 s).
    pub hang_s: f64,
    /// How long a grant's channel may stay silent before it is given up.
    pub tune_timeout_s: f64,
    /// A waiting grant is still taken this long after it was heard.
    pub queue_age_s: f64,
    /// A higher-priority grant interrupts the followed call.
    pub preempt: bool,
    /// The user's channel tables, per system: channel number → downlink Hz.
    pub tables: BTreeMap<String, BTreeMap<u16, f64>>,
    /// The system and site last heard on the control channel.
    pub system: Option<String>,
    pub site: Option<String>,
    pub state: State,
    /// The followed call, its downlink frequency and priority.
    pub call: Option<(Grant, f64, u8)>,
    view: View,
    since: f64,
    voice_open: bool,
    voice_id: Option<u32>,
    /// Single-receiver mode: the centre to return to.
    home: Option<f64>,
    queue: Vec<(Grant, f64, u8, f64)>,
}

impl Default for Follower {
    fn default() -> Self {
        Self {
            hang_s: 2.0,
            tune_timeout_s: 1.0,
            queue_age_s: 3.0,
            preempt: true,
            tables: BTreeMap::new(),
            system: None,
            site: None,
            state: State::Idle,
            call: None,
            view: View::default(),
            since: 0.0,
            voice_open: false,
            voice_id: None,
            home: None,
            queue: Vec::new(),
        }
    }
}

impl Follower {
    pub fn set_view(&mut self, v: View) {
        self.view = v;
    }

    /// The voice receiver asked for with [`Action::Open`] appeared with this channel id.
    pub fn voice_added(&mut self, id: u32) {
        self.voice_id = Some(id);
    }

    /// The voice receiver is gone without being asked to close (a source switch removed it):
    /// forget it, so stopping does not remove it again and the next call opens a new one.
    pub fn voice_removed(&mut self, id: u32) {
        if self.voice_id == Some(id) {
            (self.voice_open, self.voice_id) = (false, None);
        }
    }

    /// Whether events from channel `id` are the followed call's: the voice receiver, or in
    /// single-receiver mode the control receiver while it sits on the voice channel.
    pub fn is_voice(&self, id: u32, control: Option<u32>) -> bool {
        self.voice_id == Some(id) || self.home.is_some() && control == Some(id)
    }

    pub fn voice_id(&self) -> Option<u32> {
        self.voice_id
    }

    /// Whether the voice receiver is being opened but its id is not known yet.
    pub fn voice_pending(&self) -> bool {
        self.voice_open && self.voice_id.is_none()
    }

    /// Priority of a grant (0 = emergency, 1 = highest … 9), or `None` to ignore it. Lockout,
    /// hold, kind filters and talkgroup priorities (spec §9) plug in here.
    pub fn grant_allowed(&self, g: &Grant) -> Option<u8> {
        Some(if g.emergency { 0 } else { 5 })
    }

    /// The grant's downlink: from the air interface, else the user's table for its system.
    pub fn resolve(&self, g: &Grant) -> Option<f64> {
        g.freq_hz
            .or_else(|| self.tables.get(&g.system)?.get(&g.channel?).copied())
    }

    /// A `digital` event; `from_voice` per [`Follower::is_voice`].
    pub fn on_event(&mut self, now: f64, from_voice: bool, p: &Value) -> Vec<Action> {
        let mut a = Vec::new();
        let slot_ok = || match (
            self.call.as_ref().and_then(|c| c.0.slot),
            p["slot"].as_u64(),
        ) {
            (Some(want), Some(s)) => want as u64 == s,
            _ => true,
        };
        match p["kind"].as_str().unwrap_or("") {
            "site" if !from_voice => {
                if let Some(s) = p["system"].as_str() {
                    self.system = Some(s.into());
                }
                if let Some(i) = p["info"].as_str() {
                    self.site = Some(i.into());
                }
                // The control (Tier III C_MOVE) or rest channel (Cap+) is somewhere else now.
                let sys = p["system"].as_str().unwrap_or("");
                let hz = p["freq_hz"].as_f64().or_else(|| {
                    self.tables
                        .get(sys)?
                        .get(&(p["channel"].as_u64()? as u16))
                        .copied()
                });
                if let Some(hz) = hz
                    && self.home.is_none()
                    && (hz - self.view.control_hz).abs() > 3e3
                {
                    a.push(Action::Control { hz });
                }
            }
            "grant" => {
                let Some(g) = Grant::from_event(p) else {
                    return a;
                };
                if !from_voice && !g.system.is_empty() {
                    self.system = Some(g.system.clone());
                }
                let Some(hz) = self.resolve(&g) else { return a };
                if let Some((cur, cur_hz, _)) = self.call.clone() {
                    if cur.same_call(&g) {
                        // A late-entry repeat refreshes; a new channel (P_GRANT swap) moves.
                        if (hz - cur_hz).abs() > 1e3 || g.slot != cur.slot {
                            self.tune(now, g, hz, self.call.as_ref().map_or(5, |c| c.2), &mut a);
                        }
                        return a;
                    }
                    if (hz - cur_hz).abs() < 1e3
                        && g.slot == cur.slot
                        && self.state != State::Tuning
                    {
                        // Our channel was given to another call: ours is over.
                        self.end(now, &mut a);
                    }
                }
                let Some(prio) = self.grant_allowed(&g) else {
                    return a;
                };
                match &self.call {
                    None => self.tune(now, g, hz, prio, &mut a),
                    Some(c) if self.preempt && prio < c.2 => self.tune(now, g, hz, prio, &mut a),
                    Some(_) => {
                        self.queue.retain(|q| !q.0.same_call(&g));
                        self.queue.push((g, hz, prio, now));
                    }
                }
            }
            "release" => {
                let mine = self.call.as_ref().is_some_and(|(c, _, _)| {
                    from_voice && slot_ok()
                        || p["channel"].as_u64().map(|x| x as u16) == c.channel
                            && p["slot"].as_u64().map(|x| x as u8) == c.slot
                });
                if mine && matches!(self.state, State::Following | State::Tuning) {
                    (self.state, self.since) = (State::Hang, now);
                }
            }
            "voice_end" if from_voice && slot_ok() && self.state == State::Following => {
                (self.state, self.since) = (State::Hang, now);
            }
            k if from_voice && slot_ok() && k != "voice_end" => {
                let same = self
                    .call
                    .as_ref()
                    .is_some_and(|c| p["dst"].as_u64() == Some(c.0.dst as u64));
                match self.state {
                    State::Tuning => self.state = State::Following,
                    State::Hang if same && k == "voice_start" => self.state = State::Following,
                    _ => {}
                }
                self.since = now;
            }
            _ => {}
        }
        a
    }

    /// Timeouts: an unanswered grant, the end of the hang time; then the best waiting grant.
    pub fn tick(&mut self, now: f64) -> Vec<Action> {
        let mut a = Vec::new();
        // The wait for the call's signal starts once the voice receiver exists.
        if self.state == State::Tuning && self.voice_pending() {
            self.since = now;
        }
        let over = match self.state {
            State::Tuning => now - self.since > self.tune_timeout_s,
            State::Hang => now - self.since > self.hang_s,
            // shortcut: the decoder reports no per-burst activity, so a call whose end was missed
            // is dropped after a minute without events; add an activity event if that bites.
            State::Following => now - self.since > 60.0,
            _ => false,
        };
        if over {
            self.end(now, &mut a);
        }
        if self.state == State::Idle {
            self.queue.retain(|q| now - q.3 <= self.queue_age_s);
            if let Some(i) = (0..self.queue.len()).min_by_key(|&i| self.queue[i].2) {
                let (g, hz, prio, _) = self.queue.remove(i);
                self.tune(now, g, hz, prio, &mut a);
            }
        }
        a
    }

    /// Following off: close the voice receiver and go back to the control channel.
    /// What it is doing, for assistants (MCP) and scripts: state, system, site, the followed call
    /// and how many grants wait.
    pub fn report(&self) -> Value {
        let call = self.call.as_ref().map(|(g, hz, prio)| {
            json!({ "protocol": g.protocol, "trunk": g.trunk, "call": g.call, "from": g.src, "to": g.dst, "slot": g.slot,
                    "frequency_hz": hz, "encrypted": g.encrypted, "emergency": g.emergency, "priority": prio })
        });
        let state = match self.state {
            State::Idle => "waiting for a call",
            State::Tuning => "tuning to a call",
            State::Following => "following a call",
            State::Hang => "holding after a call",
        };
        json!({ "state": state, "system": self.system, "site": self.site, "call": call, "waiting": self.queue.len() })
    }

    pub fn stop(&mut self) -> Vec<Action> {
        let mut a = Vec::new();
        self.end(0.0, &mut a);
        if self.voice_open {
            a.push(Action::Close);
            (self.voice_open, self.voice_id) = (false, None);
        }
        self.queue.clear();
        a
    }

    fn tune(&mut self, now: f64, g: Grant, hz: f64, prio: u8, a: &mut Vec<Action>) {
        let v = self.view;
        let mut settings = json!({
            "protocol": g.protocol.to_lowercase(),
            "slot": g.slot.unwrap_or(0),
        });
        if let Some(seed) = g.p25_seed {
            settings["p25_seed"] = seed.into();
        }
        let offset = hz - v.center_hz;
        if offset.abs() < v.rate / 2.0 - 12.5e3 {
            a.push(if self.voice_open {
                Action::Move {
                    offset_hz: offset,
                    settings,
                }
            } else {
                Action::Open {
                    offset_hz: offset,
                    settings,
                }
            });
            self.voice_open = true;
        } else {
            // Outside the capture: the control receiver itself goes to the voice channel.
            if self.voice_open {
                a.push(Action::Close);
                (self.voice_open, self.voice_id) = (false, None);
            }
            let home = *self.home.get_or_insert(v.center_hz);
            a.push(Action::Center {
                hz: hz - (v.control_hz - home),
            });
        }
        (self.state, self.since, self.call) = (State::Tuning, now, Some((g, hz, prio)));
    }

    /// The call is over: back to idle (the voice receiver stays open for the next call).
    fn end(&mut self, now: f64, a: &mut Vec<Action>) {
        if let Some(home) = self.home.take() {
            a.push(Action::Center { hz: home });
        }
        (self.state, self.since, self.call) = (State::Idle, now, None);
    }
}

/// One channel of a DSD+ `.frequencies` file.
#[derive(Clone, Debug, PartialEq)]
pub struct FreqLine {
    pub protocol: String,
    pub network: String,
    pub site: String,
    pub channel: u16,
    pub hz: f64,
}

/// Reads a DSD+ `.frequencies` file: one channel per line, `protocol, networkID, siteNumber,
/// OTAchannelNumber, TXfrequency, RXfrequency, …`; lines starting with `;`, `#` or `//` are
/// comments. Frequencies in MHz (or Hz when large).
// shortcut: the TX frequency (the site's transmit, i.e. our downlink) is taken, RX when TX is 0;
// check against a real file when one is at hand.
pub fn parse_frequencies(text: &str) -> Vec<FreqLine> {
    let hz = |s: &str| {
        let v: f64 = s.trim().parse().ok()?;
        let v = if v < 1e5 { v * 1e6 } else { v };
        (v > 0.0).then_some(v)
    };
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.is_empty() || l.starts_with([';', '#']) || l.starts_with("//") {
                return None;
            }
            let f: Vec<&str> = l.split(',').map(str::trim).collect();
            Some(FreqLine {
                protocol: f.first()?.to_string(),
                network: f.get(1)?.to_string(),
                site: f.get(2)?.to_string(),
                channel: f.get(3)?.parse().ok()?,
                hz: hz(f.get(4)?).or_else(|| hz(f.get(5)?))?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(dst: u32, channel: u16, slot: u8, freq: Option<f64>) -> Value {
        let mut g = json!({ "protocol": "DMR", "kind": "grant", "trunk": "tier3", "system": "DMR T3 small 37/3",
            "call": "group", "src": 2380101, "dst": dst, "channel": channel, "slot": slot });
        if let Some(f) = freq {
            g["freq_hz"] = f.into();
        }
        g
    }

    fn follower() -> Follower {
        let mut f = Follower::default();
        f.set_view(View {
            center_hz: 438.6e6,
            rate: 250e3,
            control_hz: 438.6375e6,
        });
        f
    }

    #[test]
    fn report_says_what_is_followed() {
        let mut f = follower();
        assert_eq!(f.report()["state"], "waiting for a call");
        assert!(f.report()["call"].is_null());
        f.on_event(0.0, false, &grant(9, 5, 2, Some(438.6625e6)));
        let r = f.report();
        assert_eq!((r["state"].as_str(), r["system"].as_str()), (Some("tuning to a call"), Some("DMR T3 small 37/3")));
        assert_eq!((r["call"]["to"].as_u64(), r["call"]["slot"].as_u64(), r["call"]["frequency_hz"].as_f64()), (Some(9), Some(2), Some(438.6625e6)));
    }

    #[test]
    fn follows_a_grant_on_a_second_receiver_and_comes_back() {
        let mut f = follower();
        let a = f.on_event(0.0, false, &grant(9, 5, 2, Some(438.6625e6)));
        assert_eq!(
            a,
            [Action::Open {
                offset_hz: 62_500.0,
                settings: json!({ "protocol": "dmr", "slot": 2 })
            }]
        );
        assert_eq!(
            (f.state, f.system.as_deref()),
            (State::Tuning, Some("DMR T3 small 37/3"))
        );
        f.voice_added(7);
        assert!(f.is_voice(7, Some(3)) && !f.is_voice(3, Some(3)));
        // Voice on the other slot does not count; on ours it does.
        f.on_event(
            0.2,
            true,
            &json!({ "kind": "voice_start", "slot": 1, "dst": 5 }),
        );
        assert_eq!(f.state, State::Tuning);
        f.on_event(
            0.3,
            true,
            &json!({ "kind": "voice_start", "slot": 2, "dst": 9 }),
        );
        assert_eq!(f.state, State::Following);
        // A late-entry repeat is a refresh, not a retune; the call never times out while it lasts.
        assert!(
            f.on_event(1.0, false, &grant(9, 5, 2, Some(438.6625e6)))
                .is_empty()
        );
        assert!(f.tick(20.0).is_empty());
        assert_eq!(f.state, State::Following);
        f.on_event(
            20.0,
            true,
            &json!({ "kind": "voice_end", "slot": 2, "dst": 9 }),
        );
        assert_eq!(f.state, State::Hang);
        // The same talkgroup again within the hang time: still following.
        f.on_event(
            21.0,
            true,
            &json!({ "kind": "voice_start", "slot": 2, "dst": 9 }),
        );
        assert_eq!(f.state, State::Following);
        f.on_event(
            22.0,
            true,
            &json!({ "kind": "release", "slot": 2, "channel": 0 }),
        );
        assert_eq!(f.state, State::Hang);
        assert!(f.tick(23.0).is_empty());
        f.tick(24.5);
        assert_eq!((f.state, f.call.is_none()), (State::Idle, true));
        // The next grant reuses the open receiver.
        let a = f.on_event(30.0, false, &grant(10, 6, 1, Some(438.675e6)));
        assert!(matches!(a[..], [Action::Move { .. }]), "{a:?}");
        // A source switch removes the voice receiver: stopping does not remove it again, and the
        // next call opens a new one.
        f.voice_removed(7);
        assert!(!f.stop().contains(&Action::Close));
        let a = f.on_event(40.0, false, &grant(11, 6, 1, Some(438.675e6)));
        assert!(matches!(a[..], [Action::Open { .. }]), "{a:?}");
    }

    #[test]
    fn silent_grant_times_out_and_unknown_frequencies_are_not_followed() {
        let mut f = follower();
        assert!(f.on_event(0.0, false, &grant(9, 5, 2, None)).is_empty());
        // The user's table gives the frequency.
        f.tables
            .entry("DMR T3 small 37/3".into())
            .or_default()
            .insert(5, 438.6625e6);
        assert_eq!(f.on_event(0.0, false, &grant(9, 5, 2, None)).len(), 1);
        // The time-out runs from when the voice receiver exists.
        f.tick(1.5);
        assert_eq!(f.state, State::Tuning);
        f.voice_added(7);
        f.tick(2.0);
        assert_eq!(f.state, State::Tuning);
        f.tick(2.6);
        assert_eq!(f.state, State::Idle);
    }

    #[test]
    fn outside_the_capture_retunes_and_returns() {
        let mut f = follower();
        let a = f.on_event(0.0, false, &grant(9, 5, 2, Some(439.6e6)));
        // The control receiver (37.5 kHz above centre) is put on the voice channel.
        assert_eq!(a, [Action::Center { hz: 439.5625e6 }]);
        assert!(f.is_voice(3, Some(3)));
        f.on_event(
            0.2,
            true,
            &json!({ "kind": "voice_start", "slot": 2, "dst": 9 }),
        );
        f.on_event(
            5.0,
            true,
            &json!({ "kind": "voice_end", "slot": 2, "dst": 9 }),
        );
        assert_eq!(f.tick(7.5), [Action::Center { hz: 438.6e6 }]);
        assert!(!f.is_voice(3, Some(3)));
    }

    #[test]
    fn busy_grants_wait_unless_they_outrank_the_call() {
        let mut f = follower();
        f.on_event(0.0, false, &grant(9, 5, 2, Some(438.6625e6)));
        f.on_event(
            0.1,
            true,
            &json!({ "kind": "voice_start", "slot": 2, "dst": 9 }),
        );
        assert!(
            f.on_event(0.5, false, &grant(10, 6, 1, Some(438.675e6)))
                .is_empty()
        );
        let mut e = grant(11, 7, 1, Some(438.6875e6));
        e["emergency"] = true.into();
        assert!(matches!(
            f.on_event(0.6, false, &e)[..],
            [Action::Move { .. }]
        ));
        assert_eq!(f.call.as_ref().map(|c| c.0.dst), Some(11));
        f.on_event(
            0.7,
            true,
            &json!({ "kind": "voice_start", "slot": 1, "dst": 11 }),
        );
        f.on_event(
            1.0,
            true,
            &json!({ "kind": "voice_end", "slot": 1, "dst": 11 }),
        );
        // TG 10 waits 3 s at most: by 3.6 s (hang over at 3.0) it is stale.
        f.tick(3.6);
        assert_eq!(f.state, State::Idle);
        // Within the queue age it is taken when the call ends.
        f.on_event(10.0, false, &grant(9, 5, 2, Some(438.6625e6)));
        f.on_event(
            10.1,
            true,
            &json!({ "kind": "voice_start", "slot": 2, "dst": 9 }),
        );
        f.on_event(10.2, false, &grant(10, 6, 1, Some(438.675e6)));
        f.on_event(
            10.3,
            false,
            &json!({ "kind": "release", "channel": 5, "slot": 2 }),
        );
        assert!(matches!(f.tick(12.4)[..], [Action::Move { .. }]));
        assert_eq!(f.call.as_ref().map(|c| c.0.dst), Some(10));
    }

    #[test]
    fn a_queued_p25_grant_keeps_its_scrambling_seed() {
        let mut f = follower();
        f.on_event(0.0, false, &grant(9, 5, 2, Some(438.6625e6)));
        f.on_event(
            0.1,
            true,
            &json!({ "kind": "voice_start", "slot": 2, "dst": 9 }),
        );
        let mut g = grant(10, 6, 1, Some(438.675e6));
        (g["protocol"], g["p25_seed"]) = ("P25".into(), 0xBEE_003A_1293u64.into());
        assert!(f.on_event(0.2, false, &g).is_empty(), "queued behind the call");
        f.on_event(
            0.3,
            false,
            &json!({ "kind": "release", "channel": 5, "slot": 2 }),
        );
        let a = f.tick(2.5);
        let [Action::Move { settings, .. }] = &a[..] else {
            panic!("{a:?}")
        };
        assert_eq!(settings["p25_seed"], 0xBEE_003A_1293u64);
        assert_eq!(settings["protocol"], "p25");
    }

    #[test]
    fn rest_channel_moves_the_control_receiver() {
        let mut f = follower();
        f.tables
            .entry("Cap+ CC 1".into())
            .or_default()
            .extend([(1, 438.6375e6), (2, 438.65e6)]);
        let site = |ch: u16| json!({ "kind": "site", "system": "Cap+ CC 1", "channel": ch, "slot": 1, "info": "rest" });
        assert!(f.on_event(0.0, false, &site(1)).is_empty());
        assert_eq!(
            f.on_event(1.0, false, &site(2)),
            [Action::Control { hz: 438.65e6 }]
        );
    }

    #[test]
    fn dsd_plus_frequencies_file() {
        let t = "; protocol, networkID, siteNumber, OTAchannelNumber, TXfrequency, RXfrequency\n\
                 DMR, 1, 1, 1, 455.0125, 460.0125\n\
                 DMR, 1, 1, 2, 0, 455.0375\n\
                 // bad line\n\
                 DMR, 1, 1, x, 455.0625\n";
        let v = parse_frequencies(t);
        assert_eq!(
            v.iter().map(|l| (l.channel, l.hz)).collect::<Vec<_>>(),
            [(1, 455_012_500.0), (2, 455_037_500.0)]
        );
    }
}
