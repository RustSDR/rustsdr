//! Drone Remote ID broadcast messages (ASTM F3411-19/-22a, ASD-STAN EN 4709-002), protocol
//! versions 0–2: parser, encoder, and the Bluetooth / Wi-Fi framings that carry them. Values are
//! scaled to SI units (degrees, metres, m/s, seconds). Written from public descriptions of the
//! standards only; see docs/specs/remoteid.md.
//!
//! Every message is 25 bytes: a header byte (message type in the high nibble, protocol version
//! in the low nibble) and 24 bytes of content, all little-endian. A Message Pack carries up to
//! nine of them.

pub mod dji;

use serde_json::{Map, Value, json};

/// Bluetooth SIG 16-bit UUID "ASTM Remote ID" (Assigned Numbers, SDO UUIDs), carried in a
/// Service Data AD structure (type 0x16).
pub const BLE_UUID: u16 = 0xFFFA;
/// The application code after the UUID (Open Drone ID draft specification).
pub const APP_CODE: u8 = 0x0D;
/// IEEE CID FA-0B-BC (registered to CEN): the vendor-specific element of Remote ID Wi-Fi beacons.
pub const WIFI_OUI: [u8; 3] = [0xFA, 0x0B, 0xBC];
/// shortcut: unverified identifier — vendor type after the CID in beacons, from general knowledge of F3411.
pub const WIFI_OUI_TYPE: u8 = 0x0D;
/// Wi-Fi Aware (NAN) service ID: the first 6 bytes of SHA-256 of the service name
/// "org.opendroneid.remoteid".
/// Name and hash as in the Open Drone ID draft specification.
pub const NAN_SERVICE_ID: [u8; 6] = [0x88, 0x69, 0x19, 0x9D, 0x92, 0x09];

pub const MESSAGE_LEN: usize = 25;
/// Highest protocol version understood (2 = F3411-22a; 0 = F3411-19, 1 = EN 4709-002 P1).
pub const MAX_VERSION: u8 = 2;
/// Seconds from the Unix epoch to 2019-01-01 00:00:00 UTC, the epoch of Remote ID timestamps.
pub const EPOCH_2019: u64 = 1_546_300_800;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Location {
    /// 0 undeclared, 1 ground, 2 airborne, 3 emergency, 4 Remote ID system failure.
    pub status: u8,
    /// Height is above ground level (else above the take-off point).
    pub height_agl: bool,
    pub track_deg: Option<f64>,
    pub speed_mps: Option<f64>,
    pub vspeed_mps: Option<f64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub alt_baro_m: Option<f64>,
    pub alt_geo_m: Option<f64>,
    pub height_m: Option<f64>,
    /// Accuracy codes (0 = unknown): horizontal, vertical, barometric altitude, speed.
    pub h_acc: u8,
    pub v_acc: u8,
    pub baro_acc: u8,
    pub speed_acc: u8,
    /// Seconds after the full hour (UTC), 0.1 s resolution.
    pub time_s: Option<f64>,
    /// Timestamp accuracy code: tenths of a second (0 = unknown).
    pub time_acc: u8,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct System {
    /// Operator location: 0 take-off point, 1 live (GNSS), 2 fixed.
    pub op_location: u8,
    /// Classification region: 0 undeclared, 1 EU.
    pub class_type: u8,
    pub op_lat: Option<f64>,
    pub op_lon: Option<f64>,
    pub area_count: u16,
    pub area_radius_m: f64,
    pub area_ceiling_m: Option<f64>,
    pub area_floor_m: Option<f64>,
    /// EU category (0 undeclared, 1 open, 2 specific, 3 certified) and class (n = C(n−1)).
    pub category: u8,
    pub class: u8,
    pub op_alt_m: Option<f64>,
    /// Seconds since 2019-01-01 UTC.
    pub timestamp: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    BasicId {
        id_type: u8,
        ua_type: u8,
        id: String,
    },
    Location(Location),
    /// One page of an authentication message. Page 0 also carries the last page index, the
    /// total data length and a timestamp (seconds since 2019-01-01).
    Auth {
        auth_type: u8,
        page: u8,
        last_page: Option<u8>,
        length: Option<u8>,
        timestamp: Option<u32>,
        data: Vec<u8>,
    },
    SelfId {
        desc_type: u8,
        text: String,
    },
    System(System),
    OperatorId {
        id_type: u8,
        id: String,
    },
    Pack(Vec<Message>),
}

fn i32_at(b: &[u8], i: usize) -> i32 {
    i32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}
fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}
/// Latitude/longitude in 1e-7 degrees; 0 means unknown.
fn deg(raw: i32, max: f64) -> Option<f64> {
    let d = raw as f64 / 1e7;
    (raw != 0 && d.abs() <= max).then_some(d)
}
/// Altitudes: 0.5 m steps from −1000 m; the raw value 0 (−1000 m) means unknown.
fn alt(raw: u16) -> Option<f64> {
    (raw != 0).then_some(raw as f64 * 0.5 - 1000.0)
}
/// Printable ASCII up to the first NUL, without trailing spaces.
fn text(b: &[u8]) -> String {
    b.iter()
        .take_while(|&&c| c != 0)
        .map(|&c| {
            if (0x20..0x7F).contains(&c) {
                c as char
            } else {
                '?'
            }
        })
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// Parses one message (25 bytes, or a Message Pack of any length). Unknown types and protocol
/// versions above [`MAX_VERSION`] give `None`.
pub fn decode(b: &[u8]) -> Option<Message> {
    let (ty, ver) = (*b.first()? >> 4, b[0] & 0x0F);
    if ver > MAX_VERSION {
        return None;
    }
    if ty == 0xF {
        let (size, n) = (*b.get(1)? as usize, *b.get(2)? as usize);
        if size != MESSAGE_LEN || n > 9 || b.len() < 3 + n * size {
            return None;
        }
        let msgs = b[3..3 + n * size].chunks(size).filter_map(decode);
        return Some(Message::Pack(
            msgs.filter(|m| !matches!(m, Message::Pack(_))).collect(),
        ));
    }
    if b.len() < MESSAGE_LEN {
        return None;
    }
    Some(match ty {
        0 => Message::BasicId {
            id_type: b[1] >> 4,
            ua_type: b[1] & 0x0F,
            id: text(&b[2..22]),
        },
        1 => {
            let speed = match (b[1] & 1, b[3]) {
                (1, 255) => None,
                (0, v) => Some(v as f64 * 0.25),
                (_, v) => Some(v as f64 * 0.75 + 255.0 * 0.25),
            };
            let dir = b[2] as u16 + if b[1] & 2 != 0 { 180 } else { 0 };
            let ts = u16_at(b, 21);
            Message::Location(Location {
                status: b[1] >> 4,
                height_agl: b[1] & 4 != 0,
                track_deg: (dir < 360).then_some(dir as f64),
                speed_mps: speed,
                vspeed_mps: Some(b[4] as i8 as f64 * 0.5).filter(|v| v.abs() < 63.0),
                lat: deg(i32_at(b, 5), 90.0),
                lon: deg(i32_at(b, 9), 180.0),
                alt_baro_m: alt(u16_at(b, 13)),
                alt_geo_m: alt(u16_at(b, 15)),
                height_m: alt(u16_at(b, 17)),
                v_acc: b[19] >> 4,
                h_acc: b[19] & 0x0F,
                baro_acc: b[20] >> 4,
                speed_acc: b[20] & 0x0F,
                time_s: (ts <= 36_000).then_some(ts as f64 / 10.0),
                time_acc: b[23] & 0x0F,
            })
        }
        2 => {
            let page = b[1] & 0x0F;
            let first = page == 0;
            Message::Auth {
                auth_type: b[1] >> 4,
                page,
                last_page: first.then_some(b[2]),
                length: first.then_some(b[3]),
                timestamp: first.then(|| u32_at(b, 4)),
                data: b[if first { 8 } else { 2 }..MESSAGE_LEN].to_vec(),
            }
        }
        3 => Message::SelfId {
            desc_type: b[1],
            text: text(&b[2..25]),
        },
        4 => Message::System(System {
            op_location: b[1] & 3,
            class_type: (b[1] >> 2) & 7,
            op_lat: deg(i32_at(b, 2), 90.0),
            op_lon: deg(i32_at(b, 6), 180.0),
            area_count: u16_at(b, 10),
            area_radius_m: b[12] as f64 * 10.0,
            area_ceiling_m: alt(u16_at(b, 13)),
            area_floor_m: alt(u16_at(b, 15)),
            category: b[17] >> 4,
            class: b[17] & 0x0F,
            op_alt_m: alt(u16_at(b, 18)),
            timestamp: Some(u32_at(b, 20)).filter(|&t| t != 0),
        }),
        5 => Message::OperatorId {
            id_type: b[1],
            id: text(&b[2..22]),
        },
        _ => return None,
    })
}

// ---------- Encoder ----------

fn put_text(out: &mut [u8], s: &str) {
    for (o, c) in out.iter_mut().zip(s.bytes()) {
        *o = c;
    }
}
fn enc_deg(v: Option<f64>) -> [u8; 4] {
    (v.map_or(0.0, |d| (d * 1e7).round()) as i32).to_le_bytes()
}
fn enc_alt(v: Option<f64>) -> [u8; 2] {
    (v.map_or(0.0, |m| ((m + 1000.0) / 0.5).round().clamp(1.0, 65535.0)) as u16).to_le_bytes()
}

/// The message as sent (25 bytes, or 3 + 25·n for a pack), with protocol version `ver`.
pub fn encode(ver: u8, m: &Message) -> Vec<u8> {
    let mut b = vec![0u8; MESSAGE_LEN];
    let ty = match m {
        Message::BasicId {
            id_type,
            ua_type,
            id,
        } => {
            b[1] = id_type << 4 | (ua_type & 0x0F);
            put_text(&mut b[2..22], id);
            0
        }
        Message::Location(l) => {
            let dir = l
                .track_deg
                .map_or(361, |d| d.rem_euclid(360.0).round() as u16 % 360);
            let (mult, spd) = match l.speed_mps {
                None => (1, 255),
                Some(s) if s <= 63.75 => (0, (s / 0.25).round() as u8),
                Some(s) => (1, ((s - 63.75) / 0.75).round().min(254.0) as u8),
            };
            b[1] = l.status << 4 | (l.height_agl as u8) << 2 | ((dir >= 180) as u8) << 1 | mult;
            b[2] = (dir % 180 + if dir == 361 { 180 } else { 0 }) as u8;
            b[3] = spd;
            b[4] = l
                .vspeed_mps
                .map_or(126, |v| (v / 0.5).round().clamp(-124.0, 124.0) as i8)
                as u8;
            b[5..9].copy_from_slice(&enc_deg(l.lat));
            b[9..13].copy_from_slice(&enc_deg(l.lon));
            b[13..15].copy_from_slice(&enc_alt(l.alt_baro_m));
            b[15..17].copy_from_slice(&enc_alt(l.alt_geo_m));
            b[17..19].copy_from_slice(&enc_alt(l.height_m));
            b[19] = l.v_acc << 4 | (l.h_acc & 0x0F);
            b[20] = l.baro_acc << 4 | (l.speed_acc & 0x0F);
            let ts = l.time_s.map_or(0xFFFF, |t| (t * 10.0).round() as u16);
            b[21..23].copy_from_slice(&ts.to_le_bytes());
            b[23] = l.time_acc & 0x0F;
            1
        }
        Message::Auth {
            auth_type,
            page,
            last_page,
            length,
            timestamp,
            data,
        } => {
            b[1] = auth_type << 4 | (page & 0x0F);
            let at = if *page == 0 {
                b[2] = last_page.unwrap_or(0);
                b[3] = length.unwrap_or(0);
                b[4..8].copy_from_slice(&timestamp.unwrap_or(0).to_le_bytes());
                8
            } else {
                2
            };
            for (o, d) in b[at..].iter_mut().zip(data) {
                *o = *d;
            }
            2
        }
        Message::SelfId { desc_type, text } => {
            b[1] = *desc_type;
            put_text(&mut b[2..25], text);
            3
        }
        Message::System(s) => {
            b[1] = (s.class_type & 7) << 2 | (s.op_location & 3);
            b[2..6].copy_from_slice(&enc_deg(s.op_lat));
            b[6..10].copy_from_slice(&enc_deg(s.op_lon));
            b[10..12].copy_from_slice(&s.area_count.to_le_bytes());
            b[12] = (s.area_radius_m / 10.0).round().min(255.0) as u8;
            b[13..15].copy_from_slice(&enc_alt(s.area_ceiling_m));
            b[15..17].copy_from_slice(&enc_alt(s.area_floor_m));
            b[17] = s.category << 4 | (s.class & 0x0F);
            b[18..20].copy_from_slice(&enc_alt(s.op_alt_m));
            b[20..24].copy_from_slice(&s.timestamp.unwrap_or(0).to_le_bytes());
            4
        }
        Message::OperatorId { id_type, id } => {
            b[1] = *id_type;
            put_text(&mut b[2..22], id);
            5
        }
        Message::Pack(list) => {
            let mut p = vec![0xF0 | ver, MESSAGE_LEN as u8, list.len().min(9) as u8];
            for m in list.iter().take(9) {
                p.extend(encode(ver, m));
            }
            return p;
        }
    };
    b[0] = ty << 4 | ver;
    b
}

// ---------- Framings ----------

/// Messages in Bluetooth service data for UUID 0xFFFA (the bytes after the UUID): application
/// code, message counter, then one message (legacy adverts) or a Message Pack (extended adverts).
pub fn from_ble_service_data(d: &[u8]) -> Option<Vec<Message>> {
    match d {
        [APP_CODE, _counter, msg @ ..] => decode(msg).map(flatten),
        _ => None,
    }
}

/// The whole Service Data AD structure (length, 0x16, UUID, app code, counter, message) for
/// one encoded message or pack.
pub fn ble_ad(counter: u8, msg: &[u8]) -> Vec<u8> {
    let mut ad = vec![(5 + msg.len()) as u8, 0x16];
    ad.extend(BLE_UUID.to_le_bytes());
    ad.extend([APP_CODE, counter]);
    ad.extend(msg);
    ad
}

/// Messages in an 802.11 vendor-specific element body (after element id and length):
/// CID FA-0B-BC, type, message counter, Message Pack.
pub fn from_wifi_vendor_ie(body: &[u8]) -> Option<Vec<Message>> {
    match body {
        [a, b, c, WIFI_OUI_TYPE, _counter, msg @ ..] if [*a, *b, *c] == WIFI_OUI => {
            decode(msg).map(flatten)
        }
        _ => None,
    }
}

/// Messages in the service info of a NAN Service Descriptor Attribute: counter, Message Pack.
pub fn from_nan_service_info(info: &[u8]) -> Option<Vec<Message>> {
    decode(info.get(1..)?).map(flatten)
}

/// The messages of a pack, or the message itself.
pub fn flatten(m: Message) -> Vec<Message> {
    match m {
        Message::Pack(v) => v,
        m => vec![m],
    }
}

// ---------- Event payload ----------

pub fn id_type_name(t: u8) -> &'static str {
    [
        "none",
        "serial number",
        "registration",
        "UTM UUID",
        "session ID",
    ]
    .get(t as usize)
    .copied()
    .unwrap_or("reserved")
}

pub fn ua_type_name(t: u8) -> &'static str {
    [
        "not declared",
        "aeroplane",
        "helicopter or multirotor",
        "gyroplane",
        "hybrid lift (VTOL)",
        "ornithopter",
        "glider",
        "kite",
        "free balloon",
        "captive balloon",
        "airship",
        "parachute",
        "rocket",
        "tethered aircraft",
        "ground obstacle",
        "other",
    ][t as usize & 0x0F]
}

pub fn status_name(s: u8) -> &'static str {
    [
        "undeclared",
        "on the ground",
        "airborne",
        "emergency",
        "Remote ID failure",
    ]
    .get(s as usize)
    .copied()
    .unwrap_or("reserved")
}

fn auth_type_name(t: u8) -> &'static str {
    match t {
        0 => "none",
        1 => "UAS ID signature",
        2 => "operator ID signature",
        3 => "message set signature",
        4 => "network Remote ID",
        5 => "specific method",
        0xA..=0xF => "private",
        _ => "reserved",
    }
}

/// An emergency, in a drone's merged `remote_id` fields: operational status 3 (Location) or a
/// Self-ID whose description type is "emergency".
pub fn is_emergency(f: &Map<String, Value>) -> bool {
    f.get("status").and_then(Value::as_str) == Some(status_name(3))
        || f.get("self_id_type").and_then(Value::as_str) == Some("emergency")
}

/// A test or simulated broadcast, in a drone's merged `remote_id` fields. F3411 and EN 4709-002
/// carry no test bit, so this is what a transmitter says about itself: a word in the Self-ID
/// description, the UAS ID or the operator ID that starts with "test" or "simul".
pub fn is_test(f: &Map<String, Value>) -> bool {
    ["self_id", "id", "operator_id"]
        .iter()
        .filter_map(|k| f.get(*k).and_then(Value::as_str))
        .flat_map(|s| s.split(|c: char| !c.is_ascii_alphanumeric()))
        .map(str::to_ascii_lowercase)
        .any(|w| w.starts_with("test") || w.starts_with("simul"))
}

/// Upper bound in metres of an accuracy code (horizontal, vertical) or m/s (speed).
fn acc(code: u8, table: &[f64]) -> Option<f64> {
    table.get(code as usize).copied().filter(|v| *v > 0.0)
}
const H_ACC: [f64; 13] = [
    0.0, 18_520.0, 7_408.0, 3_704.0, 1_852.0, 926.0, 555.6, 185.2, 92.6, 30.0, 10.0, 3.0, 1.0,
];
const V_ACC: [f64; 7] = [0.0, 150.0, 45.0, 25.0, 10.0, 3.0, 1.0];
const SPEED_ACC: [f64; 5] = [0.0, 10.0, 3.0, 1.0, 0.3];

/// (lat, lon) on a grid of about 1 km.
pub fn round_1km(lat: f64, lon: f64) -> (f64, f64) {
    let km_lat = 111.32;
    let la = (lat * km_lat).round() / km_lat;
    let km_lon = km_lat * la.to_radians().cos().max(0.01);
    (la, (lon * km_lon).round() / km_lon)
}

/// Rounds the operator's position (and a DJI take-off point) in a `remote_id` payload to about
/// 1 km and drops the operator's height: what leaves the app (assistants, command-line output)
/// unless the user asked for exact positions.
pub fn coarse_operator(p: &mut Value) {
    for k in ["operator", "home"] {
        let (a, b) = (format!("{k}_lat"), format!("{k}_lon"));
        if let (Some(la), Some(lo)) = (p[&a].as_f64(), p[&b].as_f64()) {
            let (la, lo) = round_1km(la, lo);
            (p[&a], p[&b]) = (json!(la), json!(lo));
        }
    }
    if let Some(m) = p.as_object_mut() {
        m.remove("operator_alt_m");
    }
}

/// The `remote_id` event payload for messages heard in one frame: flat fields in SI units
/// (`id`, `lat`, `lon`, `height_m`, `speed_mps`, `track_deg`, `operator_lat`, …) and `messages`,
/// the names of the message types. The caller adds `source`, `device` and `rssi_dbm`.
pub fn to_json(msgs: &[Message]) -> Value {
    let mut p = Map::new();
    let mut names = Vec::new();
    fn put(p: &mut Map<String, Value>, k: &str, v: Option<f64>) {
        if let Some(v) = v {
            p.insert(k.into(), json!(v));
        }
    }
    for m in msgs {
        match m {
            Message::BasicId {
                id_type,
                ua_type,
                id,
            } => {
                names.push("basic_id");
                // A serial number wins over a session ID or registration sent in the same pack.
                if p.get("id_type").and_then(Value::as_str) != Some("serial number") {
                    p.insert("id".into(), json!(id));
                    p.insert("id_type".into(), json!(id_type_name(*id_type)));
                }
                p.insert("ua_type".into(), json!(ua_type_name(*ua_type)));
            }
            Message::Location(l) => {
                names.push("location");
                p.insert("status".into(), json!(status_name(l.status)));
                p.insert(
                    "height_ref".into(),
                    json!(if l.height_agl { "ground" } else { "take-off" }),
                );
                for (k, v) in [
                    ("lat", l.lat),
                    ("lon", l.lon),
                    ("alt_geo_m", l.alt_geo_m),
                    ("alt_baro_m", l.alt_baro_m),
                    ("height_m", l.height_m),
                    ("speed_mps", l.speed_mps),
                    ("vspeed_mps", l.vspeed_mps),
                    ("track_deg", l.track_deg),
                    ("time_s", l.time_s),
                    ("h_accuracy_m", acc(l.h_acc, &H_ACC)),
                    ("v_accuracy_m", acc(l.v_acc, &V_ACC)),
                    ("baro_accuracy_m", acc(l.baro_acc, &V_ACC)),
                    ("speed_accuracy_mps", acc(l.speed_acc, &SPEED_ACC)),
                ] {
                    put(&mut p, k, v);
                }
            }
            Message::Auth {
                auth_type,
                page,
                last_page,
                length,
                timestamp,
                data,
            } => {
                names.push("auth");
                let mut a = json!({
                    "type": auth_type_name(*auth_type),
                    "page": page,
                    "data_hex": data.iter().map(|x| format!("{x:02X}")).collect::<String>(),
                });
                if let (Some(l), Some(n), Some(t)) = (last_page, length, timestamp) {
                    a["last_page"] = json!(l);
                    a["length"] = json!(n);
                    a["time_unix"] = json!(EPOCH_2019 + *t as u64);
                }
                p.insert("auth".into(), a);
            }
            Message::SelfId { desc_type, text } => {
                names.push("self_id");
                p.insert("self_id".into(), json!(text));
                let t = match desc_type {
                    0 => "text",
                    1 => "emergency",
                    2 => "extended status",
                    201.. => "private",
                    _ => "reserved",
                };
                p.insert("self_id_type".into(), json!(t));
            }
            Message::System(s) => {
                names.push("system");
                put(&mut p, "operator_lat", s.op_lat);
                put(&mut p, "operator_lon", s.op_lon);
                put(&mut p, "operator_alt_m", s.op_alt_m);
                let where_ = ["take-off point", "live", "fixed"].get(s.op_location as usize);
                p.insert(
                    "operator_location".into(),
                    json!(where_.copied().unwrap_or("reserved")),
                );
                if s.area_count > 1 || s.area_radius_m > 0.0 {
                    p.insert("area_count".into(), json!(s.area_count));
                    p.insert("area_radius_m".into(), json!(s.area_radius_m));
                    put(&mut p, "area_ceiling_m", s.area_ceiling_m);
                    put(&mut p, "area_floor_m", s.area_floor_m);
                }
                if s.class_type == 1 {
                    let cat =
                        ["undeclared", "open", "specific", "certified"].get(s.category as usize);
                    p.insert("category".into(), json!(cat.copied().unwrap_or("reserved")));
                    let class = match s.class {
                        0 => "undeclared".to_string(),
                        c @ 1..=7 => format!("C{}", c - 1),
                        _ => "reserved".into(),
                    };
                    p.insert("class".into(), json!(class));
                }
                if let Some(t) = s.timestamp {
                    p.insert("system_time_unix".into(), json!(EPOCH_2019 + t as u64));
                }
            }
            Message::OperatorId { id, .. } => {
                names.push("operator_id");
                p.insert("operator_id".into(), json!(id));
            }
            Message::Pack(_) => {}
        }
    }
    p.insert("messages".into(), json!(names));
    Value::Object(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operator_position_leaves_rounded() {
        let mut p = json!({ "lat": 55.70123, "operator_lat": 55.6789, "operator_lon": 12.5432, "operator_alt_m": 12.0, "home_lat": 55.6789, "home_lon": 12.5432 });
        coarse_operator(&mut p);
        assert_eq!((&p["home_lat"], &p["home_lon"]), (&p["operator_lat"], &p["operator_lon"]));
        let (la, lo) = (p["operator_lat"].as_f64().unwrap(), p["operator_lon"].as_f64().unwrap());
        assert!((la - 55.6789).abs() < 0.0046 && (lo - 12.5432).abs() < 0.0081, "within ~0.5 km");
        assert!(la != 55.6789 && lo != 12.5432 && p["operator_alt_m"].is_null());
        assert_eq!(p["lat"], 55.70123, "the drone itself stays exact");
    }

    fn loc() -> Location {
        Location {
            status: 2,
            height_agl: false,
            track_deg: Some(270.0),
            speed_mps: Some(12.5),
            vspeed_mps: Some(-1.5),
            lat: Some(55.676_098_1),
            lon: Some(12.568_337_2),
            alt_baro_m: Some(102.5),
            alt_geo_m: Some(120.0),
            height_m: Some(80.5),
            h_acc: 10,
            v_acc: 4,
            baro_acc: 3,
            speed_acc: 2,
            time_s: Some(1234.5),
            time_acc: 2,
        }
    }

    fn sys() -> System {
        System {
            op_location: 1,
            class_type: 1,
            op_lat: Some(55.67),
            op_lon: Some(12.56),
            area_count: 1,
            area_radius_m: 0.0,
            area_ceiling_m: None,
            area_floor_m: None,
            category: 1,
            class: 2,
            op_alt_m: Some(15.0),
            timestamp: Some(200_000_000),
        }
    }

    /// A Location message built byte by byte from the field table in docs/specs/remoteid.md.
    #[test]
    fn location_bytes_by_hand() {
        let mut b = [0u8; 25];
        b[0] = 0x12; // type 1, version 2
        b[1] = 0x20 | 0x04 | 0x02 | 0x01; // airborne, AGL, east-west bit, ×0.75 speed
        b[2] = 10; // 190°
        b[3] = 20; // 20 × 0.75 + 63.75 = 78.75 m/s
        b[4] = (-6i8) as u8; // −3 m/s
        b[5..9].copy_from_slice(&(-337_000_000i32).to_le_bytes());
        b[9..13].copy_from_slice(&1_510_000_000i32.to_le_bytes());
        b[13..15].copy_from_slice(&2200u16.to_le_bytes()); // 100 m
        b[17..19].copy_from_slice(&2001u16.to_le_bytes()); // 0.5 m
        b[19] = 0x3B; // vertical code 3 (25 m), horizontal code 11 (3 m)
        b[21..23].copy_from_slice(&36_000u16.to_le_bytes());
        let Some(Message::Location(l)) = decode(&b) else {
            panic!()
        };
        assert_eq!((l.status, l.height_agl), (2, true));
        assert_eq!(l.track_deg, Some(190.0));
        assert_eq!(l.speed_mps, Some(78.75));
        assert_eq!(l.vspeed_mps, Some(-3.0));
        assert!((l.lat.unwrap() + 33.7).abs() < 1e-9 && (l.lon.unwrap() - 151.0).abs() < 1e-9);
        assert_eq!(
            (l.alt_baro_m, l.alt_geo_m, l.height_m),
            (Some(100.0), None, Some(0.5))
        );
        assert_eq!(l.time_s, Some(3600.0));
        let p = to_json(&[Message::Location(l)]);
        assert_eq!(
            (p["h_accuracy_m"].as_f64(), p["v_accuracy_m"].as_f64()),
            (Some(3.0), Some(25.0))
        );
    }

    #[test]
    fn unknown_values_stay_unknown() {
        let l = Location {
            track_deg: None,
            speed_mps: None,
            vspeed_mps: None,
            lat: None,
            lon: None,
            time_s: None,
            ..loc()
        };
        let b = encode(2, &Message::Location(l.clone()));
        assert_eq!((b[2], b[3], b[4], b[1] & 3), (181, 255, 126, 3));
        assert_eq!(decode(&b), Some(Message::Location(l)));
    }

    #[test]
    fn every_type_round_trips_in_a_pack() {
        let msgs = vec![
            Message::BasicId {
                id_type: 1,
                ua_type: 2,
                id: "1596F1234567890ABCDE".into(),
            },
            Message::Location(loc()),
            Message::Auth {
                auth_type: 1,
                page: 0,
                last_page: Some(1),
                length: Some(30),
                timestamp: Some(123_456),
                data: (1..=17).collect(),
            },
            Message::Auth {
                auth_type: 1,
                page: 1,
                last_page: None,
                length: None,
                timestamp: None,
                data: (18..=40).collect(),
            },
            Message::SelfId {
                desc_type: 0,
                text: "Survey flight".into(),
            },
            Message::System(sys()),
            Message::OperatorId {
                id_type: 0,
                id: "DNK87astrdge12k8".into(),
            },
        ];
        for ver in 0..=2 {
            let b = encode(ver, &Message::Pack(msgs.clone()));
            assert_eq!(b.len(), 3 + 7 * 25);
            assert_eq!(
                decode(&b),
                Some(Message::Pack(msgs.clone())),
                "version {ver}"
            );
            for m in &msgs {
                assert_eq!(decode(&encode(ver, m)).as_ref(), Some(m));
            }
        }
        assert_eq!(
            decode(&encode(3, &msgs[0])),
            None,
            "version 3 is not understood"
        );
        let p = to_json(&msgs);
        assert_eq!(p["id"], "1596F1234567890ABCDE");
        assert_eq!(
            (p["id_type"].as_str(), p["ua_type"].as_str()),
            (Some("serial number"), Some("helicopter or multirotor"))
        );
        assert_eq!(
            (p["class"].as_str(), p["category"].as_str()),
            (Some("C1"), Some("open"))
        );
        assert_eq!(p["operator_id"], "DNK87astrdge12k8");
        assert_eq!(p["system_time_unix"], EPOCH_2019 + 200_000_000);
        assert_eq!(p["auth"]["page"], 1);
        assert_eq!(p["speed_mps"], 12.5);
        assert_eq!(p["messages"].as_array().unwrap().len(), 7);
    }

    #[test]
    fn test_and_emergency_flags() {
        let flags = |msgs: &[Message]| {
            let p = to_json(msgs);
            let f = p.as_object().unwrap();
            (is_test(f), is_emergency(f))
        };
        let self_id = |desc_type, text: &str| Message::SelfId { desc_type, text: text.into() };
        let basic = |id: &str| Message::BasicId { id_type: 1, ua_type: 2, id: id.into() };
        assert_eq!(flags(&[Message::Location(loc()), basic("1596F1234567890ABCDE")]), (false, false));
        assert_eq!(flags(&[Message::Location(Location { status: 3, ..loc() })]), (false, true));
        assert_eq!(flags(&[self_id(1, "Lost link")]), (false, true));
        assert_eq!(flags(&[self_id(0, "Range TEST flight")]), (true, false));
        assert_eq!(flags(&[self_id(0, "simulated")]), (true, false));
        assert_eq!(flags(&[basic("TEST-0001")]), (true, false));
        // Only whole words count: "TEST" inside a serial number is not a test flag.
        assert_eq!(flags(&[basic("1596FTEST567"), self_id(0, "Contest practice")]), (false, false));
        // Status 4 is a Remote ID failure, not an emergency.
        assert_eq!(flags(&[Message::Location(Location { status: 4, ..loc() })]), (false, false));
    }

    #[test]
    fn framings() {
        let basic = encode(
            2,
            &Message::BasicId {
                id_type: 1,
                ua_type: 2,
                id: "SN1".into(),
            },
        );
        let ad = ble_ad(7, &basic);
        assert_eq!(
            (ad.len(), &ad[..6]),
            (31, &[30, 0x16, 0xFA, 0xFF, 0x0D, 7][..])
        );
        let m = from_ble_service_data(&ad[4..]).unwrap();
        assert!(matches!(&m[..], [Message::BasicId { id, .. }] if id == "SN1"));
        assert_eq!(from_ble_service_data(&[0x0C, 0, 0]), None);

        let pack = encode(
            2,
            &Message::Pack(vec![Message::Location(loc()), Message::System(sys())]),
        );
        let mut ie = vec![0xFA, 0x0B, 0xBC, 0x0D, 3];
        ie.extend(&pack);
        assert_eq!(from_wifi_vendor_ie(&ie).map(|v| v.len()), Some(2));
        ie[0] = 0x00;
        assert_eq!(from_wifi_vendor_ie(&ie), None);
        let mut info = vec![9];
        info.extend(&pack);
        assert_eq!(from_nan_service_info(&info).map(|v| v.len()), Some(2));
        // A truncated pack is refused.
        assert_eq!(decode(&pack[..40]), None);
    }
}
