//! RDS-TMC traffic messages (ISO 14819-1 ALERT-C, usually in group 8A): single-group messages and
//! multi-group messages of up to five groups with their optional fields (duration, control codes,
//! length of route affected, speed limit, quantifiers, supplementary information, start and stop
//! times, added events, detailed diversion route). The group layout, the multi-group assembly,
//! the quantifier and time scales and which events take a quantifier of which kind follow redsea
//! (`src/tmc/tmc.cc`, `src/tmc/message.cc`, `src/tmc/events_data.cc`; ISC/MIT, © Oona Räisänen).
//!
//! The event texts below are RustSDR's own short wording for the most common ISO 14819-2 event
//! codes; any other code is shown as its number. Locations are numbers in the station's location
//! table (LCL); the tables themselves are third-party data the user opens in the app, never bundled.
//! A service that encrypts its locations (location table number 0) keeps them hidden: no key is
//! ever used or guessed.

/// One traffic message.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TmcMessage {
    /// Event codes (ISO 14819-2): the main one first, then any a multi-group message adds.
    pub events: Vec<u16>,
    /// Location code in the station's location table; None when the service encrypts locations.
    pub location: Option<u16>,
    /// How many further locations the problem reaches (0–31) …
    pub extent: u8,
    /// … counted in the road's negative direction (else positive).
    pub negative: bool,
    /// Duration code 0–7 (0: none given); see [`TmcMessage::duration_text`].
    pub duration: u8,
    /// Drivers are advised to take a diversion.
    pub diversion: bool,
    /// Detailed diversion: location codes of the way round.
    pub diversion_route: Vec<u16>,
    pub speed_limit_kmh: Option<u16>,
    /// Length of route affected, as sent (0–31); see [`TmcMessage::length_text`].
    pub length: Option<u8>,
    /// Quantifiers as (index into `events`, value as sent).
    pub quantifiers: Vec<(usize, u8)>,
    /// Supplementary information codes (ISO 14819-2).
    pub supplementary: Vec<u8>,
    /// Start and stop time codes; see [`time_text`].
    pub start: Option<u8>,
    pub stop: Option<u8>,
}

impl TmcMessage {
    /// The events as sentences, each with its quantifier, then the supplementary information,
    /// e.g. "Queuing traffic (up to 20 km/h). Drive carefully." (unknown codes by number).
    pub fn describe(&self) -> String {
        let events = self.events.iter().enumerate().map(|(i, &e)| {
            let t = event_text(e).map_or_else(|| format!("Event {e}"), str::to_string);
            match self.quantifiers.iter().find(|q| q.0 == i) {
                Some(&(_, q)) => format!("{t} ({}).", quantifier_text(e, q).unwrap_or_else(|| q.to_string())),
                None => format!("{t}."),
            }
        });
        let supp = self.supplementary.iter().map(|&c| match supplementary_text(c) {
            Some(t) => format!("{t}."),
            None => format!("Supplementary information {c}."),
        });
        events.chain(supp).collect::<Vec<_>>().join(" ")
    }

    /// The length of road affected, e.g. "for 14 km" (ISO 14819-1: 1 km steps to 10, 2 km to 20,
    /// 5 km to 100; 0 means more than 100 km).
    pub fn length_text(&self) -> Option<String> {
        let km = match self.length? {
            0 => return Some("for more than 100 km".into()),
            l @ 1..=10 => l as u32,
            l @ 11..=15 => 10 + 2 * (l as u32 - 10),
            l => 25 + 5 * (l as u32 - 16),
        };
        Some(format!("for {km} km"))
    }

    /// How long the message is expected to hold, read by the main event's duration type
    /// (ISO 14819-1: dynamic events in hours, longer-lasting ones in days).
    pub fn duration_text(&self) -> Option<&'static str> {
        const DYNAMIC: [&str; 8] = [
            "",
            "for at least 15 minutes",
            "for at least 30 minutes",
            "for at least 1 hour",
            "for at least 2 hours",
            "for at least 3 hours",
            "for at least 4 hours",
            "for the rest of the day",
        ];
        const LONGER: [&str; 8] = [
            "",
            "for the next few hours",
            "for the rest of the day",
            "until tomorrow evening",
            "for the rest of the week",
            "until the end of next week",
            "until the end of the month",
            "for a long time",
        ];
        let lasting = self.events.first().is_some_and(|&e| longer_lasting(e));
        let t = if lasting { LONGER } else { DYNAMIC }[self.duration as usize & 7];
        (!t.is_empty()).then_some(t)
    }
}

/// Builds messages from the TMC user groups of one station.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Assembler {
    /// Continuity index of the multi-group message being received, and its groups (first,
    /// second, then the ones with group sequence 2, 1, 0) as (block C, block D).
    ci: u16,
    parts: [Option<[u16; 2]>; 5],
}

impl Assembler {
    /// One TMC group: `x` is block B's low five bits, `y` block C, `z` block D. Returns a message
    /// once one is complete. Tuning information and encryption administration groups are skipped.
    pub(super) fn push(&mut self, x: u16, y: u16, z: u16, encrypted: bool) -> Option<TmcMessage> {
        let location = (!encrypted).then_some(z);
        if x & 0x10 != 0 || x & 0x1F == 0 {
            return None;
        }
        if x & 8 != 0 {
            return Some(TmcMessage {
                events: vec![y & 0x7FF],
                location,
                extent: (y >> 11 & 7) as u8,
                negative: y >> 14 & 1 == 1,
                duration: (x & 7) as u8,
                diversion: y >> 15 == 1,
                ..Default::default()
            });
        }
        let ci = x & 7;
        if y >> 15 == 1 {
            *self = Self { ci, parts: [Some([y, z]), None, None, None, None] };
            return None;
        }
        if ci != self.ci || self.parts[0].is_none() {
            return None;
        }
        let gsi = (y >> 12 & 3) as usize;
        let slot = if y >> 14 & 1 == 1 { 1 } else { 4 - gsi };
        self.parts[slot] = Some([y, z]);
        if gsi != 0 {
            return None;
        }
        let parts = std::mem::take(self).parts;
        let [first_y, first_z] = parts[0]?;
        let mut m = TmcMessage {
            events: vec![first_y & 0x7FF],
            location: (!encrypted).then_some(first_z),
            extent: (first_y >> 11 & 7) as u8,
            negative: first_y >> 14 & 1 == 1,
            ..Default::default()
        };
        // The second group's sequence number says how many groups follow it; all must be in.
        let follow = (parts[1]?[0] >> 12 & 3) as usize;
        let mut bits = Bits::default();
        for i in std::iter::once(1).chain(5 - follow..5) {
            let [y, z] = parts[i]?;
            bits.push(y as u32 & 0xFFF, 12);
            bits.push(z as u32, 16);
        }
        // Optional fields: a 4-bit label, then data of the label's size (ISO 14819-1).
        const SIZE: [u32; 16] = [3, 3, 5, 5, 5, 8, 8, 8, 8, 11, 16, 16, 16, 16, 0, 0];
        while let Some(label) = bits.take(4) {
            let Some(v) = bits.take(SIZE[label as usize]) else { break };
            match (label, v) {
                // Padding at the end.
                (0, 0) => break,
                (0, d) => m.duration = d as u8,
                (1, 5) => m.diversion = true,
                (1, 6) => m.extent += 8,
                (1, 7) => m.extent += 16,
                (2, l) => m.length = Some(l as u8),
                (3, s) => m.speed_limit_kmh = Some(s as u16 * 5),
                // A quantifier belongs to the event before it, if that event takes one of its size.
                (4 | 5, q) => {
                    let i = m.events.len() - 1;
                    let fits = quantifier_kind(m.events[i]).is_some_and(|k| (k <= 5) == (label == 4));
                    if fits && !m.quantifiers.iter().any(|x| x.0 == i) {
                        m.quantifiers.push((i, q as u8));
                    }
                }
                (6, c) => m.supplementary.push(c as u8),
                (7, t) => m.start = Some(t as u8),
                (8, t) => m.stop = Some(t as u8),
                (9, e) => m.events.push(e as u16),
                (10, l) => m.diversion_route.push(l as u16),
                _ => {}
            }
        }
        Some(m)
    }
}

/// Bits of a multi-group message's optional part, first bit first.
#[derive(Default)]
struct Bits {
    v: u128,
    n: u32,
}

impl Bits {
    fn push(&mut self, v: u32, n: u32) {
        self.v = self.v << n | v as u128;
        self.n += n;
    }

    fn take(&mut self, n: u32) -> Option<u32> {
        if n > self.n {
            return None;
        }
        self.n -= n;
        Some((self.v >> self.n) as u32 & ((1u32 << n) - 1))
    }
}

/// A start or stop time code (ISO 14819-1): "14:30", "tomorrow at 06:00", "day 12 of the
/// month", "mid-July" or "end of July".
pub fn time_text(t: u8) -> String {
    const MONTHS: [&str; 12] =
        ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    match t {
        0..=95 => format!("{:02}:{:02}", t / 4, 15 * (t % 4)),
        96..=200 => {
            let (days, hour) = ((t - 96) / 24, (t - 96) % 24);
            match days {
                0 => format!("{hour:02}:00"),
                1 => format!("tomorrow at {hour:02}:00"),
                d => format!("{hour:02}:00 in {d} days"),
            }
        }
        201..=231 => format!("day {} of the month", t - 200),
        _ => {
            let (m, end) = ((t - 232) / 2, (t - 232) % 2 == 1);
            MONTHS.get(m as usize).map_or_else(String::new, |m| format!("{}{m}", if end { "end of " } else { "mid-" }))
        }
    }
}

/// The quantifier of event `code` in words, e.g. "up to 15 minutes"; None for an event that takes
/// no quantifier. Scales as ISO 14819-1 defines them per quantifier kind.
pub fn quantifier_text(code: u16, q: u8) -> Option<String> {
    let kind = quantifier_kind(code)?;
    // Five-bit quantifiers count 0 as 32.
    let q = if kind <= 5 && q == 0 { 32 } else { q as u32 };
    let tenths = |q: u32| { let d = if q <= 100 { q } else { 100 + (q - 100) * 5 }; format!("{}.{}", d / 10, d % 10) };
    Some(match kind {
        0 => (if q > 28 { 2 * q - 28 } else { q }).to_string(),
        1 => (match q { 0..=4 => q, 5..=14 => (q - 4) * 10, _ => (q - 12) * 50 }).to_string(),
        2 => format!("less than {} m", q * 10),
        3 => format!("{} %", if q == 32 { 0 } else { q * 5 }),
        4 => format!("up to {} km/h", q * 5),
        5 => match q {
            0..=10 => format!("up to {} minutes", q * 5),
            11..=22 => format!("up to {} hours", q - 10),
            _ => format!("up to {} hours", (q - 20) * 6),
        },
        6 => format!("{} °C", q as i32 - 51),
        7 => { let m = q.saturating_sub(1) * 10; format!("{:02}:{:02}", m / 60, m % 60) }
        8 => format!("{} t", tenths(q)),
        9 => format!("{} m", tenths(q)),
        10 => format!("up to {q} mm"),
        11 => format!("{:.1} MHz", 87.5 + q as f64 / 10.0),
        _ => format!("{} kHz", if q <= 15 { 153 + (q.max(1) - 1) * 9 } else { 531 + (q - 16) * 9 }),
    })
}

/// Which kind of quantifier an event takes (ISO 14819-2), for the events in [`EVENTS`].
fn quantifier_kind(code: u16) -> Option<u8> {
    QUANTIFIERS.binary_search_by_key(&code, |q| q.0).ok().map(|i| QUANTIFIERS[i].1)
}

/// (event code, quantifier kind), sorted: 0 small number, 1 number, 2 less than metres, 3 percent,
/// 4 up to km/h, 5 up to a time; 6-12 (temperature, time, tonnes, metres, millimetres, MHz, kHz)
/// are for events not in [`EVENTS`].
#[rustfmt::skip]
const QUANTIFIERS: &[(u16, u8)] = &[
    (82, 0), (108, 4), (109, 4), (110, 4), (111, 4), (112, 4), (113, 4), (115, 4), (116, 4), (117, 4), (118, 4),
    (119, 4), (120, 4), (122, 4), (124, 4), (125, 4), (131, 4), (132, 4), (133, 4), (134, 4), (136, 4), (137, 4),
    (138, 4), (142, 4), (143, 4), (200, 5), (201, 0), (202, 0), (203, 0), (204, 0), (205, 0), (206, 0), (207, 0),
    (208, 0), (209, 0), (210, 0), (211, 0), (212, 0), (213, 0), (214, 0), (215, 0), (221, 0), (222, 0), (228, 0),
    (229, 0), (236, 0), (240, 0), (241, 0), (242, 0), (243, 0), (244, 0), (245, 0), (246, 0), (247, 5), (248, 5),
    (249, 5), (341, 0), (342, 0), (343, 0), (345, 0), (393, 0), (394, 0), (500, 0), (501, 0), (502, 0), (503, 0),
    (701, 0), (702, 0), (703, 0), (704, 0), (705, 0), (706, 0), (707, 0), (708, 0), (709, 0), (710, 0), (716, 0),
    (735, 0), (736, 0), (737, 0), (738, 0), (739, 0), (740, 0), (741, 0), (742, 0), (743, 0), (744, 0), (745, 0),
    (746, 0), (747, 5), (748, 5), (749, 5), (803, 0), (901, 0), (902, 0), (905, 0), (906, 0), (1001, 0), (1003, 0),
    (1006, 0), (1007, 0), (1008, 0), (1009, 0), (1010, 0), (1011, 0), (1012, 0), (1013, 0), (1014, 0), (1015, 0),
    (1016, 0), (1018, 0), (1019, 0), (1020, 0), (1202, 4), (1203, 4), (1204, 4), (1205, 4), (1206, 4), (1301, 2),
    (1304, 2), (1306, 3), (1307, 2), (1308, 2), (1309, 2), (1310, 2), (1601, 5),
];

/// Own wording for the common supplementary information codes (ISO 14819-2).
fn supplementary_text(code: u8) -> Option<&'static str> {
    Some(match code {
        1 => "Lorries should avoid the area",
        2 => "Follow the signs",
        3 => "Follow the diversion signs",
        4 => "Diversion in place",
        5 => "No suitable diversion",
        12 => "Drive carefully",
        13 => "Keep your distance",
        17 => "No overtaking",
        18 => "Use headlights",
        19 => "Use fog lights",
        24 => "Winter equipment advised",
        25 => "Snow chains advised",
        26 => "Snow chains required",
        31 => "In the opposite direction",
        33 => "In the overtaking lane",
        35 => "In the right lane",
        37 => "In the left lane",
        39 => "Police directing traffic",
        40 => "Police on the scene",
        42 => "Rescue and recovery work under way",
        46 => "Travel only if you must",
        47 => "Higher risk of accidents",
        _ => return None,
    })
}

/// True for an event whose duration counts in days (ISO 14819-2 "longer lasting").
fn longer_lasting(code: u16) -> bool {
    EVENTS.binary_search_by_key(&code, |e| e.0).is_ok_and(|i| EVENTS[i].2)
}

/// Text of an event code, for the common codes in [`EVENTS`].
pub fn event_text(code: u16) -> Option<&'static str> {
    EVENTS.binary_search_by_key(&code, |e| e.0).ok().map(|i| EVENTS[i].1)
}

/// (code, text, longer lasting), sorted by code. Own wording of the ISO 14819-2 meanings.
#[rustfmt::skip]
const EVENTS: &[(u16, &str, bool)] = &[
    (1, "Traffic problem", false),
    (11, "Overheight warning system triggered", false),
    (16, "Closed, rescue and recovery work under way", false),
    (20, "Service area full, use another one", false),
    (22, "Service area fuel station closed", true),
    (23, "Service area restaurant closed", true),
    (24, "Bridge closed", true),
    (25, "Tunnel closed", true),
    (26, "Bridge blocked", false),
    (27, "Tunnel blocked", false),
    (28, "Road closed now and then", false),
    (36, "Fuel station open again", false),
    (37, "Restaurant open again", false),
    (55, "Traffic problem expected", false),
    (56, "Congestion expected", false),
    (57, "Normal traffic expected", false),
    (70, "Congestion, average speed 10 km/h", false),
    (71, "Congestion, average speed 20 km/h", false),
    (72, "Congestion, average speed 30 km/h", false),
    (73, "Congestion, average speed 40 km/h", false),
    (74, "Congestion, average speed 50 km/h", false),
    (75, "Congestion, average speed 60 km/h", false),
    (76, "Congestion, average speed 70 km/h", false),
    (80, "Heavy traffic expected", true),
    (81, "Congestion expected", true),
    (82, "Roadworks, heavy traffic expected", true),
    (83, "Closed ahead, heavy traffic expected", true),
    (84, "Major event, heavy traffic expected", true),
    (85, "Sports event, heavy traffic expected", true),
    (86, "Fair, heavy traffic expected", true),
    (87, "Evacuation, heavy traffic expected", true),
    (88, "Congestion forecast withdrawn", true),
    (89, "Message cancelled", false),
    (101, "Stationary traffic", false),
    (102, "Stationary traffic for 1 km", false),
    (103, "Stationary traffic for 2 km", false),
    (104, "Stationary traffic for 4 km", false),
    (105, "Stationary traffic for 6 km", false),
    (106, "Stationary traffic for 10 km", false),
    (107, "Stationary traffic expected", false),
    (108, "Queuing traffic", false),
    (109, "Queuing traffic for 1 km", false),
    (110, "Queuing traffic for 2 km", false),
    (111, "Queuing traffic for 4 km", false),
    (112, "Queuing traffic for 6 km", false),
    (113, "Queuing traffic for 10 km", false),
    (114, "Queuing traffic expected", false),
    (115, "Slow traffic", false),
    (116, "Slow traffic for 1 km", false),
    (117, "Slow traffic for 2 km", false),
    (118, "Slow traffic for 4 km", false),
    (119, "Slow traffic for 6 km", false),
    (120, "Slow traffic for 10 km", false),
    (121, "Slow traffic expected", false),
    (122, "Heavy traffic", false),
    (123, "Heavy traffic expected", false),
    (124, "Traffic flowing freely", false),
    (125, "Traffic building up", false),
    (126, "No problems to report", false),
    (127, "Congestion cleared", false),
    (128, "Message cancelled", false),
    (129, "Stationary traffic for 3 km", false),
    (130, "Risk of stationary traffic", false),
    (131, "Queuing traffic for 3 km", false),
    (132, "Risk of queuing traffic", false),
    (133, "Long queues", false),
    (134, "Slow traffic for 3 km", false),
    (135, "Traffic easing", false),
    (136, "Congestion", false),
    (137, "Less traffic than usual", false),
    (138, "Queuing traffic, approach with care", false),
    (139, "Queuing traffic round a bend", false),
    (140, "Queuing traffic over the top of a hill", false),
    (141, "All accidents cleared, no problems to report", false),
    (142, "More traffic than usual", false),
    (143, "Much more traffic than usual", false),
    (200, "Pile-up of several vehicles, delays", false),
    (201, "Accident", false),
    (202, "Serious accident", false),
    (203, "Accident with several vehicles", false),
    (204, "Accident with a lorry", false),
    (205, "Accident with hazardous goods", false),
    (206, "Accident with spilt fuel", false),
    (207, "Accident with spilt chemicals", false),
    (208, "Drivers slowing to look at an accident", false),
    (209, "Accident on the other carriageway", false),
    (210, "Lost load", false),
    (211, "Broken-down vehicle", false),
    (212, "Broken-down lorry", false),
    (213, "Vehicle on fire", false),
    (214, "Incident", false),
    (215, "Accident, stationary traffic", false),
    (221, "Accident, risk of stationary traffic", false),
    (222, "Accident, queuing traffic", false),
    (228, "Accident, risk of queuing traffic", false),
    (229, "Accident, slow traffic", false),
    (236, "Accident, heavy traffic", false),
    (240, "Road closed after an accident", false),
    (241, "Accident, right lane blocked", false),
    (242, "Accident, centre lane blocked", false),
    (243, "Accident, left lane blocked", false),
    (244, "Accident, hard shoulder blocked", false),
    (245, "Accident, two lanes blocked", false),
    (246, "Accident, three lanes blocked", false),
    (247, "Accident, delays", false),
    (248, "Accident, delays expected", false),
    (249, "Accident, long delays", false),
    (341, "Jackknifed lorry", false),
    (342, "Vehicle spun round", false),
    (343, "Earlier accident", false),
    (344, "Accident investigation", false),
    (345, "Second accident", false),
    (391, "Accident investigation, danger", false),
    (393, "Broken-down vehicle, danger", false),
    (394, "Broken-down lorry, danger", false),
    (395, "Road clear again", false),
    (396, "Incident cleared", false),
    (397, "Rescue and recovery work under way", false),
    (399, "Message cancelled", false),
    (401, "Closed", true),
    (402, "Blocked", false),
    (405, "No through traffic", true),
    (408, "Slip roads closed", true),
    (409, "Slip road restrictions", true),
    (410, "Closed ahead, stationary traffic", false),
    (416, "Closed ahead, risk of stationary traffic", false),
    (466, "Slip roads open again", true),
    (467, "Open again", false),
    (468, "Message cancelled", false),
    (469, "Closed ahead", true),
    (470, "Blocked ahead", false),
    (500, "Lane closed", true),
    (501, "Right lane closed", true),
    (502, "Centre lane closed", true),
    (503, "Left lane closed", true),
    (504, "Hard shoulder closed", true),
    (505, "Two lanes closed", true),
    (506, "Three lanes closed", true),
    (510, "Hard shoulder blocked", false),
    (511, "Two lanes blocked", false),
    (512, "Three lanes blocked", false),
    (513, "One lane, traffic in turns", true),
    (517, "Contraflow", true),
    (518, "Narrow lanes", true),
    (519, "Contraflow with narrow lanes", true),
    (625, "Message cancelled", false),
    (630, "Open", true),
    (631, "Road clear again", false),
    (632, "Entry open again", true),
    (633, "Exit open again", true),
    (634, "All carriageways open again", true),
    (636, "Restrictions lifted, open to all traffic", true),
    (637, "Emergency lane closed", true),
    (701, "Roadworks", true),
    (702, "Major roadworks", true),
    (703, "Maintenance work", false),
    (704, "Resurfacing", true),
    (705, "Work on the central reservation", true),
    (706, "Road marking work", false),
    (707, "Bridge maintenance", true),
    (708, "Temporary traffic lights", true),
    (709, "Blasting", true),
    (710, "Roadworks, stationary traffic", false),
    (716, "Roadworks, risk of stationary traffic", false),
    (735, "Closed for roadworks", true),
    (736, "Roadworks, right lane closed", true),
    (737, "Roadworks, centre lane closed", true),
    (738, "Roadworks, left lane closed", true),
    (739, "Roadworks, hard shoulder closed", true),
    (740, "Roadworks, two lanes closed", true),
    (741, "Roadworks, three lanes closed", true),
    (742, "Roadworks, one lane with traffic in turns", true),
    (743, "Roadworks, down to one lane", true),
    (744, "Roadworks, down to two lanes", true),
    (745, "Roadworks, down to three lanes", true),
    (746, "Roadworks, contraflow", true),
    (747, "Roadworks, delays", false),
    (748, "Roadworks, delays expected", false),
    (749, "Roadworks, long delays", false),
    (800, "Roadworks cleared", true),
    (801, "Message cancelled", false),
    (803, "Construction work", true),
    (810, "Roadworks layout changed", true),
    (900, "Flooding expected", false),
    (901, "Obstruction on the road", false),
    (902, "Obstructions on the road, danger", false),
    (903, "Spillage on the road", false),
    (904, "Storm damage", false),
    (905, "Fallen trees", false),
    (906, "Fallen trees, danger", false),
    (907, "Flooding", true),
    (908, "Flooding, danger", true),
    (909, "Flash floods", false),
    (910, "Risk of flash floods", false),
    (911, "Avalanches", true),
    (912, "Avalanche risk", true),
    (913, "Rockfalls", true),
    (914, "Landslides", true),
    (916, "Poor road surface", true),
    (917, "Subsidence", true),
    (919, "Burst water main", false),
    (920, "Gas leak", false),
    (921, "Serious fire", false),
    (922, "Animals on the road", false),
    (923, "Animals on the road, danger", false),
    (924, "Clearance work", false),
    (1001, "Hazardous driving conditions", false),
    (1002, "Risk of aquaplaning", false),
    (1003, "Slippery road", true),
    (1004, "Mud on the road", true),
    (1005, "Leaves on the road", true),
    (1006, "Ice", true),
    (1007, "Risk of ice", true),
    (1008, "Black ice", true),
    (1009, "Freezing rain", false),
    (1010, "Wet and icy roads", true),
    (1011, "Slush", false),
    (1012, "Snow on the road", true),
    (1013, "Packed snow", true),
    (1014, "Fresh snow", true),
    (1015, "Deep snow", true),
    (1016, "Snowdrifts", true),
    (1018, "Slippery with snow", true),
    (1019, "Slippery with frost", false),
    (1020, "Blocked by snow", true),
    (1024, "Road surface better", false),
    (1025, "Message cancelled", false),
    (1201, "Tornadoes", false),
    (1202, "Hurricane-force winds", true),
    (1203, "Gales", true),
    (1204, "Storm-force winds", true),
    (1205, "Strong winds", true),
    (1206, "Moderate winds", true),
    (1301, "Dense fog", false),
    (1302, "Dense fog, visibility under 30 m", false),
    (1303, "Dense fog, visibility under 50 m", false),
    (1304, "Fog", false),
    (1305, "Fog, visibility under 100 m", false),
    (1306, "Fog", true),
    (1307, "Patchy fog", false),
    (1308, "Freezing fog", false),
    (1309, "Smoke", false),
    (1310, "Blowing dust", false),
    (1449, "Emergency exercise", false),
    (1450, "International sports event", true),
    (1451, "Match", false),
    (1452, "Tournament", true),
    (1459, "Football match", false),
    (1501, "Major event", true),
    (1502, "Sports event", false),
    (1503, "Show", false),
    (1504, "Festival", false),
    (1505, "Exhibition", true),
    (1506, "Fair", false),
    (1507, "Market", false),
    (1510, "Parade", false),
    (1601, "Delays", false),
    (1652, "Cancellations expected", false),
    (1653, "Long delays expected", false),
    (1654, "Very long delays expected", true),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_sorted() {
        assert!(EVENTS.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(event_text(101), Some("Stationary traffic"));
        assert_eq!(event_text(2047), None);
    }

    #[test]
    fn single_group() {
        let mut a = Assembler::default();
        // F=1, duration 3; diversion, negative, extent 2, event 101; location 12345.
        let y = 0x8000 | 0x4000 | 2 << 11 | 101;
        let m = a.push(0x08 | 3, y, 12345, false).unwrap();
        assert_eq!(m.events, [101]);
        assert_eq!((m.location, m.extent, m.negative, m.diversion), (Some(12345), 2, true, true));
        assert_eq!(m.duration_text(), Some("for at least 1 hour"));
        assert_eq!(m.describe(), "Stationary traffic.");
        // An encrypted service keeps the location hidden.
        assert_eq!(a.push(0x08 | 3, y, 12345, true).unwrap().location, None);
        // Tuning information and encryption administration are not messages.
        assert_eq!(a.push(0x10 | 4, y, 1, false), None);
        assert_eq!(a.push(0, y, 1, false), None);
    }

    /// Optional fields packed into `n` continuation groups (28 bits each).
    fn groups(fields: &[(u32, u32)], n: usize) -> Vec<(u16, u16)> {
        const SIZE: [u32; 16] = [3, 3, 5, 5, 5, 8, 8, 8, 8, 11, 16, 16, 16, 16, 0, 0];
        let mut bits: Vec<bool> = Vec::new();
        for &(label, v) in fields {
            bits.extend((0..4).rev().map(|i| label >> i & 1 == 1));
            bits.extend((0..SIZE[label as usize]).rev().map(|i| v >> i & 1 == 1));
        }
        bits.resize(28 * n, false);
        bits.chunks(28)
            .enumerate()
            .map(|(k, c)| {
                let v = c.iter().fold(0u32, |a, &b| a << 1 | b as u32);
                let gsi = (n - 1 - k) as u16;
                let sg = if k == 0 { 0x4000 } else { 0 };
                (sg | gsi << 12 | (v >> 16) as u16, v as u16)
            })
            .collect()
    }

    #[test]
    fn multi_group() {
        // Accident at 4321, extent 1; then duration 2, extend by 8, added event 101, speed limit
        // 60 km/h, a diversion through 1000 and 1001.
        let fields = [(0, 2), (1, 6), (9, 101), (3, 12), (1, 5), (10, 1000), (10, 1001)];
        let rest = groups(&fields, 4);
        let mut a = Assembler::default();
        assert_eq!(a.push(5, 0x8000 | 1 << 11 | 201, 4321, false), None);
        for g in &rest[..3] {
            assert_eq!(a.push(5, g.0, g.1, false), None);
        }
        let m = a.push(5, rest[3].0, rest[3].1, false).unwrap();
        assert_eq!(m.events, [201, 101]);
        assert_eq!((m.location, m.extent, m.duration, m.diversion), (Some(4321), 9, 2, true));
        assert_eq!(m.speed_limit_kmh, Some(60));
        assert_eq!(m.diversion_route, [1000, 1001]);
        assert_eq!(m.describe(), "Accident. Stationary traffic.");

        // A lost middle group drops the message; so does another continuity index.
        let mut a = Assembler::default();
        a.push(5, 0x8000 | 201, 4321, false);
        a.push(5, rest[0].0, rest[0].1, false);
        a.push(5, rest[2].0, rest[2].1, false);
        assert_eq!(a.push(5, rest[3].0, rest[3].1, false), None);
        let mut a = Assembler::default();
        a.push(5, 0x8000 | 201, 4321, false);
        assert_eq!(a.push(6, rest[0].0, rest[0].1, false), None);
    }

    #[test]
    fn quantifiers_supplementary_length_and_times() {
        // Queuing traffic at 20 km/h for 14 km, from 06:30 until mid-July; drive carefully, in the
        // left lane. A 5-bit quantifier on an event that takes none, and an 8-bit one on an event
        // that takes a 5-bit one, are ignored.
        let fields = [(4, 4), (2, 12), (7, 26), (8, 244), (6, 12), (6, 37), (9, 1), (4, 9), (9, 1601), (5, 3)];
        let rest = groups(&fields, 4);
        let mut a = Assembler::default();
        a.push(2, 0x8000 | 108, 77, false);
        let m = rest.iter().fold(None, |_, g| a.push(2, g.0, g.1, false)).unwrap();
        assert_eq!(m.events, [108, 1, 1601]);
        assert_eq!(m.quantifiers, [(0, 4)]);
        assert_eq!(m.describe(), "Queuing traffic (up to 20 km/h). Traffic problem. Delays. Drive carefully. In the left lane.");
        assert_eq!(m.length_text().as_deref(), Some("for 14 km"));
        assert_eq!((time_text(m.start.unwrap()), time_text(m.stop.unwrap())), ("06:30".into(), "mid-July".into()));
        assert_eq!([time_text(97), time_text(122), time_text(212), time_text(255)], ["01:00", "tomorrow at 02:00", "day 12 of the month", "end of December"]);
        assert_eq!(quantifier_text(1601, 3).as_deref(), Some("up to 15 minutes"));
        assert_eq!(quantifier_text(201, 0).as_deref(), Some("36"));
        assert_eq!(quantifier_text(101, 3), None);
        let l = |l| TmcMessage { length: Some(l), ..Default::default() }.length_text().unwrap();
        assert_eq!([l(0), l(10), l(15), l(31)], ["for more than 100 km", "for 10 km", "for 20 km", "for 100 km"]);
    }

    #[test]
    fn unknown_event_and_longer_lasting_duration() {
        let m = TmcMessage { events: vec![701, 2000], duration: 3, ..Default::default() };
        assert_eq!(m.describe(), "Roadworks. Event 2000.");
        assert_eq!(m.duration_text(), Some("until tomorrow evening"));
    }
}
