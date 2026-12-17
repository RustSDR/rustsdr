//! Programme associated data (EN 300 401 §7.4): F-PAD, short and variable-size X-PAD with contents
//! indicators, the dynamic label (DLS) data groups, and MOT data groups (AppTy 1 length indicator,
//! 12/13 data group; see `mot`). Also builds PAD for the test modulator.

use crate::fec::{crc_ok, crc16};
use crate::fic::text;

/// X-PAD lengths of the variable-size contents indicator's length code.
const CI_LEN: [usize; 8] = [4, 6, 8, 12, 16, 24, 32, 48];

#[derive(Default)]
pub struct Pad {
    /// Application type and length of the previous X-PAD field (for fields without contents indicator).
    prev_app: u8,
    prev_len: usize,
    /// DLS data group being collected; `None` when no group is open.
    group: Option<Vec<u8>>,
    toggle: Option<bool>,
    charset: u8,
    segs: [Option<Vec<u8>>; 8],
    last: Option<usize>,
    pub label: String,
    /// MOT: the data group length indicator being collected, the length it announced, and the
    /// MSC data group being collected with its length.
    len_buf: Vec<u8>,
    pending_len: Option<usize>,
    mot: Option<(usize, Vec<u8>)>,
    /// Complete MOT data groups, for the caller to take.
    pub mot_groups: Vec<Vec<u8>>,
}

impl Pad {
    /// One PAD field. `xpad` ends right before the F-PAD (MPEG: before the ScF-CRC) and holds the
    /// X-PAD in transmitted (reversed) order at its end; `exact` says that all of `xpad` is X-PAD
    /// (DAB+), so a field without contents indicator spans it whole. Returns a new dynamic label.
    pub fn feed(&mut self, xpad: &[u8], fpad: [u8; 2], exact: bool) -> Option<String> {
        if fpad[0] >> 6 != 0 {
            return None;
        }
        let ci = fpad[1] & 2 != 0;
        let x: Vec<u8> = xpad.iter().rev().copied().collect();
        // (application type, bytes, arrived with its own contents indicator)
        let mut subfields: Vec<(u8, &[u8], bool)> = Vec::new();
        match (fpad[0] >> 4) & 3 {
            1 if x.len() >= 4 => {
                if ci {
                    subfields.push((x[0] & 31, &x[1..4], true));
                } else {
                    subfields.push((cont(self.prev_app), &x[..4], false));
                }
                self.prev_len = 4;
            }
            2 if ci => {
                let mut list = Vec::new();
                let mut i = 0;
                while i < x.len().min(4) {
                    let b = x[i];
                    i += 1;
                    if b & 31 == 0 {
                        break;
                    }
                    list.push((b & 31, CI_LEN[(b >> 5) as usize]));
                }
                for (app, len) in list {
                    let Some(d) = x.get(i..i + len) else { break };
                    subfields.push((app, d, true));
                    i += len;
                }
                self.prev_len = i;
            }
            2 => {
                let len = if exact { x.len() } else { self.prev_len };
                if let Some(d) = x.get(..len) {
                    subfields.push((cont(self.prev_app), d, false));
                }
            }
            _ => return None,
        }
        let mut out = None;
        for (app, d, with_ci) in subfields {
            self.prev_app = app;
            match app {
                1 | 12 | 13 => {
                    self.mot_feed(app, d, with_ci);
                    continue;
                }
                2 => self.group = Some(d.to_vec()),
                3 => match &mut self.group {
                    Some(g) => g.extend_from_slice(d),
                    None => continue,
                },
                _ => continue,
            }
            if let Some(l) = self.group_done() {
                out = Some(l);
            }
        }
        out
    }

    /// MOT in X-PAD (EN 300 401 §7.4.5.1): a 4-byte length indicator (AppTy 1, CRC-checked) announces
    /// the MSC data group that follows in AppTy 12 and continues in 13; the rest of its last
    /// sub-field is padding.
    fn mot_feed(&mut self, app: u8, d: &[u8], with_ci: bool) {
        match app {
            1 => {
                if with_ci {
                    self.len_buf.clear();
                    self.mot = None; // a new length indicator abandons a half-built group
                }
                self.len_buf.extend_from_slice(d);
                if self.len_buf.len() >= 4 {
                    let b = std::mem::take(&mut self.len_buf);
                    if crc_ok(&b[..4]) {
                        self.pending_len = Some((((b[0] & 0x3F) as usize) << 8) | b[1] as usize);
                    }
                }
            }
            12 => self.mot = self.pending_len.take().map(|l| (l, d.to_vec())),
            _ => {
                if let Some((_, g)) = &mut self.mot {
                    g.extend_from_slice(d);
                }
            }
        }
        if let Some((l, g)) = &self.mot
            && g.len() >= *l
        {
            let (l, mut g) = self.mot.take().expect("checked");
            g.truncate(l);
            self.mot_groups.push(g);
        }
    }

    /// Checks whether the open data group is complete; handles it if so.
    fn group_done(&mut self) -> Option<String> {
        let g = self.group.as_ref()?;
        if g.len() < 2 {
            return None;
        }
        let (c, cmd) = (g[0] & 0x10 != 0, g[0] & 15);
        let total = match (c, cmd) {
            (false, n) => 2 + n as usize + 1 + 2,
            (true, 2) => 2 + (g[1] & 15) as usize + 1 + 2,
            (true, _) => 4,
        };
        if g.len() < total {
            return None;
        }
        let g = self.group.take()?;
        let g = &g[..total];
        if !crc_ok(g) {
            return None;
        }
        if c {
            if cmd == 1 && !self.label.is_empty() {
                self.label.clear();
                return Some(String::new());
            }
            return None;
        }
        let toggle = g[0] & 0x80 != 0;
        if self.toggle != Some(toggle) {
            self.toggle = Some(toggle);
            self.segs = Default::default();
            self.last = None;
        }
        let (first, last) = (g[0] & 0x40 != 0, g[0] & 0x20 != 0);
        let seg = if first {
            self.charset = g[1] >> 4;
            0
        } else {
            ((g[1] >> 4) & 7) as usize
        };
        self.segs[seg] = Some(g[2..total - 2].to_vec());
        if last {
            self.last = Some(seg);
        }
        let n = self.last?;
        if self.segs[..=n].iter().any(Option::is_none) {
            return None;
        }
        let bytes: Vec<u8> = self.segs[..=n]
            .iter()
            .flatten()
            .flatten()
            .copied()
            .collect();
        let label = text(self.charset, &bytes).trim().to_string();
        (label != self.label).then(|| {
            self.label = label.clone();
            label
        })
    }
}

/// A field without contents indicator continues the previous one's data group.
fn cont(app: u8) -> u8 {
    match app {
        2 => 3,
        12 => 13,
        a => a,
    }
}

/// Dynamic label segments (X-PAD data groups) for an ASCII `text` of up to 128 characters.
pub fn dls_groups(text: &str, toggle: bool) -> Vec<Vec<u8>> {
    let bytes: Vec<u8> = text.bytes().take(128).collect();
    let n = bytes.len().div_ceil(16);
    bytes
        .chunks(16)
        .enumerate()
        .map(|(i, chunk)| {
            let mut g = vec![
                ((toggle as u8) << 7)
                    | (((i == 0) as u8) << 6)
                    | (((i + 1 == n) as u8) << 5)
                    | (chunk.len() as u8 - 1),
                if i == 0 { 0 } else { (i as u8) << 4 },
            ];
            g.extend_from_slice(chunk);
            let c = crc16(&g);
            g.extend(c.to_be_bytes());
            g
        })
        .collect()
}

/// PAD fields (X-PAD in transmitted order, then the two F-PAD bytes) carrying `groups` as DLS in
/// 16-byte variable-size X-PAD sub-fields, one per audio frame.
pub fn pad_fields(groups: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for g in groups {
        for (i, chunk) in g.chunks(16).enumerate() {
            let app = if i == 0 { 2 } else { 3 };
            let mut x = vec![(4 << 5) | app, 0];
            x.extend_from_slice(chunk);
            x.resize(18, 0);
            x.reverse();
            x.extend([0b0010_0000, 0b0000_0010]);
            out.push(x);
        }
    }
    out
}

/// PAD fields carrying MOT data `groups` in variable-size X-PAD: per group a length indicator
/// (AppTy 1) and the first 32 bytes (AppTy 12), then 32-byte continuations (AppTy 13).
pub fn mot_pad_fields(groups: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for g in groups {
        let li = (g.len() as u16).to_be_bytes();
        let c = crc16(&li);
        for (i, chunk) in g.chunks(32).enumerate() {
            let mut x = if i == 0 {
                let mut x = vec![1, (6 << 5) | 12, 0];
                x.extend(li);
                x.extend(c.to_be_bytes());
                x
            } else {
                vec![(6 << 5) | 13, 0]
            };
            let n = x.len() + 32;
            x.extend_from_slice(chunk);
            x.resize(n, 0);
            x.reverse();
            x.extend([0b0010_0000, 0b0000_0010]);
            out.push(x);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dls_through_variable_xpad() {
        let msg = "Now playing: a 1 kHz tone from RustSDR";
        let mut pad = Pad::default();
        let mut got = None;
        for f in pad_fields(&dls_groups(msg, false)) {
            let (x, fp) = f.split_at(f.len() - 2);
            if let Some(l) = pad.feed(x, [fp[0], fp[1]], true) {
                got = Some(l);
            }
        }
        assert_eq!(got.as_deref(), Some(msg));
    }

    #[test]
    fn short_xpad_with_continuation() {
        let msg = "Short X-PAD text";
        let g = dls_groups(msg, true).concat();
        let mut pad = Pad::default();
        let mut got = None;
        for (i, chunk) in [&g[..3]].into_iter().chain(g[3..].chunks(4)).enumerate() {
            let mut x: Vec<u8> = if i == 0 {
                [&[2u8][..], chunk].concat()
            } else {
                chunk.to_vec()
            };
            x.resize(4, 0);
            x.reverse();
            // Some audio bytes in front, as in an MPEG frame.
            let field = [vec![0xAA; 10], x].concat();
            if let Some(l) = pad.feed(&field, [0x10, if i == 0 { 2 } else { 0 }], false) {
                got = Some(l);
            }
        }
        assert_eq!(got.as_deref(), Some(msg));
    }
}
