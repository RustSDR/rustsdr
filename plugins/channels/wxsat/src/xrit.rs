//! xRIT files (CGMS LRIT/HRIT Global Specification; GOES-R HRIT): each virtual channel and APID
//! carries one file at a time in CCSDS source packets. The first packet (sequence flag 1, or 3 for a
//! file in one packet) starts with a 10-byte transport header; every packet ends with a CRC-16
//! (CCITT, start 0xFFFF). The file is a chain of header records (type, 16-bit length, …) — primary
//! (0), image structure (1), annotation (4, the file name), NOAA (129, the compression), Rice (131)
//! — then the data. GOES Rice-compresses images one line per packet. Follows SatDump
//! `xrit/transport/xrit_demux.cpp`, `xrit/xrit_file.h`, `goes/hrit/lrit_header.h` and
//! `module_goes_lrit_data_decoder.cpp` (GPL-3.0).

use crate::rice;
use std::collections::HashMap;

/// A received file.
pub struct File {
    /// From the annotation record, else made from the channel and APID.
    pub name: String,
    pub file_type: u8,
    /// Bytes after the headers (an image's pixels after Rice decoding).
    pub size: usize,
    /// An 8-bit image: width, height and grey pixels.
    pub image: Option<(usize, usize, Vec<u8>)>,
}

/// Parsed header records.
#[derive(Default)]
struct Headers {
    file_type: u8,
    len: usize,
    /// Bits per pixel, columns, lines, compression flag.
    image: Option<(u8, usize, usize, u8)>,
    name: Option<String>,
    noaa_compression: Option<u8>,
    /// Pixels per block and whether the predictor is on.
    rice: Option<(usize, bool)>,
}

impl Headers {
    fn parse(d: &[u8]) -> Option<Self> {
        if d.len() < 16 || d[0] != 0 {
            return None;
        }
        let len = u32::from_be_bytes([d[4], d[5], d[6], d[7]]) as usize;
        let mut h = Headers { file_type: d[3], len, ..Default::default() };
        let mut i = 0;
        while i + 3 <= len.min(d.len()) {
            let n = u16::from_be_bytes([d[i + 1], d[i + 2]]) as usize;
            let r = d.get(i..i + n).filter(|_| n >= 3)?;
            match r[0] {
                1 if n >= 9 => h.image = Some((r[3], u16::from_be_bytes([r[4], r[5]]) as usize, u16::from_be_bytes([r[6], r[7]]) as usize, r[8])),
                4 => h.name = Some(String::from_utf8_lossy(&r[3..]).trim_end_matches('\0').trim().to_string()),
                129 if n >= 14 => h.noaa_compression = Some(r[13]),
                // szip option bits: 32 = nearest-neighbour predictor.
                131 if n >= 6 => h.rice = Some((r[5] as usize, u16::from_be_bytes([r[3], r[4]]) & 32 != 0)),
                _ => {}
            }
            i += n;
        }
        (d.len() >= len).then_some(h)
    }

    /// Columns of a Rice-compressed 8-bit image, and its block size and predictor.
    fn rice_line(&self) -> Option<(usize, usize, bool)> {
        let (bpp, cols, _, comp) = self.image?;
        let (block, nn) = self.rice.unwrap_or((16, true));
        (bpp == 8 && comp == 1 && self.noaa_compression == Some(1) && cols > 0).then_some((cols, block, nn))
    }
}

struct Wip {
    data: Vec<u8>,
    headers: Option<Headers>,
}

/// Files being put together, per virtual channel and APID.
#[derive(Default)]
pub struct Demux {
    wip: HashMap<(u8, u16), Wip>,
}

impl Demux {
    /// One source packet (primary header included) of virtual channel `vcid`; a file when it ends.
    pub fn packet(&mut self, vcid: u8, p: &[u8]) -> Option<File> {
        let apid = u16::from_be_bytes([p[0] & 7, p[1]]);
        if apid == 2047 || p.len() < 9 {
            return None;
        }
        let key = (vcid, apid);
        let body = &p[6..p.len() - 2];
        if sdr_dsp::crc::crc16(body, 0x1021, 0xFFFF) != u16::from_be_bytes([p[p.len() - 2], p[p.len() - 1]]) {
            // shortcut: a damaged packet drops its file; filling the missing image lines would keep it.
            self.wip.remove(&key);
            return None;
        }
        let flag = p[2] >> 6;
        if flag & 1 == 1 {
            // First or only packet: transport header (file counter, length), then the headers.
            let data = body.get(10..)?.to_vec();
            // shortcut: headers are read from the first packet only (they always fit there in GOES).
            let headers = Headers::parse(&data);
            self.wip.insert(key, Wip { data, headers });
        } else {
            let w = self.wip.get_mut(&key)?;
            match w.headers.as_ref().and_then(Headers::rice_line) {
                // shortcut: one scan line per packet, as GOES sends.
                Some((cols, block, nn)) => w.data.extend(rice::decode_line(body, cols, block, nn)?),
                None => w.data.extend_from_slice(body),
            }
        }
        if flag & 2 == 0 {
            return None;
        }
        let w = self.wip.remove(&key)?;
        let h = w.headers?;
        let data = w.data.get(h.len..)?;
        let image = h.image.and_then(|(bpp, cols, lines, comp)| {
            let rows = (data.len() / cols.max(1)).min(lines);
            (bpp == 8 && (comp == 0 || h.rice_line().is_some()) && rows > 0).then(|| (cols, rows, data[..cols * rows].to_vec()))
        });
        Some(File {
            name: h.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| format!("vc{vcid}-apid{apid}")),
            file_type: h.file_type,
            size: data.len(),
            image,
        })
    }
}

/// Transmitter side, for tests: the source packets of one file.
#[cfg(test)]
pub mod synth {
    /// Header records for an image of `cols` × `lines`, Rice-compressed when `rice`, named `name`.
    pub fn image_headers(name: &str, cols: usize, lines: usize, rice: bool) -> Vec<u8> {
        let mut recs = Vec::new();
        recs.push([vec![1, 0, 9, 8], (cols as u16).to_be_bytes().to_vec(), (lines as u16).to_be_bytes().to_vec(), vec![rice as u8]].concat());
        recs.push([vec![4], ((3 + name.len()) as u16).to_be_bytes().to_vec(), name.as_bytes().to_vec()].concat());
        recs.push([vec![129, 0, 14], b"NOAA".to_vec(), vec![0, 1, 0, 1, 0, 0, rice as u8]].concat());
        if rice {
            recs.push(vec![131, 0, 7, 0, 49, 16, 1]);
        }
        let len: usize = 16 + recs.iter().map(Vec::len).sum::<usize>();
        let mut h = vec![0, 0, 16, 0];
        h.extend((len as u32).to_be_bytes());
        h.extend(((cols * lines * 8) as u64).to_be_bytes());
        recs.into_iter().for_each(|r| h.extend(r));
        h
    }

    /// Packets (APID `apid`): the headers in the first, then one per chunk of `data`.
    pub fn packets(apid: u16, headers: &[u8], chunks: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        let n = chunks.len() + 1;
        for (i, body) in std::iter::once([vec![0; 10], headers.to_vec()].concat()).chain(chunks.iter().cloned()).enumerate() {
            let flag: u8 = match (i, n) {
                (_, 1) => 3,
                (0, _) => 1,
                (i, n) if i == n - 1 => 2,
                _ => 0,
            };
            let crc = sdr_dsp::crc::crc16(&body, 0x1021, 0xFFFF);
            out.extend([(apid >> 8) as u8 | 0x08, apid as u8, flag << 6 | (i >> 8) as u8 & 0x3F, i as u8]);
            out.extend(((body.len() + 2 - 1) as u16).to_be_bytes());
            out.extend(body);
            out.extend(crc.to_be_bytes());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(stream: &[u8]) -> Vec<&[u8]> {
        let mut v = Vec::new();
        let mut i = 0;
        while i < stream.len() {
            let n = 7 + u16::from_be_bytes([stream[i + 4], stream[i + 5]]) as usize;
            v.push(&stream[i..i + n]);
            i += n;
        }
        v
    }

    fn picture(cols: usize, lines: usize) -> Vec<Vec<u8>> {
        (0..lines).map(|y| (0..cols).map(|x| ((x / 4 + y * 3) % 200) as u8 + 20).collect()).collect()
    }

    #[test]
    fn rice_image_file() {
        let pic = picture(100, 6);
        let lines: Vec<Vec<u8>> = pic.iter().map(|l| rice::encode_line(l, 16)).collect();
        let stream = synth::packets(33, &synth::image_headers("GOES19-ABI-FD-CH13.lrit", 100, 6, true), &lines);
        let mut d = Demux::default();
        let files: Vec<File> = split(&stream).into_iter().filter_map(|p| d.packet(2, p)).collect();
        assert_eq!(files.len(), 1);
        let f = &files[0];
        assert_eq!((f.name.as_str(), f.file_type, f.size), ("GOES19-ABI-FD-CH13.lrit", 0, 600));
        assert_eq!(f.image.as_ref().map(|i| (i.0, i.1)), Some((100, 6)));
        assert_eq!(f.image.as_ref().unwrap().2, pic.concat());
    }

    #[test]
    fn plain_file_in_one_packet_and_a_damaged_one() {
        let pic = picture(10, 2);
        let headers = synth::image_headers("small", 10, 2, false);
        let one = synth::packets(5, &[headers.clone(), pic.concat()].concat(), &[]);
        let f = Demux::default().packet(0, &one).expect("a file");
        assert_eq!(f.image.map(|i| i.2), Some(pic.concat()));
        // A flipped bit fails the CRC: the file is dropped, the next one comes through.
        let stream = synth::packets(5, &headers, &pic);
        let mut bad = stream.clone();
        bad[30] ^= 1;
        let mut d = Demux::default();
        assert!(split(&bad).into_iter().filter_map(|p| d.packet(0, p)).next().is_none());
        assert_eq!(split(&stream).into_iter().filter_map(|p| d.packet(0, p)).count(), 1);
        // A continuation with no start: nothing.
        assert!(Demux::default().packet(0, split(&stream)[1]).is_none());
    }
}
