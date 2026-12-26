//! FAC, SDC and the AAC audio super frame (ETSI ES 201 980 §5.3, §6.3, §6.4): the FAC channel and
//! service parameters, the SDC data entities RustSDR uses (type 0 multiplex, 1 label, 9 audio, 12
//! language and country) and the AAC super frame's frame-border header. Each can be built (for the
//! synthetic transmitter) and parsed.
//!
//! Ported from SDRangel `modemdrm/drmfac.cpp`, `drmsdc.cpp` and `drmaudioframing.cpp`
//! (GPL-3.0-or-later), © Jon Beniston, M7RCE.

use crate::fec::{crc16, crc8, BitReader, BitWriter};

/// Audio codec carried by a service, from SDC type 9.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    Aac,
    HeAac,
    XHeAac,
    /// CELP, HVXC or a reserved coding.
    Other,
}

impl Codec {
    pub fn label(self) -> &'static str {
        match self {
            Codec::Aac => "AAC",
            Codec::HeAac => "HE-AAC",
            Codec::XHeAac => "xHE-AAC",
            Codec::Other => "CELP/HVXC",
        }
    }
}

/// One service (FAC service parameters, SDC types 1 and 9).
#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    /// 24-bit service identifier.
    pub id: u32,
    pub label: String,
    pub audio: bool,
    pub codec: Codec,
    /// Decoder output sample rate (Hz).
    pub dac_rate: u32,
    pub sbr: bool,
    /// Stereo output (channel pair or parametric stereo).
    pub stereo: bool,
    pub ps: bool,
    /// The stream ends with 4 bytes of text message per frame.
    pub text: bool,
    /// MSC stream carrying the service.
    pub stream: u8,
    /// xHE-AAC: the UsacConfig() bytes SDC type 9 carries (empty for AAC).
    pub usac_config: Vec<u8>,
}

/// The MSC multiplex (SDC type 0): protection levels of parts A and B, and per stream the part A
/// and part B lengths in bytes per multiplex frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mux {
    pub prot_a: u8,
    pub prot_b: u8,
    pub streams: Vec<(u16, u16)>,
}

/// The station described by FAC and SDC.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Station {
    pub label: String,
    pub language: String,
    pub country: String,
    pub services: Vec<Service>,
    pub mux: Mux,
}

// ---------- FAC (§6.3) ----------

/// FAC service parameters (one service per FAC block, rotating).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FacService {
    pub id: u32,
    pub short_id: u8,
    pub data: bool,
    pub language: u8,
}

/// Fast Access Channel: channel parameters, one service's parameters, CRC-8.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fac {
    /// 0 first frame (AFS index valid), 1 intermediate, 2 last, 3 first (AFS index invalid).
    pub identity: u8,
    pub so: u8,
    pub short_interleave: bool,
    /// 0 = 64-QAM, 3 = 16-QAM (1, 2 = hierarchical 64-QAM, not decoded).
    pub msc_mode: u8,
    /// 0 = 16-QAM, 1 = 4-QAM.
    pub sdc_mode: u8,
    /// Audio services in the high two bits, data services in the low two (0 = 4 audio).
    pub services_code: u8,
    pub service: FacService,
}

/// FAC information bits per block (64 + CRC-8).
pub const FAC_BITS: usize = 72;

impl Fac {
    /// Frame of the super frame this block belongs to.
    pub fn frame_index(&self) -> usize {
        if self.identity == 3 { 0 } else { self.identity as usize }
    }

    /// Number of services in the multiplex.
    pub fn services(&self) -> usize {
        match self.services_code {
            0 | 15 => 4,
            c => ((c >> 2) + (c & 3)).min(4) as usize,
        }
    }

    pub fn to_bits(&self) -> Vec<u8> {
        let mut w = BitWriter::default();
        w.put(0, 1); // base layer
        w.put(self.identity as u64, 2);
        w.put(0, 1); // RM flag: modes A–D
        w.put(self.so as u64, 3);
        w.put(self.short_interleave as u64, 1);
        w.put(self.msc_mode as u64, 2);
        w.put(self.sdc_mode as u64, 1);
        w.put(self.services_code as u64, 4);
        w.put(0, 3 + 1 + 1); // reconfiguration index, toggle, rfu
        let s = &self.service;
        w.put(s.id as u64, 24);
        w.put(s.short_id as u64, 2);
        w.put(0, 1); // audio CA
        w.put(s.language as u64, 4);
        w.put(s.data as u64, 1);
        w.put(0, 5 + 1 + 6); // descriptor, data CA, rfa
        let mut bits = w.into_bits();
        let crc = crc8(&bits);
        bits.extend((0..8).rev().map(|i| (crc >> i) & 1));
        bits
    }

    /// Parses 72 descrambled FAC bits; `None` on a CRC failure or illegal signalling.
    pub fn parse(bits: &[u8]) -> Option<Fac> {
        if bits.len() != FAC_BITS || crc8(&bits[..64]) as u64 != BitReader::new(&bits[64..]).get(8)? {
            return None;
        }
        let mut r = BitReader::new(bits);
        let _base = r.get(1)?;
        let identity = r.get(2)? as u8;
        if r.get(1)? != 0 {
            return None; // mode E
        }
        let so = r.get(3)? as u8;
        let short_interleave = r.get(1)? != 0;
        let msc_mode = r.get(2)? as u8;
        let sdc_mode = r.get(1)? as u8;
        let services_code = r.get(4)? as u8;
        r.get(5)?;
        let id = r.get(24)? as u32;
        let short_id = r.get(2)? as u8;
        r.get(1)?;
        let language = r.get(4)? as u8;
        let data = r.get(1)? != 0;
        Some(Fac {
            identity,
            so,
            short_interleave,
            msc_mode,
            sdc_mode,
            services_code,
            service: FacService { id, short_id, data, language },
        })
    }
}

// ---------- SDC (§6.4) ----------

/// Audio parameters of one service (SDC type 9).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Audio {
    pub stream: u8,
    /// 0 AAC, 3 xHE-AAC (1, 2 CELP/HVXC).
    pub coding: u8,
    pub sbr: bool,
    /// 0 mono, 1 parametric stereo, 2 stereo.
    pub mode: u8,
    pub rate: u8,
    pub text: bool,
    /// The codec-specific configuration after the fixed fields (xHE-AAC: UsacConfig()).
    pub config: Vec<u8>,
}

impl Audio {
    /// The service fields this entity sets.
    fn apply(&self, s: &mut Service) {
        s.stream = self.stream;
        s.sbr = self.coding == 0 && self.sbr;
        s.stereo = self.mode != 0;
        s.ps = self.mode == 1;
        s.text = self.text;
        s.usac_config = if self.coding == 3 { self.config.clone() } else { Vec::new() };
        s.codec = match self.coding {
            0 if s.sbr => Codec::HeAac,
            0 => Codec::Aac,
            3 => Codec::XHeAac,
            _ => Codec::Other,
        };
        let core = match self.coding {
            3 => [9_600, 12_000, 16_000, 19_200, 24_000, 32_000, 38_400, 48_000][self.rate as usize & 7],
            _ => [8_000, 12_000, 16_000, 24_000, 32_000, 48_000, 0, 0][self.rate as usize & 7],
        };
        s.dac_rate = if s.sbr { 2 * core } else { core };
    }
}

/// The SDC contents accumulated over blocks (entities may be spread over several).
#[derive(Clone, Debug, Default)]
pub struct Sdc {
    pub mux: Option<Mux>,
    pub labels: [Option<String>; 4],
    pub audio: [Option<Audio>; 4],
    pub language: Option<(String, String)>,
}

/// Bits of an SDC block: AFS index (4), the data field, CRC-16 (computed over 4 zero bits + the rest).
fn sdc_crc(bits: &[u8]) -> u16 {
    let mut v = vec![0u8; 4];
    v.extend_from_slice(bits);
    crc16(&v)
}

impl Sdc {
    /// Checks the CRC of a descrambled SDC block whose data field is `data_bytes` long and merges
    /// its entities. Returns false on a CRC failure.
    pub fn merge(&mut self, bits: &[u8], data_bytes: usize) -> bool {
        let n = 4 + 8 * data_bytes;
        if bits.len() < n + 16 || sdc_crc(&bits[..n]) as u64 != BitReader::new(&bits[n..]).get(16).unwrap_or(0) {
            return false;
        }
        let bytes = crate::fec::pack(&bits[4..n]);
        let mut p = 0;
        while p + 2 <= bytes.len() && bytes[p..].iter().any(|&b| b != 0) {
            let len = (bytes[p] >> 1) as usize;
            let next = p + 2 + len;
            if next > bytes.len() {
                break;
            }
            let version = bytes[p] & 1;
            let kind = bytes[p + 1] >> 4;
            let mut body: Vec<u8> = (0..4).rev().map(|i| (bytes[p + 1] >> i) & 1).collect();
            body.extend(crate::fec::unpack(&bytes[p + 2..next]));
            if version == 0 {
                self.entity(kind, len, &body);
            }
            p = next;
        }
        true
    }

    /// Parses one current-configuration entity; malformed ones are skipped.
    fn entity(&mut self, kind: u8, len: usize, body: &[u8]) -> Option<()> {
        let mut r = BitReader::new(body);
        match kind {
            0 if len.is_multiple_of(3) && (3..=12).contains(&len) => {
                let (prot_a, prot_b) = (r.get(2)? as u8, r.get(2)? as u8);
                let streams = (0..len / 3).map(|_| Some((r.get(12)? as u16, r.get(12)? as u16))).collect::<Option<_>>()?;
                self.mux = Some(Mux { prot_a, prot_b, streams });
            }
            1 => {
                let short = r.get(2)? as usize;
                r.get(2)?;
                let mut label: Vec<u8> = (0..len).map(|_| r.get(8).map(|b| b as u8)).collect::<Option<_>>()?;
                if label.first().is_some_and(|&b| (1..=15).contains(&b)) {
                    label.remove(0); // text control field
                }
                let label = String::from_utf8_lossy(&label);
                self.labels[short] = Some(label.trim_matches(|c: char| c.is_control() || c.is_whitespace()).to_owned());
            }
            9 => {
                let short = r.get(2)? as usize;
                let stream = r.get(2)? as u8;
                let coding = r.get(2)? as u8;
                let sbr = r.get(1)? != 0;
                let mode = r.get(2)? as u8;
                let rate = r.get(3)? as u8;
                let text = r.get(1)? != 0;
                r.get(1 + 5 + 1)?; // enhancement flag, coder field, rfa
                let config = (2..len).map(|_| r.get(8).map(|b| b as u8)).collect::<Option<_>>()?;
                self.audio[short] = Some(Audio { stream, coding, sbr, mode, rate, text, config });
            }
            12 if len == 5 => {
                r.get(4)?;
                let mut s: Vec<u8> = (0..5).map(|_| r.get(8).map(|b| b as u8)).collect::<Option<_>>()?;
                let country = String::from_utf8_lossy(&s.split_off(3)).trim().to_owned();
                self.language = Some((String::from_utf8_lossy(&s).trim().to_owned(), country));
            }
            _ => {}
        }
        Some(())
    }

    /// The station from the FAC services seen (by short id) and this SDC.
    pub fn station(&self, fac: &[Option<FacService>; 4], count: usize) -> Station {
        let mut services = Vec::new();
        for (short, &f) in fac.iter().enumerate().take(count) {
            let mut s = Service {
                id: f.map_or(0, |f| f.id),
                label: self.labels[short].clone().unwrap_or_default(),
                audio: f.map_or(self.audio[short].is_some(), |f| !f.data),
                codec: Codec::Aac,
                dac_rate: 0,
                sbr: false,
                stereo: false,
                ps: false,
                text: false,
                stream: short as u8,
                usac_config: Vec::new(),
            };
            if let Some(a) = &self.audio[short] {
                a.apply(&mut s);
            }
            services.push(s);
        }
        let (language, country) = self.language.clone().unwrap_or_default();
        let label = services.first().map(|s| s.label.clone()).unwrap_or_default();
        Station { label, language, country, services, mux: self.mux.clone().unwrap_or_default() }
    }
}

/// Builds the SDC block for `st` (AFS index 0, the data field of `data_bytes`, CRC-16), padded with
/// zeros to `info_bits`. Entities that no longer fit are left out.
pub fn sdc_bits(st: &Station, data_bytes: usize, info_bits: usize) -> Vec<u8> {
    let mut data: Vec<u8> = Vec::new();
    let mut entity = |kind: u8, body: BitWriter| {
        let bits = body.into_bits();
        let len = (bits.len() - 4) / 8;
        let mut e = vec![(len << 1) as u8];
        e.extend(crate::fec::pack(&[vec![(kind >> 3) & 1, (kind >> 2) & 1, (kind >> 1) & 1, kind & 1], bits].concat()));
        if data.len() + e.len() <= data_bytes {
            data.extend(e);
        }
    };
    let mut w = BitWriter::default();
    w.put(st.mux.prot_a as u64, 2);
    w.put(st.mux.prot_b as u64, 2);
    for &(a, b) in &st.mux.streams {
        w.put(a as u64, 12);
        w.put(b as u64, 12);
    }
    entity(0, w);
    for (short, s) in st.services.iter().enumerate() {
        let mut w = BitWriter::default();
        w.put(short as u64, 2);
        w.put(0, 2);
        w.bytes(s.label.as_bytes());
        entity(1, w);
        let mut w = BitWriter::default();
        w.put(short as u64, 2);
        w.put(s.stream as u64, 2);
        w.put(if s.codec == Codec::XHeAac { 3 } else { 0 }, 2);
        w.put(s.sbr as u64, 1);
        w.put(if s.ps { 1 } else if s.stereo { 2 } else { 0 }, 2);
        let core = if s.sbr { s.dac_rate / 2 } else { s.dac_rate };
        w.put([8_000, 12_000, 16_000, 24_000].iter().position(|&r| r == core).unwrap_or(1) as u64, 3);
        w.put(s.text as u64, 1);
        w.put(0, 1 + 5 + 1); // enhancement, coder field, rfa
        w.bytes(&s.usac_config);
        entity(9, w);
    }
    let mut w = BitWriter::default();
    w.put(0, 4);
    let pad = |s: &str, n: usize| format!("{s:<n$}").into_bytes()[..n].to_vec();
    w.bytes(&pad(&st.language, 3));
    w.bytes(&pad(&st.country, 2));
    entity(12, w);
    data.resize(data_bytes, 0);

    let mut bits = vec![0u8; 4];
    bits.extend(crate::fec::unpack(&data));
    let crc = sdc_crc(&bits);
    bits.extend((0..16).rev().map(|i| ((crc >> i) & 1) as u8));
    bits.resize(info_bits, 0);
    bits
}

// ---------- AAC audio super frame (§5.3.1) ----------

/// AAC frames per 400 ms super frame for a core sample rate (12 kHz → 5, 24 kHz → 10).
pub fn aac_frames(core_rate: u32) -> Option<usize> {
    match core_rate {
        12_000 => Some(5),
        24_000 => Some(10),
        _ => None,
    }
}

/// Builds an equal-protection AAC super frame from 5 or 10 access units: the 12-bit frame borders
/// (plus 4 padding bits for 10 frames), one CRC byte per frame (left 0), then the access units.
pub fn super_frame(aus: &[Vec<u8>]) -> Vec<u8> {
    let mut w = BitWriter::default();
    let mut border = 0;
    for au in &aus[..aus.len() - 1] {
        border += au.len();
        w.put(border as u64 & 0xfff, 12);
    }
    if aus.len() == 10 {
        w.put(0, 4);
    }
    let mut out = crate::fec::pack(&w.into_bits());
    out.extend(std::iter::repeat_n(0, aus.len()));
    for au in aus {
        out.extend_from_slice(au);
    }
    out
}

/// Splits an AAC super frame of `frames` frames into codec frames (the CRC byte, then the access
/// unit), as faad2's DRM mode takes them. `part_a` bytes of the super frame are higher protected
/// (UEP). `None` on a corrupt header, so the caller can conceal the frame rather than stall.
pub fn super_frame_aus(data: &[u8], frames: usize, part_a: usize) -> Option<Vec<Vec<u8>>> {
    let header = if frames == 5 { 6 } else { 14 };
    if data.len() < header + frames {
        return None;
    }
    let bits = crate::fec::unpack(&data[..header]);
    let mut r = BitReader::new(&bits);
    let payload = data.len() - header - frames;
    let mut lens = Vec::with_capacity(frames);
    let mut prev = 0;
    for _ in 0..frames - 1 {
        // Borders above 4095 carry only their 12 low bits; they always increase.
        let mut b = r.get(12)? as usize;
        while b <= prev && b < payload {
            b += 4096;
        }
        if b <= prev || b >= payload {
            return None;
        }
        lens.push(b - prev);
        prev = b;
    }
    lens.push(payload - prev);
    // UEP: part A holds the header, then each frame's first bytes followed by its CRC; the rest of
    // every frame follows in frame order.
    let shared = part_a.checked_sub(header + frames).map_or(0, |v| v / frames);
    let padding: usize = lens[..frames - 1].iter().map(|&l| shared.saturating_sub(l)).sum();
    let last = lens.last_mut()?;
    *last = last.checked_sub(padding).filter(|&l| l >= shared)?;
    let mut lower = header + frames * (shared + 1);
    let mut out = Vec::with_capacity(frames);
    for (f, &len) in lens.iter().enumerate() {
        let higher = header + f * (shared + 1);
        let hb = len.min(shared);
        let mut au = vec![data[higher + shared]];
        au.extend_from_slice(&data[higher..higher + hb]);
        au.extend_from_slice(data.get(lower..lower + len - hb)?);
        lower += len - hb;
        out.push(au);
    }
    Some(out)
}

// ---------- xHE-AAC (§5.3.1, §5.3.2) ----------

/// Copies an escapedValue(a, b, c) from `r` to `w` bit for bit; returns its value.
fn copy_escaped(r: &mut BitReader, w: &mut BitWriter, a: usize, b: usize, c: usize) -> Option<u64> {
    let mut copy = |n: usize| r.get(n).inspect(|&v| w.put(v, n));
    let mut v = copy(a)?;
    if v == (1 << a) - 1 {
        let add = copy(b)?;
        v += add;
        if add == (1 << b) - 1 {
            v += copy(c)?;
        }
    }
    Some(v)
}

/// The AudioSpecificConfig (object type 42, USAC) for an xHE-AAC service: its SDC type 9 sampling
/// rate and audio mode, and the xHEAACStaticConfig() (§5.3.2 Tables 4–8C) rewritten as the
/// UsacConfig() of ISO/IEC 23003-3, which the DRM form shortens: coreSbrFrameLengthIndex less one in
/// 2 bits, one SCE or CPE by the audio mode without tw_mdct, MPS212 with bsTempShapeConfig as one bit
/// and no bsDecorrConfig. `None` if the static config is cut short or the mode is not mono or stereo.
// shortcut: the loudness extension (UsacConfigExtensionDrm) is dropped; carry it over as a
// loudnessInfoSet() if loudness normalisation is ever wanted.
pub fn xhe_asc(rate: u32, stereo: bool, static_config: &[u8]) -> Option<Vec<u8>> {
    let bits = crate::fec::unpack(static_config);
    let mut r = BitReader::new(&bits);
    let mut w = BitWriter::default();
    // usacSamplingFrequencyIndex (ISO/IEC 23003-3 table of rates; escape 0x1f for another rate).
    const USAC_RATES: [u32; 28] = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350, 0, 0, 57_600, 51_200,
        40_000, 38_400, 34_150, 28_800, 25_600, 20_000, 19_200, 17_075, 14_400, 12_800, 9_600,
    ];
    w.put(31, 5);
    w.put(42 - 32, 6); // audioObjectType 42 (USAC), escaped
    match USAC_RATES[..13].iter().position(|&x| x == rate) {
        Some(i) => w.put(i as u64, 4),
        None => {
            w.put(15, 4);
            w.put(rate as u64, 24);
        }
    }
    let channels = if stereo { 2 } else { 1 };
    w.put(channels, 4);
    // UsacConfig()
    match USAC_RATES.iter().position(|&x| x == rate) {
        Some(i) => w.put(i as u64, 5),
        None => {
            w.put(31, 5);
            w.put(rate as u64, 24);
        }
    }
    let core_sbr = r.get(2)? + 1;
    w.put(core_sbr, 3);
    w.put(channels, 5);
    let sbr = core_sbr >= 2;
    // xHEAACDecoderConfig() → UsacDecoderConfig(): the audio element, then the extension elements.
    let mut body = BitWriter::default();
    body.put(stereo as u64, 2); // ID_USAC_SCE 0 or ID_USAC_CPE 1
    body.put(0, 1); // tw_mdct
    body.put(r.get(1)?, 1); // noiseFilling
    if sbr {
        // SbrConfig(): harmonicSBR, bs_interTes, bs_pvc, start and stop frequency, the two extra flags.
        let head = r.get(13)?;
        body.put(head, 13);
        if head & 2 != 0 {
            body.put(r.get(5)?, 5);
        }
        if head & 1 != 0 {
            body.put(r.get(6)?, 6);
        }
    }
    if stereo && sbr {
        let stereo_config = r.get(2)?;
        body.put(stereo_config, 2);
        if stereo_config > 0 {
            body.put(r.get(6)?, 6); // bsFreqRes, bsFixedGainDMX
            body.put(if r.get(1)? == 1 { 3 } else { 0 }, 2); // bsTempShapeConfig
            body.put(0, 2); // bsDecorrConfig
            body.put(r.get(2)?, 2); // bsHighRateMode, bsPhaseCoding
            let phase = r.get(1)?;
            body.put(phase, 1);
            if phase == 1 {
                body.put(r.get(5)?, 5);
            }
            if stereo_config > 1 {
                body.put(r.get(6)?, 6); // bsResidualBands, bsPseudoLr
            }
        }
    }
    let mut ext = BitWriter::default();
    let n_ext = copy_escaped(&mut r, &mut BitWriter::default(), 2, 4, 8).filter(|&n| n < 15)?;
    for _ in 0..n_ext {
        ext.put(3, 2); // ID_USAC_EXT
        let kind = copy_escaped(&mut r, &mut ext, 4, 8, 16)?;
        let len = copy_escaped(&mut r, &mut ext, 4, 8, 16)?;
        if r.get(1).inspect(|&v| ext.put(v, 1))? == 1 {
            copy_escaped(&mut r, &mut ext, 8, 16, 0)?;
        }
        ext.put(r.get(1)?, 1); // usacExtElementPayloadFrag
        // ID_EXT_ELE_FILL and ID_EXT_ELE_AUDIOPREROLL have no config bytes.
        if kind != 0 && kind != 3 {
            for _ in 0..len {
                ext.put(r.get(8)?, 8);
            }
        }
    }
    w.put(n_ext, 4); // numElements - 1, as escapedValue(4, 8, 16) below 15
    let mut bits = w.into_bits();
    bits.extend(body.into_bits());
    bits.extend(ext.into_bits());
    bits.push(0); // usacConfigExtensionPresent
    Some(crate::fec::pack(&bits))
}

/// The largest xHE-AAC audio frame kept (§5.3.1.3: 6 144 bits per channel, two channels, CRC).
const XHE_MAX_FRAME: usize = 2 * 768 + 2;

/// xHE-AAC audio super frames (§5.3.1.1–5.3.1.3) → audio frames. Frames run on from one super frame
/// into the next, so the unfinished one is kept between calls. Ported from SDRangel
/// `modemdrm/drmaudioframing.cpp` `XHEAACSuperframeParser` (GPL-3.0-or-later), © Jon Beniston, M7RCE.
#[derive(Default)]
pub struct XheFramer {
    pending: Vec<u8>,
    started: bool,
}

impl XheFramer {
    /// One audio super frame; the USAC access units of the audio frames it finishes, `None` for one
    /// whose CRC fails. `None` for a super frame whose header or directory is bad (the frame in
    /// progress is dropped).
    pub fn push(&mut self, sf: &[u8]) -> Option<Vec<Option<Vec<u8>>>> {
        let out = self.parse(sf);
        if out.is_none() {
            *self = Self::default();
        }
        out
    }

    fn parse(&mut self, sf: &[u8]) -> Option<Vec<Option<Vec<u8>>>> {
        let (&h, &crc) = (sf.first()?, sf.get(1)?);
        if crc8(&crate::fec::unpack(&[h])) != crc {
            return None;
        }
        let count = (h >> 4) as usize;
        let dir = sf.len().checked_sub(2 * count).filter(|&d| d >= 2)?;
        let payload = &sf[2..dir];
        let mut out = Vec::new();
        let (mut cursor, mut normal) = (0, false);
        // The directory lists the borders last first.
        for d in sf[dir..].as_chunks::<2>().0.iter().rev() {
            let d = u16::from_be_bytes(*d);
            if (d & 15) as usize != count {
                return None;
            }
            let border = (d >> 4) as usize;
            if border >= 0xFFE {
                // A frame that began in the last 1 or 2 bytes of the previous super frame.
                if normal {
                    return None;
                }
                if !self.started {
                    continue;
                }
                let keep = if border == 0xFFF { 1 } else { 2 };
                let next = self.pending.split_off(self.pending.len().checked_sub(keep)?);
                out.push(self.finish());
                self.pending = next;
                continue;
            }
            if border >= payload.len() || (normal && border <= cursor) {
                return None;
            }
            if self.started {
                self.pending.extend_from_slice(&payload[cursor..border]);
                out.push(self.finish());
            }
            self.started = true;
            (cursor, normal) = (border, true);
        }
        if self.started {
            self.pending.extend_from_slice(&payload[cursor..]);
            if self.pending.len() > XHE_MAX_FRAME + 2 {
                return None;
            }
        }
        Some(out)
    }

    /// The finished frame's access unit if its CRC-16 holds.
    fn finish(&mut self) -> Option<Vec<u8>> {
        let mut f = std::mem::take(&mut self.pending);
        let n = f.len().checked_sub(2).filter(|&n| n <= XHE_MAX_FRAME)?;
        let crc = u16::from_be_bytes([f[n], f[n + 1]]);
        f.truncate(n);
        (crc16(&crate::fec::unpack(&f)) == crc).then_some(f)
    }
}

/// The text message application (§6.5): the last 4 bytes of each audio logical frame. Each segment
/// starts after a piece of four 0xFF bytes: header (toggle, first, last, command flags, field 1,
/// field 2, rfa), up to 16 body bytes and a CRC-16, padded with 0x00 to a whole piece. Up to 8
/// segments make one UTF-8 message.
#[derive(Default)]
pub struct TextMessage {
    /// Bytes of the segment in progress, since its 0xFF marker.
    seg: Option<Vec<u8>>,
    toggle: Option<bool>,
    parts: [Option<Vec<u8>>; 8],
    last: Option<usize>,
    /// The message to show; empty when none (or after the clear command).
    pub text: String,
}

impl TextMessage {
    /// Takes one frame's 4 text bytes.
    pub fn push(&mut self, piece: &[u8]) {
        if piece == [0xFF; 4] {
            self.seg = Some(Vec::new());
            return;
        }
        let Some(seg) = &mut self.seg else { return };
        seg.extend_from_slice(piece);
        // Header, body (field 1 + 1 bytes, none for a command) and CRC.
        let need = if seg[0] & 0x10 != 0 { 4 } else { 2 + (seg[0] & 0x0F) as usize + 1 + 2 };
        if seg.len() >= need {
            let seg = self.seg.take().unwrap_or_default();
            self.segment(&seg[..need]);
        }
    }

    fn segment(&mut self, s: &[u8]) {
        let n = s.len() - 2;
        if crc16(&crate::fec::unpack(&s[..n])) != u16::from_be_bytes([s[n], s[n + 1]]) {
            return;
        }
        let (toggle, first, last, command) = (s[0] & 0x80 != 0, s[0] & 0x40 != 0, s[0] & 0x20 != 0, s[0] & 0x10 != 0);
        if self.toggle != Some(toggle) {
            // A different message: drop the segments of the old one.
            self.toggle = Some(toggle);
            self.parts = Default::default();
            self.last = None;
        }
        if command {
            if s[0] & 0x0F == 1 {
                self.text.clear();
            }
            return;
        }
        // Field 2 of a later segment: rfa bit, then SegNum (0 is reserved).
        let num = if first { 0 } else { (s[1] >> 4 & 7) as usize };
        if !first && num == 0 {
            return;
        }
        self.parts[num] = Some(s[2..n].to_vec());
        if last {
            self.last = Some(num);
        }
        let Some(l) = self.last else { return };
        if self.parts[..=l].iter().all(Option::is_some) {
            // 0x0B ends a headline, 0x1F is a preferred word break.
            let bytes: Vec<u8> = self.parts[..=l]
                .iter()
                .flatten()
                .flatten()
                .filter(|&&b| b != 0x1F)
                .map(|&b| if b == 0x0B { b'\n' } else { b })
                .collect();
            self.text = String::from_utf8_lossy(&bytes).into_owned();
        }
    }
}

/// One text message segment (header and body) as the 4-byte pieces that send it: the 0xFF marker,
/// the segment with its CRC-16, 0x00 padding.
pub fn text_segment(header: [u8; 2], body: &[u8]) -> Vec<[u8; 4]> {
    let mut v = vec![0xFF; 4];
    v.extend_from_slice(&header);
    v.extend_from_slice(body);
    v.extend(crc16(&crate::fec::unpack(&v[4..])).to_be_bytes());
    v.resize(v.len().div_ceil(4) * 4, 0);
    v.as_chunks::<4>().0.to_vec()
}

/// The pieces that send `msg` (at most 8 × 16 bytes) as one text message.
pub fn text_pieces(msg: &str, toggle: bool) -> Vec<[u8; 4]> {
    let chunks: Vec<&[u8]> = msg.as_bytes().chunks(16).take(8).collect();
    let n = chunks.len();
    chunks
        .iter()
        .enumerate()
        .flat_map(|(i, body)| {
            let (first, last) = (i == 0, i + 1 == n);
            let h0 = (toggle as u8) << 7 | (first as u8) << 6 | (last as u8) << 5 | (body.len() as u8 - 1);
            text_segment([h0, if first { 0xF0 } else { (i as u8) << 4 }], body)
        })
        .collect()
}
