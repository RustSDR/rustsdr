//! Digital FPV from a ground station: MAVLink telemetry over UDP (the craft goes into the drone list
//! and onto the map) and the RTP H.264 video stream saved as a raw .h264 file a video player opens.
//! Desktop only; nothing listens until the user starts it, and nothing is ever sent back.
//!
//! There is no H.264 decoder in the app, so the video is depacketised (RFC 6184) to a file only.

use super::theme;
use crate::app::App;
use eframe::egui::{self, RichText};
use serde_json::{Value, json};
use std::io::Write;
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::Duration;

// ---- MAVLink v1/v2 ----

/// CRC-16/MCRF4XX (X.25), as MAVLink uses it.
pub(crate) fn crc16(data: &[u8], mut crc: u16) -> u16 {
    for &b in data {
        let mut t = b ^ (crc as u8);
        t ^= t << 4;
        crc = (crc >> 8) ^ (u16::from(t) << 8) ^ (u16::from(t) << 3) ^ (u16::from(t) >> 4);
    }
    crc
}

/// (message id, CRC_EXTRA, full payload length) of the messages read here.
const MESSAGES: &[(u32, u8, usize)] = &[(0, 50, 9), (1, 124, 31), (24, 24, 30), (30, 39, 28), (33, 104, 28)];

/// One frame from the front of `b`: (bytes used, system id, message id, payload zero-padded to its
/// full length). `None` if `b` does not start with a complete, valid frame of a known message.
fn frame(b: &[u8]) -> Option<(usize, u8, u32, Vec<u8>)> {
    let (head, v2) = match *b.first()? {
        0xFE => (6, false),
        0xFD => (10, true),
        _ => return None,
    };
    let len = usize::from(*b.get(1)?);
    let sig = if v2 && b.get(2)? & 1 != 0 { 13 } else { 0 };
    let total = head + len + 2 + sig;
    let f = b.get(..total)?;
    let (sys, id) = if v2 { (f[5], u32::from_le_bytes([f[7], f[8], f[9], 0])) } else { (f[3], u32::from(f[5])) };
    let &(_, extra, full) = MESSAGES.iter().find(|m| m.0 == id)?;
    let crc = crc16(&[extra], crc16(&f[1..head + len], 0xFFFF));
    if crc != u16::from_le_bytes([f[head + len], f[head + len + 1]]) {
        return None;
    }
    // v2 trims trailing zero bytes from the payload.
    let mut p = f[head..head + len].to_vec();
    p.resize(full.max(len), 0);
    Some((total, sys, id, p))
}

/// Every known message in a datagram, as drone-list fields: (system id, fields).
pub(crate) fn parse(mut b: &[u8]) -> Vec<(u8, Value)> {
    let mut out = Vec::new();
    while !b.is_empty() {
        match frame(b) {
            Some((n, sys, id, p)) => {
                out.push((sys, fields(id, &p)));
                b = &b[n..];
            }
            None => b = &b[1..],
        }
    }
    out
}

fn u16_at(p: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([p[i], p[i + 1]])
}
fn i32_at(p: &[u8], i: usize) -> i32 {
    i32::from_le_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]])
}
fn f32_at(p: &[u8], i: usize) -> f32 {
    f32::from_le_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]])
}

/// A message's payload as the drone-list fields it updates.
fn fields(id: u32, p: &[u8]) -> Value {
    match id {
        0 => {
            let kind = match p[4] {
                1 => "fixed wing",
                2 => "quadrotor",
                13 => "hexarotor",
                14 => "octorotor",
                10 => "ground rover",
                n => return json!({ "ua_type": format!("MAVLink type {n}"), "status": armed(p[6]) }),
            };
            json!({ "ua_type": kind, "status": armed(p[6]) })
        }
        1 => {
            let v = f64::from(u16_at(p, 14)) / 1000.0;
            let left = p[30] as i8;
            let battery = if left >= 0 { format!("{v:.2} V, {left} %") } else { format!("{v:.2} V") };
            json!({ "battery": battery })
        }
        24 => {
            let fix = ["no GPS", "no fix", "2D fix", "3D fix", "DGPS fix", "RTK float", "RTK fixed"].get(usize::from(p[28])).copied().unwrap_or("fix");
            json!({ "gps": format!("{fix}, {} satellites", p[29]) })
        }
        30 => {
            let d = |i| f64::from(f32_at(p, i)).to_degrees();
            json!({ "attitude": format!("roll {:.0}°, pitch {:.0}°, yaw {:.0}°", d(4), d(8), d(12)) })
        }
        33 => {
            let v = |i| f64::from(u16_at(p, i) as i16) / 100.0;
            let mut f = json!({
                "height_m": f64::from(i32_at(p, 16)) / 1000.0,
                "alt_geo_m": f64::from(i32_at(p, 12)) / 1000.0,
                "speed_mps": v(20).hypot(v(22)),
                "vspeed_mps": -v(24),
            });
            let (lat, lon) = (f64::from(i32_at(p, 4)) / 1e7, f64::from(i32_at(p, 8)) / 1e7);
            // 0, 0 is "no position yet".
            if lat != 0.0 || lon != 0.0 {
                f["lat"] = lat.into();
                f["lon"] = lon.into();
            }
            if u16_at(p, 26) != u16::MAX {
                f["track_deg"] = (f64::from(u16_at(p, 26)) / 100.0).into();
            }
            f
        }
        _ => json!({}),
    }
}

fn armed(base_mode: u8) -> &'static str {
    if base_mode & 0x80 != 0 { "armed" } else { "disarmed" }
}

// ---- RTP H.264 (RFC 6184) ----

/// Turns RTP packets of an H.264 stream into an Annex B byte stream (start codes + NAL units).
#[derive(Default)]
pub(crate) struct H264Depack {
    /// A fragmented unit (FU-A) is being reassembled.
    in_fu: bool,
}

impl H264Depack {
    /// Appends what `pkt` carries to `out`. Packet loss is not concealed: a unit whose start was
    /// lost is dropped, one whose middle was lost comes out short.
    pub(crate) fn push(&mut self, pkt: &[u8], out: &mut Vec<u8>) {
        let Some(p) = rtp_payload(pkt) else { return };
        let Some(&first) = p.first() else { return };
        match first & 0x1F {
            1..=23 => {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(p);
            }
            24 => {
                // STAP-A: 16-bit sizes, each followed by one NAL unit.
                let mut r = &p[1..];
                while r.len() >= 2 {
                    let n = usize::from(u16::from_be_bytes([r[0], r[1]]));
                    let Some(nal) = r.get(2..2 + n) else { break };
                    out.extend_from_slice(&[0, 0, 0, 1]);
                    out.extend_from_slice(nal);
                    r = &r[2 + n..];
                }
            }
            28 if p.len() >= 2 => {
                let (start, end) = (p[1] & 0x80 != 0, p[1] & 0x40 != 0);
                if start {
                    out.extend_from_slice(&[0, 0, 0, 1, (first & 0xE0) | (p[1] & 0x1F)]);
                    self.in_fu = true;
                }
                if self.in_fu {
                    out.extend_from_slice(&p[2..]);
                }
                if end {
                    self.in_fu = false;
                }
            }
            _ => {}
        }
    }
}

/// The payload of an RTP version 2 packet (after CSRCs, header extension and padding).
fn rtp_payload(b: &[u8]) -> Option<&[u8]> {
    if b.len() < 12 || b[0] >> 6 != 2 {
        return None;
    }
    let mut start = 12 + 4 * usize::from(b[0] & 0x0F);
    if b[0] & 0x10 != 0 {
        let x = b.get(start..start + 4)?;
        start += 4 + 4 * usize::from(u16::from_be_bytes([x[2], x[3]]));
    }
    let pad = if b[0] & 0x20 != 0 { usize::from(*b.last()?) } else { 0 };
    b.get(start..b.len().checked_sub(pad)?)
}

// ---- listeners ----

pub(crate) struct Listener {
    stop: Arc<AtomicBool>,
    rx: Receiver<Value>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Binds the UDP port now (so a busy port is reported at once), then hands every datagram to
/// `handle` on a thread until dropped; what `handle` returns comes out of `rx`.
fn listen(port: u16, ctx: egui::Context, mut handle: impl FnMut(&[u8]) -> Vec<Value> + Send + 'static) -> Result<Listener, String> {
    let sock = UdpSocket::bind(("0.0.0.0", port)).map_err(|e| format!("cannot listen on UDP port {port}: {e}"))?;
    sock.set_read_timeout(Some(Duration::from_millis(300))).map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let quit = stop.clone();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 65536];
        while !quit.load(Ordering::Relaxed) {
            let Ok(n) = sock.recv(&mut buf) else { continue };
            let out = handle(&buf[..n]);
            if !out.is_empty() {
                if out.into_iter().any(|v| tx.send(v).is_err()) {
                    break;
                }
                ctx.request_repaint();
            }
        }
    });
    Ok(Listener { stop, rx })
}

pub(crate) struct GroundStation {
    pub(crate) port: u16,
    pub(crate) video_port: u16,
    pub(crate) mav: Option<Listener>,
    pub(crate) video: Option<(Listener, PathBuf, Arc<AtomicU64>)>,
    status: String,
}

impl Default for GroundStation {
    fn default() -> Self {
        Self { port: 14550, video_port: 5600, mav: None, video: None, status: String::new() }
    }
}

impl GroundStation {
    /// Drone-list payloads from the telemetry since the last call; video write errors go to the status.
    pub(crate) fn poll(&mut self) -> Vec<Value> {
        if let Some(e) = self.video.as_ref().and_then(|v| v.0.rx.try_iter().last()) {
            self.status = e["error"].as_str().unwrap_or_default().to_string();
            self.video = None;
        }
        self.mav.as_ref().map(|m| m.rx.try_iter().collect()).unwrap_or_default()
    }

    fn start_video(&mut self, ctx: egui::Context) -> Result<(), String> {
        let dir = sdr_mcp::recordings_dir().ok_or("no home folder to save the video in")?;
        let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let (path, file) = std::fs::create_dir_all(&dir)
            .and_then(|_| sdr_stt::record::create_new(&dir.join(format!("rustsdr_fpv_{unix}.h264"))))
            .map_err(|e| format!("cannot create the video file: {e}"))?;
        let bytes = Arc::new(AtomicU64::new(0));
        let (count, mut w, mut d, mut out) = (bytes.clone(), std::io::BufWriter::new(file), H264Depack::default(), Vec::new());
        let l = listen(self.video_port, ctx, move |pkt| {
            out.clear();
            d.push(pkt, &mut out);
            match w.write_all(&out) {
                Ok(()) => {
                    count.fetch_add(out.len() as u64, Ordering::Relaxed);
                    Vec::new()
                }
                Err(e) => vec![json!({ "error": format!("Video stopped: cannot write the file ({e})") })],
            }
        })?;
        self.video = Some((l, path, bytes));
        Ok(())
    }
}

impl App {
    /// Sets the telemetry port as the controls would (for UI tests).
    #[doc(hidden)]
    pub fn set_mavlink_port(&mut self, port: u16) {
        self.drones.gcs.port = port;
    }

    /// The ground-station controls in the Drones view: telemetry and video ports, Start/Stop.
    pub(crate) fn ground_station_controls(&mut self, ui: &mut egui::Ui) {
        let ctx = self.ctx.clone();
        let g = &mut self.drones.gcs;
        ui.horizontal(|ui| {
            let mut on = g.mav.is_some();
            let r = ui.checkbox(&mut on, "MAVLink telemetry from a ground station on UDP port")
                .on_hover_text("Listens for MAVLink v1/v2 (heartbeat, position, attitude, battery, GPS) that a ground station or telemetry router forwards to this computer. The craft shows in the drone list and on the map. Nothing is sent back.");
            ui.add_enabled(!on, egui::DragValue::new(&mut g.port).range(1024..=65535));
            if r.changed() {
                g.mav = None;
                if on {
                    match listen(g.port, ctx.clone(), |b| parse(b).into_iter().map(|(sys, mut f)| {
                        f["source"] = "MAVLink".into();
                        f["device"] = format!("system {sys}").into();
                        f
                    }).collect()) {
                        Ok(l) => (g.mav, g.status) = (Some(l), String::new()),
                        Err(e) => g.status = e,
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            let mut on = g.video.is_some();
            let r = ui.checkbox(&mut on, "Save the RTP H.264 video from UDP port")
                .on_hover_text("Writes the ground station's RTP H.264 stream to a .h264 file in the Recordings folder (VLC or ffplay play it). RustSDR has no H.264 decoder, so the video is saved, not shown.");
            ui.add_enabled(!on, egui::DragValue::new(&mut g.video_port).range(1024..=65535));
            if r.changed() {
                g.video = None;
                if on && let Err(e) = g.start_video(ctx) {
                    g.status = e;
                }
            }
        });
        if let Some((_, path, bytes)) = &g.video {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            ui.label(RichText::new(format!("Saving {name}: {:.1} MB", bytes.load(Ordering::Relaxed) as f64 / 1e6)).small().color(theme::GOOD));
        }
        if !g.status.is_empty() {
            ui.label(RichText::new(&g.status).small().color(theme::BAD));
        }
        // The telemetry panel: the craft heard most recently.
        if let Some(x) = self.drones.list.values().filter(|x| x.sources.contains("MAVLink")).max_by(|a, b| a.seen.total_cmp(&b.seen)) {
            let s = |k: &str| x.f.get(k).and_then(Value::as_str).unwrap_or("—").to_string();
            let n = |k: &str, unit: &str| x.f.get(k).and_then(Value::as_f64).map_or("—".into(), |v| format!("{v:.1}{unit}"));
            egui::Grid::new("mavlink_telemetry").num_columns(4).spacing([12.0, 2.0]).show(ui, |ui| {
                for (k, v) in [("Craft", x.name()), ("State", s("status")), ("Battery", s("battery")), ("GPS", s("gps"))] {
                    ui.label(RichText::new(k).small().color(theme::TEXT_DIM));
                    ui.label(RichText::new(v).small());
                }
                ui.end_row();
                for (k, v) in [("Height", n("height_m", " m")), ("Speed", n("speed_mps", " m/s")), ("Climb", n("vspeed_mps", " m/s")), ("Attitude", s("attitude"))] {
                    ui.label(RichText::new(k).small().color(theme::TEXT_DIM));
                    ui.label(RichText::new(v).small());
                }
                ui.end_row();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame as a ground station sends it (for the tests): v1 or v2, payload trimmed in v2.
    fn encode(v2: bool, sys: u8, id: u32, payload: &[u8]) -> Vec<u8> {
        let &(_, extra, _) = MESSAGES.iter().find(|m| m.0 == id).unwrap();
        let mut p = payload.to_vec();
        let mut f = if v2 {
            while p.len() > 1 && p.last() == Some(&0) {
                p.pop();
            }
            let id = id.to_le_bytes();
            vec![0xFD, p.len() as u8, 0, 0, 7, sys, 1, id[0], id[1], id[2]]
        } else {
            vec![0xFE, p.len() as u8, 7, sys, 1, id as u8]
        };
        f.extend_from_slice(&p);
        let crc = crc16(&[extra], crc16(&f[1..], 0xFFFF));
        f.extend_from_slice(&crc.to_le_bytes());
        f
    }

    fn position(lat: f64, lon: f64) -> Vec<u8> {
        let mut p = vec![0u8; 28];
        p[4..8].copy_from_slice(&((lat * 1e7) as i32).to_le_bytes());
        p[8..12].copy_from_slice(&((lon * 1e7) as i32).to_le_bytes());
        p[12..16].copy_from_slice(&123_400i32.to_le_bytes());
        p[16..20].copy_from_slice(&45_600i32.to_le_bytes());
        p[20..22].copy_from_slice(&300i16.to_le_bytes());
        p[22..24].copy_from_slice(&400i16.to_le_bytes());
        p[24..26].copy_from_slice(&(-150i16).to_le_bytes());
        p[26..28].copy_from_slice(&9000u16.to_le_bytes());
        p
    }

    #[test]
    fn crc_is_mcrf4xx() {
        assert_eq!(crc16(b"123456789", 0xFFFF), 0x6F91);
    }

    #[test]
    fn v1_and_v2_frames_in_one_datagram() {
        let mut hb = vec![0u8; 9];
        (hb[4], hb[6]) = (2, 0x80 | 0x01);
        let mut sys = vec![0u8; 31];
        sys[14..16].copy_from_slice(&11_800u16.to_le_bytes());
        sys[30] = 74;
        let mut gps = vec![0u8; 30];
        (gps[28], gps[29]) = (3, 12);
        let mut att = vec![0u8; 28];
        att[4..8].copy_from_slice(&0.5f32.to_le_bytes());
        let mut d = vec![0x55, 0xFD]; // junk first
        for (v2, id, p) in [(false, 0, &hb), (true, 1, &sys), (true, 24, &gps), (false, 30, &att), (true, 33, &position(55.5, 12.25))] {
            d.extend(encode(v2, 3, id, p));
        }
        let got = parse(&d);
        assert_eq!(got.len(), 5);
        assert!(got.iter().all(|g| g.0 == 3));
        assert_eq!(got[0].1, json!({ "ua_type": "quadrotor", "status": "armed" }));
        assert_eq!(got[1].1["battery"], "11.80 V, 74 %");
        assert_eq!(got[2].1["gps"], "3D fix, 12 satellites");
        assert_eq!(got[3].1["attitude"], "roll 29°, pitch 0°, yaw 0°");
        let p = &got[4].1;
        assert!((p["lat"].as_f64().unwrap() - 55.5).abs() < 1e-6 && (p["lon"].as_f64().unwrap() - 12.25).abs() < 1e-6);
        assert_eq!((p["height_m"].as_f64(), p["alt_geo_m"].as_f64(), p["speed_mps"].as_f64(), p["vspeed_mps"].as_f64(), p["track_deg"].as_f64()), (Some(45.6), Some(123.4), Some(5.0), Some(1.5), Some(90.0)));
    }

    #[test]
    fn bad_checksum_and_unknown_messages_are_skipped() {
        let mut f = encode(false, 1, 33, &position(1.0, 2.0));
        let n = f.len();
        f[n - 1] ^= 0xFF;
        assert!(parse(&f).is_empty());
        // Right CRC_EXTRA matters: the same bytes under another id do not verify.
        let mut g = encode(true, 1, 30, &[1u8; 28]);
        g[7] = 31;
        assert!(parse(&g).is_empty());
        // A v2 signature (13 bytes) is stepped over.
        let mut s = encode(true, 1, 0, &[0, 0, 0, 0, 1, 0, 0, 0, 3]);
        s[2] = 1;
        let crc_at = s.len() - 2;
        let extra = 50u8;
        let crc = crc16(&[extra], crc16(&s[1..crc_at], 0xFFFF));
        s[crc_at..].copy_from_slice(&crc.to_le_bytes());
        s.extend([0u8; 13]);
        s.extend(encode(false, 2, 0, &[0, 0, 0, 0, 1, 0, 0, 0, 3]));
        let got = parse(&s);
        assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(got[0].1["ua_type"], "fixed wing");
    }

    fn rtp(payload: &[u8]) -> Vec<u8> {
        let mut p = vec![0x80, 96, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1];
        p.extend_from_slice(payload);
        p
    }

    #[test]
    fn rtp_single_stap_and_fragments() {
        let mut d = H264Depack::default();
        let mut out = Vec::new();
        d.push(&rtp(&[0x67, 1, 2]), &mut out); // SPS, single unit
        d.push(&rtp(&[0x18, 0, 2, 0x68, 9, 0, 1, 0x06]), &mut out); // STAP-A: PPS + SEI
        d.push(&rtp(&[0x7C, 0x85, 10, 11]), &mut out); // FU-A start of an IDR (type 5)
        d.push(&rtp(&[0x7C, 0x05, 12]), &mut out);
        d.push(&rtp(&[0x7C, 0x45, 13]), &mut out); // end
        d.push(&rtp(&[0x7C, 0x05, 99]), &mut out); // middle without a start: dropped
        assert_eq!(out, [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 9, 0, 0, 0, 1, 0x06, 0, 0, 0, 1, 0x65, 10, 11, 12, 13]);
    }

    #[test]
    fn rtp_header_extension_csrc_and_padding() {
        // One CSRC, an extension of one word, two bytes of padding.
        let mut p = vec![0xB1, 96, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 9, 9, 9, 9, 0xBE, 0xDE, 0, 1, 7, 7, 7, 7, 0x41, 5, 0, 2];
        let mut out = Vec::new();
        H264Depack::default().push(&p, &mut out);
        assert_eq!(out, [0, 0, 0, 1, 0x41, 5]);
        p[0] = 0x40; // version 1: not RTP
        out.clear();
        H264Depack::default().push(&p, &mut out);
        assert!(out.is_empty());
    }
}
