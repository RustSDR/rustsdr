//! RDS-TMC traffic messages (ISO 14819-1 ALERT-C, usually in group 8A): single-group messages and
//! multi-group messages of up to five groups with their optional fields (duration, control codes,
//! speed limit, added events, detailed diversion route). The group layout and the multi-group
//! assembly follow redsea (`src/tmc/tmc.cc`, `src/tmc/message.cc`; ISC/MIT, © Oona Räisänen).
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
}

impl TmcMessage {
    /// The events as sentences, e.g. "Accident. Stationary traffic." (unknown codes by number).
    pub fn describe(&self) -> String {
        self.events
            .iter()
            .map(|&e| match event_text(e) {
                Some(t) => format!("{t}."),
                None => format!("Event {e}."),
            })
            .collect::<Vec<_>>()
            .join(" ")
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
                (3, s) => m.speed_limit_kmh = Some(s as u16 * 5),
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
    fn unknown_event_and_longer_lasting_duration() {
        let m = TmcMessage { events: vec![701, 2000], duration: 3, ..Default::default() };
        assert_eq!(m.describe(), "Roadworks. Event 2000.");
        assert_eq!(m.duration_text(), Some("until tomorrow evening"));
    }
}
