//! DJI DroneID: the flight record DJI drones of the OcuSync 2 generation broadcast in a burst of
//! their own on 2.4 and 5.8 GHz (not ASTM Remote ID). Parser and encoder of the 91-byte record.
//!
//! Layout and CRC ported from RUB-SysSec/DroneSecurity `src/droneid_packet.py` (AGPL-3.0,
//! © Ruhr University Bochum, the NDSS 2023 paper "Drone Security and the Mysterious Case of
//! DJI's DroneID"), cross-checked with proto17/dji_droneid `create_frame_bytes.m` and
//! `calculate_crc.m` (MIT). Coordinates are radians × 10⁷.
//!
//! The serial number is personal data: [`Frame::serial`] is only for hashing into a label, and
//! [`to_json`] takes that label instead.

use serde_json::{Map, Value, json};

/// Record length with its CRC: length byte, 88 bytes, CRC-16.
pub const LEN: usize = 91;
/// The CRC (reflected CCITT polynomial 0x1021) starts from this value.
const CRC_INIT: u16 = 0x3692;
/// Radians × 10⁷ per degree.
const COORD: f64 = 1e7 / 57.295_779_513_082_32;
/// shortcut: DroneSecurity reads heights in feet, RemoteIDReceiver's Wi-Fi parser in decimetres;
/// feet follow the port source until a drone with a known height is recorded.
const M_PER_UNIT: f64 = 1.0 / 3.281;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Frame {
    pub version: u8,
    pub seq: u16,
    pub state: u16,
    /// Never shown or kept: only hashed into a label.
    pub serial: Vec<u8>,
    pub lat: f64,
    pub lon: f64,
    pub altitude_m: f64,
    pub height_m: f64,
    /// Velocities as sent (units not published).
    pub v_north: i16,
    pub v_east: i16,
    pub v_up: i16,
    /// Yaw in hundredths of a degree.
    pub yaw: i16,
    /// The phone app's GPS time, ms since 1970.
    pub app_time_ms: u64,
    pub app_lat: f64,
    pub app_lon: f64,
    pub home_lat: f64,
    pub home_lon: f64,
    pub product: u8,
    pub uuid: Vec<u8>,
}

/// CRC-16 of the record (reflected 0x1021, start 0x3692).
pub fn crc(b: &[u8]) -> u16 {
    b.iter().fold(CRC_INIT, |mut c, &x| {
        c ^= x as u16;
        for _ in 0..8 {
            c = if c & 1 == 1 { c >> 1 ^ 0x8408 } else { c >> 1 };
        }
        c
    })
}

fn i16_at(b: &[u8], i: usize) -> i16 {
    i16::from_le_bytes([b[i], b[i + 1]])
}
fn i32_at(b: &[u8], i: usize) -> f64 {
    i32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as f64 / COORD
}

/// A record whose CRC holds; None for a short record or a failed check.
pub fn decode(b: &[u8]) -> Option<Frame> {
    if b.len() < LEN || u16::from_le_bytes([b[LEN - 2], b[LEN - 1]]) != crc(&b[..LEN - 2]) {
        return None;
    }
    let text = |r: std::ops::Range<usize>| {
        let s = &b[r];
        s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())].to_vec()
    };
    let uuid_len = (b[68] as usize).min(20);
    Some(Frame {
        version: b[2],
        seq: u16::from_le_bytes([b[3], b[4]]),
        state: u16::from_le_bytes([b[5], b[6]]),
        serial: text(7..23),
        lon: i32_at(b, 23),
        lat: i32_at(b, 27),
        altitude_m: i16_at(b, 31) as f64 * M_PER_UNIT,
        height_m: i16_at(b, 33) as f64 * M_PER_UNIT,
        v_north: i16_at(b, 35),
        v_east: i16_at(b, 37),
        v_up: i16_at(b, 39),
        yaw: i16_at(b, 41),
        app_time_ms: u64::from_le_bytes(b[43..51].try_into().ok()?),
        app_lat: i32_at(b, 51),
        app_lon: i32_at(b, 55),
        home_lon: i32_at(b, 59),
        home_lat: i32_at(b, 63),
        product: b[67],
        uuid: text(69..69 + uuid_len),
    })
}

/// The 91-byte record of `f`, CRC included (test signals and the demo).
pub fn encode(f: &Frame) -> Vec<u8> {
    let mut b = vec![88u8, 16, f.version];
    let deg = |v: f64| ((v * COORD).round() as i32).to_le_bytes();
    let h = |m: f64| ((m / M_PER_UNIT).round() as i16).to_le_bytes();
    b.extend(f.seq.to_le_bytes());
    b.extend(f.state.to_le_bytes());
    let mut serial = f.serial.clone();
    serial.resize(16, 0);
    b.extend(serial);
    b.extend(deg(f.lon));
    b.extend(deg(f.lat));
    b.extend(h(f.altitude_m));
    b.extend(h(f.height_m));
    for v in [f.v_north, f.v_east, f.v_up, f.yaw] {
        b.extend(v.to_le_bytes());
    }
    b.extend(f.app_time_ms.to_le_bytes());
    for v in [f.app_lat, f.app_lon, f.home_lon, f.home_lat] {
        b.extend(deg(v));
    }
    b.push(f.product);
    b.push(f.uuid.len().min(20) as u8);
    let mut uuid = f.uuid.clone();
    uuid.resize(20, 0);
    b.extend(uuid);
    let c = crc(&b);
    b.extend(c.to_le_bytes());
    b
}

/// Product names by type number (DroneSecurity's table).
pub fn product_name(t: u8) -> Option<&'static str> {
    Some(match t {
        1 => "Inspire 1",
        2 | 3 => "Phantom 3 Series",
        4 => "Phantom 3 Std",
        5 => "M100",
        6 => "ACEONE",
        7 => "WKM",
        8 => "NAZA",
        9 => "A2",
        10 => "A3",
        11 => "Phantom 4",
        12 => "MG1",
        14 => "M600",
        15 => "Phantom 3 4k",
        16 => "Mavic Pro",
        17 => "Inspire 2",
        18 => "Phantom 4 Pro",
        20 => "N2",
        21 => "Spark",
        23 => "M600 Pro",
        24 => "Mavic Air",
        25 => "M200",
        26 => "Phantom 4 Series",
        27 => "Phantom 4 Adv",
        28 => "M210",
        30 => "M210RTK",
        31 => "A3_AG",
        32 => "MG2",
        34 => "MG1A",
        35 => "Phantom 4 RTK",
        36 => "Phantom 4 Pro V2.0",
        38 => "MG1P",
        40 => "MG1P-RTK",
        41 => "Mavic 2",
        44 => "M200 V2 Series",
        51 => "Mavic 2 Enterprise",
        53 => "Mavic Mini",
        58 => "Mavic Air 2",
        59 => "P4M",
        60 => "M300 RTK",
        61 => "DJI FPV",
        63 => "Mini 2",
        64 => "AGRAS T10",
        65 => "AGRAS T30",
        66 => "Air 2S",
        67 => "M30",
        68 => "DJI Mavic 3",
        69 => "Mavic 2 Enterprise Advanced",
        70 => "Mini SE",
        _ => return None,
    })
}

/// A `remote_id` event payload for the Drones list: `id` is `label` (never the serial), the
/// phone app's position goes in `operator_lat`/`operator_lon` so it is rounded like a pilot's,
/// and the take-off point in `home_lat`/`home_lon`. A coordinate of exactly 0 means "no fix".
pub fn to_json(f: &Frame, label: &str) -> Value {
    let mut p = Map::new();
    p.insert("id".into(), json!(label));
    p.insert("id_type".into(), json!("DJI DroneID (serial hidden)"));
    p.insert("transport".into(), json!("DJI DroneID"));
    let model = product_name(f.product)
        .map_or_else(|| format!("DJI type {}", f.product), |n| format!("DJI {n}"));
    p.insert("ua_type".into(), json!(model));
    let mut put = |la: &str, lo: &str, (lat, lon): (f64, f64)| {
        if lat != 0.0 || lon != 0.0 {
            p.insert(la.into(), json!(lat));
            p.insert(lo.into(), json!(lon));
        }
    };
    put("lat", "lon", (f.lat, f.lon));
    put("operator_lat", "operator_lon", (f.app_lat, f.app_lon));
    put("home_lat", "home_lon", (f.home_lat, f.home_lon));
    if f.lat != 0.0 || f.lon != 0.0 {
        p.insert("height_m".into(), json!((f.height_m * 10.0).round() / 10.0));
        p.insert(
            "alt_baro_m".into(),
            json!((f.altitude_m * 10.0).round() / 10.0),
        );
    }
    p.insert(
        "track_deg".into(),
        json!((f.yaw as f64 / 100.0).rem_euclid(360.0)),
    );
    p.insert("messages".into(), json!(["dji_droneid"]));
    Value::Object(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DroneSecurity's README example decode of its `mini2_sm` sample (CRC c935), rebuilt
    /// field by field: the fields read back and the same CRC comes out. Its degrees were raw / 174533.
    fn mini2() -> Frame {
        let ds = |v: f64| v * 174_533.0 / COORD;
        Frame {
            version: 2,
            seq: 878,
            state: 8179,
            serial: b"SecureStorage?".to_vec(),
            lon: ds(7.267_960_786_785_307),
            lat: ds(51.446_866_781_640_146),
            altitude_m: 39.32,
            height_m: 5.49,
            v_east: -7,
            yaw: 16900,
            app_time_ms: 1_650_894_901_980,
            app_lat: ds(43.268_264_454_286_58),
            app_lon: ds(6.640_125_363_111_847),
            home_lon: ds(7.267_943_598_058_82),
            home_lat: ds(51.446_883_970_366_635),
            product: 63,
            ..Frame::default()
        }
    }

    #[test]
    fn round_trip_and_published_values() {
        let b = encode(&mini2());
        assert_eq!(b.len(), LEN);
        assert_eq!(b[0], 88, "pkt_len");
        assert_eq!(crc(&b[..89]), 0xc935, "the published CRC");
        let f = decode(&b).unwrap();
        assert_eq!(
            (f.seq, f.state, f.product, f.serial.as_slice()),
            (878, 8179, 63, &b"SecureStorage?"[..])
        );
        assert!((f.lat - 51.446_866_78).abs() < 1e-4 && (f.home_lon - 7.267_943_6).abs() < 1e-4);
        assert!((f.height_m - 5.49).abs() < 0.01 && (f.altitude_m - 39.32).abs() < 0.01);
        let p = to_json(&f, "DJI device #1");
        assert_eq!(p["ua_type"], "DJI Mini 2");
        assert_eq!(p["id"], "DJI device #1");
        assert_eq!(p["track_deg"], 169.0);
        assert!(
            !p.to_string().contains("SecureStorage"),
            "the serial never leaves"
        );
    }

    #[test]
    fn crc_is_checked() {
        let mut b = encode(&mini2());
        b[30] ^= 0x10;
        assert!(decode(&b).is_none());
        assert!(decode(&b[..50]).is_none());
        // The check value: CRC of the 89 bytes before it, sent little-endian.
        let b = encode(&mini2());
        assert_eq!(u16::from_le_bytes([b[89], b[90]]), crc(&b[..89]));
    }

    #[test]
    fn no_fix_leaves_positions_out() {
        let f = Frame {
            product: 200,
            ..Frame::default()
        };
        let p = to_json(&f, "DJI device #2");
        assert!(p["lat"].is_null() && p["operator_lat"].is_null() && p["home_lat"].is_null());
        assert_eq!(p["ua_type"], "DJI type 200");
    }
}
