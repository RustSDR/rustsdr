//! FAC, SDC and MSC structures and the audio super frame (docs/specs/drm.md §5, §6). The field
//! layouts are a self-consistent subset of ES 201 980 §6 — enough to carry the robustness/SO/service
//! parameters (FAC), the multiplex, labels, audio config and language/country (SDC), and the audio
//! super frame (MSC) — shared by the synthesiser and the receiver. shortcut: not the exact §6 bit
//! tables (e.g. real AFS, conditional access, reconfiguration); add them for on-air interoperability.

use crate::fec::{crc8, crc16, BitReader, BitWriter, Qam};

/// Audio codec carried by a service, from SDC type 9.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    Aac,
    HeAac,
    XHeAac,
}

impl Codec {
    fn to_bits(self) -> u64 {
        match self {
            Codec::Aac => 0,
            Codec::HeAac => 1,
            Codec::XHeAac => 2,
        }
    }
    fn from_bits(v: u64) -> Codec {
        match v {
            0 => Codec::Aac,
            1 => Codec::HeAac,
            _ => Codec::XHeAac,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Codec::Aac => "AAC",
            Codec::HeAac => "HE-AAC",
            Codec::XHeAac => "xHE-AAC",
        }
    }
}

/// One service and its audio configuration (SDC types 0/1/9).
#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    pub id: u16,
    pub label: String,
    pub audio: bool,
    pub codec: Codec,
    /// Decoder output sample rate (Hz).
    pub dac_rate: u32,
    pub sbr: bool,
    pub stereo: bool,
    /// MSC stream length for this service, in bytes per super frame.
    pub stream_bytes: u16,
}

/// The station described by the SDC (type 1 label, type 12 language/country, plus the services).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Station {
    pub label: String,
    pub language: String,
    pub country: String,
    pub services: Vec<Service>,
}

// ---------- FAC (§6.3) ----------

/// The most services the fixed-length FAC carries.
pub const MAX_SERVICES: usize = 2;
/// FAC information block length in bits (fixed), so the receiver can Viterbi-decode it before it
/// knows the service count: RM(1)+frame_index(2)+SO(3)+interleaver(1)+MSC(1)+SDC(1)+num(4)
/// + MAX_SERVICES×id(16) + CRC(8).
pub const FAC_INFO_BITS: usize = 1 + 2 + 3 + 1 + 1 + 1 + 4 + MAX_SERVICES * 16 + 8;

/// Fast Access Channel: always 4-QAM, self-describing channel + service parameters, CRC-8.
#[derive(Clone, Debug, PartialEq)]
pub struct Fac {
    /// Which frame of the super frame this is (0..3); the SDC rides in frame 0.
    pub frame_index: u8,
    pub so: u8,
    pub interleaver_long: bool,
    pub msc_qam: Qam,
    pub sdc_qam: Qam,
    pub service_ids: Vec<u16>,
}

impl Fac {
    pub fn to_bits(&self) -> Vec<u8> {
        let mut w = BitWriter::default();
        w.put(0, 1); // RM flag: 0 = modes A–D
        w.put(self.frame_index as u64, 2);
        w.put(self.so as u64, 3);
        w.put(self.interleaver_long as u64, 1);
        w.put(if self.msc_qam == Qam::Q64 { 1 } else { 0 }, 1);
        w.put(if self.sdc_qam == Qam::Q16 { 1 } else { 0 }, 1);
        w.put(self.service_ids.len().min(MAX_SERVICES) as u64, 4);
        for i in 0..MAX_SERVICES {
            w.put(self.service_ids.get(i).copied().unwrap_or(0) as u64, 16);
        }
        let bits = w.into_bits();
        let crc = crc8(&bits);
        let mut out = bits;
        out.extend((0..8).map(|i| (crc >> (7 - i)) & 1));
        out
    }

    pub fn parse(bits: &[u8]) -> Option<Fac> {
        if bits.len() < 8 {
            return None;
        }
        let (body, crc_bits) = bits.split_at(bits.len() - 8);
        let crc = crc_bits.iter().fold(0u8, |a, &b| (a << 1) | (b & 1));
        if crc8(body) != crc {
            return None;
        }
        let mut r = BitReader::new(body);
        let _rm = r.get(1)?;
        let frame_index = r.get(2)? as u8;
        let so = r.get(3)? as u8;
        let interleaver_long = r.get(1)? != 0;
        let msc_qam = if r.get(1)? != 0 { Qam::Q64 } else { Qam::Q16 };
        let sdc_qam = if r.get(1)? != 0 { Qam::Q16 } else { Qam::Q4 };
        let n = (r.get(4)? as usize).min(MAX_SERVICES);
        let mut service_ids = Vec::with_capacity(n);
        for i in 0..MAX_SERVICES {
            let id = r.get(16)? as u16;
            if i < n {
                service_ids.push(id);
            }
        }
        Some(Fac { frame_index, so, interleaver_long, msc_qam, sdc_qam, service_ids })
    }
}

// ---------- SDC (§6.4) ----------

fn srate_idx(rate: u32) -> u64 {
    match rate {
        12_000 => 0,
        24_000 => 1,
        48_000 => 2,
        _ => 3,
    }
}
fn srate_of(idx: u64) -> u32 {
    [12_000, 24_000, 48_000, 48_000][(idx as usize).min(3)]
}

/// Serialises the station as SDC data entities (types 0, 1, 9, 12), with a trailing CRC-16.
pub fn sdc_to_bits(st: &Station) -> Vec<u8> {
    let mut w = BitWriter::default();
    w.put(st.services.len() as u64, 4);
    // Type 0: multiplex description.
    for s in &st.services {
        w.put(s.id as u64, 16);
        w.put(s.stream_bytes as u64, 16);
    }
    // Type 1: labels.
    for s in &st.services {
        w.put(s.id as u64, 16);
        let label = s.label.as_bytes();
        w.put(label.len() as u64, 8);
        w.bytes(label);
    }
    // Type 9: audio config.
    for s in &st.services {
        w.put(s.id as u64, 16);
        w.put(s.audio as u64, 1);
        w.put(s.codec.to_bits(), 2);
        w.put(srate_idx(s.dac_rate), 3);
        w.put(s.sbr as u64, 1);
        w.put(s.stereo as u64, 1);
    }
    // Type 12: language and country (two ASCII chars each).
    let two = |s: &str| {
        let b = s.as_bytes();
        [*b.first().unwrap_or(&b' '), *b.get(1).unwrap_or(&b' ')]
    };
    w.bytes(&two(&st.language));
    w.bytes(&two(&st.country));

    let bits = w.into_bits();
    let crc = crc16(&bits);
    let mut out = bits;
    out.extend((0..16).map(|i| ((crc >> (15 - i)) & 1) as u8));
    out
}

/// Parses SDC bits (CRC-16 checked) back into a [`Station`].
pub fn sdc_parse(bits: &[u8]) -> Option<Station> {
    if bits.len() < 16 {
        return None;
    }
    let (body, crc_bits) = bits.split_at(bits.len() - 16);
    let crc = crc_bits.iter().fold(0u16, |a, &b| (a << 1) | (b as u16 & 1));
    if crc16(body) != crc {
        return None;
    }
    let mut r = BitReader::new(body);
    let n = r.get(4)? as usize;
    let mut services: Vec<Service> = Vec::with_capacity(n);
    for _ in 0..n {
        let id = r.get(16)? as u16;
        let stream_bytes = r.get(16)? as u16;
        services.push(Service {
            id,
            label: String::new(),
            audio: true,
            codec: Codec::Aac,
            dac_rate: 24_000,
            sbr: false,
            stereo: false,
            stream_bytes,
        });
    }
    for _ in 0..n {
        let id = r.get(16)? as u16;
        let len = r.get(8)? as usize;
        let mut label = Vec::with_capacity(len);
        for _ in 0..len {
            label.push(r.get(8)? as u8);
        }
        if let Some(s) = services.iter_mut().find(|s| s.id == id) {
            s.label = String::from_utf8_lossy(&label).into_owned();
        }
    }
    for _ in 0..n {
        let id = r.get(16)? as u16;
        let audio = r.get(1)? != 0;
        let codec = Codec::from_bits(r.get(2)?);
        let dac_rate = srate_of(r.get(3)?);
        let sbr = r.get(1)? != 0;
        let stereo = r.get(1)? != 0;
        if let Some(s) = services.iter_mut().find(|s| s.id == id) {
            (s.audio, s.codec, s.dac_rate, s.sbr, s.stereo) = (audio, codec, dac_rate, sbr, stereo);
        }
    }
    let language = String::from_utf8_lossy(&[r.get(8)? as u8, r.get(8)? as u8]).trim().to_owned();
    let country = String::from_utf8_lossy(&[r.get(8)? as u8, r.get(8)? as u8]).trim().to_owned();
    Some(Station { label: String::new(), language, country, services })
}

// ---------- Audio super frame (§6.1) ----------

/// Builds an AAC audio super frame: a header (frame count, then each access unit's 2-byte length)
/// followed by the access units. `aus` are the raw AAC access units for one 400 ms frame (5 or 10).
pub fn super_frame(aus: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![aus.len() as u8];
    for au in aus {
        out.extend((au.len() as u16).to_be_bytes());
    }
    for au in aus {
        out.extend_from_slice(au);
    }
    out
}

/// Splits an AAC audio super frame back into its access units. Returns `None` on a short/corrupt
/// header so the caller can conceal the frame rather than stall.
pub fn super_frame_aus(data: &[u8]) -> Option<Vec<Vec<u8>>> {
    let n = *data.first()? as usize;
    if n == 0 || n > 16 {
        return None;
    }
    let mut p = 1;
    let mut lens = Vec::with_capacity(n);
    for _ in 0..n {
        let l = u16::from_be_bytes([*data.get(p)?, *data.get(p + 1)?]) as usize;
        lens.push(l);
        p += 2;
    }
    let mut aus = Vec::with_capacity(n);
    for l in lens {
        aus.push(data.get(p..p + l)?.to_vec());
        p += l;
    }
    Some(aus)
}
