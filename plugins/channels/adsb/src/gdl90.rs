//! GDL90 output for electronic flight bag apps (ForeFlight, Garmin Pilot, SkyDemon and other EFBs):
//! the decoded aircraft as UDP traffic broadcasts on port 4000, in the Garmin GDL90 Data Interface
//! format (560-1058-00). Pure encoders ([`heartbeat`], [`ownship`], [`ownship_geo_altitude`],
//! [`traffic`]) framed with the GDL90 CRC and byte-stuffing; a small [`Gdl90`] UDP sender wires them
//! behind a setting (see `feed::Feed`).

use crate::Aircraft;

/// GDL90 CRC-16 (CCITT, polynomial 0x1021) over the message id and payload, from the spec's table.
fn crc(data: &[u8]) -> u16 {
    const TABLE: [u16; 256] = crc_table();
    let mut c: u16 = 0;
    for &b in data {
        c = TABLE[(c >> 8) as usize] ^ (c << 8) ^ b as u16;
    }
    c
}

/// The CRC table the spec builds: each entry is the running CRC of a single input byte.
const fn crc_table() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc << 1) ^ if crc & 0x8000 != 0 { 0x1021 } else { 0 };
            bit += 1;
        }
        t[i] = crc;
        i += 1;
    }
    t
}

/// One framed message: 0x7E, id, payload, CRC (low byte first), 0x7E, with 0x7E/0x7D byte-stuffed
/// as 0x7D then the byte XOR 0x20.
fn frame(id: u8, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(payload.len() + 3);
    body.push(id);
    body.extend_from_slice(payload);
    let fcs = crc(&body);
    body.push(fcs as u8);
    body.push((fcs >> 8) as u8);
    let mut out = Vec::with_capacity(body.len() + 4);
    out.push(0x7E);
    for &b in &body {
        if b == 0x7E || b == 0x7D {
            out.push(0x7D);
            out.push(b ^ 0x20);
        } else {
            out.push(b);
        }
    }
    out.push(0x7E);
    out
}

/// Latitude or longitude to a 24-bit semicircle (two's complement, 180/2^23 degrees per LSB).
fn semicircle(deg: f64) -> u32 {
    let v = (deg.clamp(-180.0, 180.0) * (1 << 23) as f64 / 180.0).round() as i32;
    (v & 0x00FF_FFFF) as u32
}

/// Heartbeat (message id 0x00): status bytes and the seconds-since-UTC-midnight timestamp. `position`
/// sets the GPS-valid bit, so an app accepts the ownship report sent beside it.
pub fn heartbeat(secs_of_day: u32, position: bool) -> Vec<u8> {
    let ts = secs_of_day & 0x0001_FFFF;
    // Status byte 1: UAT initialised, plus GPS position valid when we send an ownship fix.
    let status1 = 0x01 | if position { 0x80 } else { 0 };
    // Status byte 2: UTC timing OK, plus bit 16 of the timestamp.
    let status2 = 0x01 | (((ts >> 16) & 1) as u8) << 7;
    frame(0x00, &[status1, status2, ts as u8, (ts >> 8) as u8, 0, 0])
}

/// The 27-byte Traffic/Ownship Report payload (shared format) for one aircraft.
fn report_payload(a: &Aircraft) -> [u8; 27] {
    let mut p = [0u8; 27];
    // Byte 0: alert status (high nibble, none) | address type (low nibble: 1 for a non-ICAO address).
    p[0] = u8::from(a.icao.starts_with('~'));
    let icao = u32::from_str_radix(a.icao.trim_start_matches('~'), 16).unwrap_or(0);
    p[1..4].copy_from_slice(&icao.to_be_bytes()[1..]);
    let lat = semicircle(a.lat.unwrap_or(0.0));
    let lon = semicircle(a.lon.unwrap_or(0.0));
    p[4..7].copy_from_slice(&lat.to_be_bytes()[1..]);
    p[7..10].copy_from_slice(&lon.to_be_bytes()[1..]);
    // Altitude: 12 bits, (feet + 1000) / 25; 0xFFF when unknown.
    let alt = a.altitude_ft.map_or(0xFFF, |ft| ((ft + 1000) / 25).clamp(0, 0xFFE) as u16);
    p[10] = (alt >> 4) as u8;
    // Misc nibble: airborne (bit 3), report updated (bit 2 = 0), true-track type (1) when a track is known.
    let airborne = if a.on_ground { 0u8 } else { 1 << 3 };
    let misc = airborne | u8::from(a.track_deg.is_some());
    p[11] = ((alt as u8 & 0xF) << 4) | misc;
    p[12] = (a.nic.unwrap_or(0) << 4) | (a.nac_p.unwrap_or(0) & 0xF);
    // Horizontal velocity: 12 bits of knots (0xFFF unknown). Vertical velocity: 12-bit signed, 64 fpm
    // per LSB (0x800 unknown).
    let hvel = a.speed_kt.map_or(0xFFF, |s| (s.round() as i64).clamp(0, 0xFFE) as u16);
    let vvel = a.vrate_fpm.map_or(0x800, |v| ((v / 64).clamp(-2046, 2046) as i16 as u16) & 0xFFF);
    p[13] = (hvel >> 4) as u8;
    p[14] = ((hvel as u8 & 0xF) << 4) | ((vvel >> 8) & 0xF) as u8;
    p[15] = vvel as u8;
    // Track/heading: 8 bits, 360/256 degrees per LSB.
    p[16] = a.track_deg.map_or(0, |t| (t.rem_euclid(360.0) * 256.0 / 360.0).round() as u16 as u8);
    p[17] = 0; // Emitter category: we do not decode it.
    for (slot, c) in p[18..26].iter_mut().zip(a.callsign.as_deref().unwrap_or("").bytes().chain(std::iter::repeat(b' '))) {
        *slot = if c.is_ascii() && !c.is_ascii_control() { c.to_ascii_uppercase() } else { b' ' };
    }
    p // Byte 26: emergency/priority code (none) | spare.
}

/// Traffic Report (message id 0x14) for one tracked aircraft, or none for one with no position (GDL90
/// has no "position unknown" traffic) or one that has timed out.
pub fn traffic(a: &Aircraft) -> Option<Vec<u8>> {
    if a.gone || a.lat.is_none() || a.lon.is_none() {
        return None;
    }
    Some(frame(0x14, &report_payload(a)))
}

/// Ownship Report (message id 0x0A): this receiver's own position, in the same format as a traffic
/// report, so the app centres on it.
pub fn ownship(lat: f64, lon: f64) -> Vec<u8> {
    let me = Aircraft { lat: Some(lat), lon: Some(lon), on_ground: true, ..Default::default() };
    frame(0x0A, &report_payload(&me))
}

/// Ownship Geometric Altitude (message id 0x0B): height above the WGS-84 ellipsoid (5 ft per LSB,
/// signed) and the vertical figure of merit in metres.
pub fn ownship_geo_altitude(alt_ft: i32, vfom_m: u16) -> Vec<u8> {
    let alt = (alt_ft / 5) as i16;
    let vm = vfom_m & 0x7FFF; // Bit 15 is the vertical-warning flag (off).
    frame(0x0B, &[(alt >> 8) as u8, alt as u8, (vm >> 8) as u8, vm as u8])
}

#[cfg(not(target_arch = "wasm32"))]
pub use udp::Gdl90;

#[cfg(not(target_arch = "wasm32"))]
mod udp {
    use super::*;
    use std::io;
    use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A UDP sender for GDL90 to one destination (default the broadcast address on port 4000). Sends a
    /// traffic report per aircraft and, once a second, a heartbeat (and an ownship report when the
    /// receiver position is known). Drops are ignored: this never holds up the decoder.
    pub struct Gdl90 {
        sock: UdpSocket,
        target: SocketAddr,
        ownship: Option<(f64, f64)>,
        /// Unix second of the last heartbeat, so one goes out per second however many events arrive.
        last_beat: AtomicU64,
    }

    impl Gdl90 {
        pub fn new(target: SocketAddr, ownship: Option<(f64, f64)>) -> io::Result<Self> {
            let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
            sock.set_broadcast(true)?;
            Ok(Self { sock, target, ownship, last_beat: AtomicU64::new(0) })
        }

        pub fn target(&self) -> SocketAddr {
            self.target
        }

        pub fn ownship(&self) -> Option<(f64, f64)> {
            self.ownship
        }

        fn send_frame(&self, bytes: &[u8]) {
            _ = self.sock.send_to(bytes, self.target);
        }

        /// Once per new second: the heartbeat, and an ownship report when the receiver position is set.
        pub fn tick(&self, now_unix: u64) {
            if self.last_beat.swap(now_unix, Ordering::Relaxed) != now_unix {
                self.send_frame(&heartbeat((now_unix % 86_400) as u32, self.ownship.is_some()));
                if let Some((lat, lon)) = self.ownship {
                    self.send_frame(&ownship(lat, lon));
                }
            }
        }

        /// One traffic report, for an aircraft with a position.
        pub fn traffic(&self, a: &Aircraft) {
            if let Some(f) = traffic(a) {
                self.send_frame(&f);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The CRC of the spec's worked heartbeat example is 0x8BB3 (sent low byte first as B3 8B).
    #[test]
    fn crc_matches_the_spec_example() {
        let msg = [0x00, 0x81, 0x41, 0xDB, 0xD0, 0x08, 0x02];
        assert_eq!(crc(&msg), 0x8BB3);
        // That message, framed, is the spec's byte stream (no stuffing needed here).
        assert_eq!(heartbeat_bytes(&msg), [0x7E, 0x00, 0x81, 0x41, 0xDB, 0xD0, 0x08, 0x02, 0xB3, 0x8B, 0x7E]);
    }

    /// Frame a payload directly (id is its first byte) to compare against the spec stream.
    fn heartbeat_bytes(msg: &[u8]) -> Vec<u8> {
        frame(msg[0], &msg[1..])
    }

    /// 0x7E and 0x7D in the body become 0x7D 0x5E and 0x7D 0x5D; the flags are never stuffed.
    #[test]
    fn byte_stuffing_escapes_the_flags() {
        // Payload holds both reserved bytes; the CRC happens not to, so only these two are escaped.
        let out = frame(0x7E, &[0x7D, 0x11]);
        assert_eq!(out[0], 0x7E);
        assert_eq!(out[out.len() - 1], 0x7E);
        // id 0x7E -> 7D 5E, then payload 0x7D -> 7D 5D, then 0x11.
        assert_eq!(&out[1..6], &[0x7D, 0x5E, 0x7D, 0x5D, 0x11]);
        // Round-trip the un-stuffing and check no inner byte equals a bare flag.
        assert!(unstuff(&out[1..out.len() - 1]).starts_with(&[0x7E, 0x7D, 0x11]));
    }

    fn unstuff(b: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut esc = false;
        for &x in b {
            match (esc, x) {
                (true, _) => {
                    out.push(x ^ 0x20);
                    esc = false;
                }
                (false, 0x7D) => esc = true,
                (false, _) => out.push(x),
            }
        }
        out
    }

    /// A known aircraft encodes to the hand-computed field bytes: ICAO, the lat/lon semicircles, the
    /// (alt+1000)/25 altitude, NIC/NACp, the velocities, the track and the padded callsign.
    #[test]
    fn traffic_report_fields() {
        let a = Aircraft {
            icao: "AB4549".into(),
            callsign: Some("N825V".into()),
            altitude_ft: Some(5000),
            lat: Some(44.90708),
            lon: Some(-122.99488),
            speed_kt: Some(123.0),
            track_deg: Some(45.0),
            vrate_fpm: Some(64),
            nic: Some(10),
            nac_p: Some(9),
            ..Default::default()
        };
        let p = report_payload(&a);
        #[rustfmt::skip]
        let want: [u8; 27] = [
            0x00,                         // no alert, ICAO address
            0xAB, 0x45, 0x49,             // ICAO 0xAB4549
            0x1F, 0xEF, 0x16,             // lat 44.90708 as a semicircle
            0xA8, 0x89, 0x77,             // lon -122.99488 as a semicircle
            0x0F, 0x09,                   // alt (5000+1000)/25 = 240 (0x0F0); misc = airborne|true-track = 9
            0xA9,                         // NIC 10, NACp 9
            0x07, 0xB0, 0x01,             // h-vel 123 kt (0x07B), v-vel +64 fpm (0x001)
            0x20,                         // track 45 deg -> 32
            0x00,                         // emitter category unknown
            0x4E, 0x38, 0x32, 0x35, 0x56, 0x20, 0x20, 0x20, // "N825V   "
            0x00,                         // no emergency
        ];
        assert_eq!(p, want);
        // And it comes out framed with id 0x14.
        let framed = traffic(&a).unwrap();
        assert_eq!(framed[0], 0x7E);
        assert_eq!(framed[1], 0x14);
        assert!(traffic(&Aircraft { gone: true, ..a.clone() }).is_none());
        assert!(traffic(&Aircraft { lat: None, ..a }).is_none());
    }

    /// The semicircle encode is within one LSB (180/2^23 deg) of the input, round-tripped back.
    #[test]
    fn semicircle_round_trip() {
        let lsb = 180.0 / (1u32 << 23) as f64;
        for &deg in &[0.0, 44.90708, -122.99488, 51.5, -0.001, 179.999, -179.999] {
            let raw = semicircle(deg) as i32;
            let signed = if raw >= 1 << 23 { raw - (1 << 24) } else { raw };
            let back = signed as f64 * lsb;
            assert!((back - deg).abs() <= lsb, "{deg}: back {back}");
        }
    }
}
