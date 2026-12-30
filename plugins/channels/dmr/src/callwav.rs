//! Each digital voice call as its own WAV file (8 kHz, 16-bit mono), as dsd-fme saves them:
//! named after the UTC start, protocol, DMR slot, talkgroup or called radio and caller. A file
//! is created when the call starts, grows with each decoded frame and gets its sizes when the
//! call ends. Encrypted and locked-out calls are not saved (their speech is never decoded).

use crate::Digital;
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;

struct Call {
    key: (String, u8),
    who: (u32, u32),
    file: File,
    bytes: u32,
}

impl Call {
    /// Fills in the RIFF and data sizes.
    fn finish(mut self) {
        let mut patch = |at: u64, v: u32| self.file.seek(SeekFrom::Start(at)).and_then(|_| self.file.write_all(&v.to_le_bytes()));
        // A failed patch leaves a file other programs read up to its real end.
        _ = patch(4, 36 + self.bytes);
        _ = patch(40, self.bytes);
    }
}

pub(crate) struct CallWavs {
    pub dir: PathBuf,
    open: Vec<Call>,
}

/// `YYYYMMDD-HHMMSS` of a UTC time (days to civil date, proleptic Gregorian).
fn stamp(utc: f64) -> String {
    let secs = utc.floor() as i64;
    let (days, sod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = z.div_euclid(146_097) * 400 + yoe + (m <= 2) as i64;
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", sod / 3600, sod / 60 % 60, sod % 60)
}

/// A callsign as a safe file name part.
fn clean(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

impl CallWavs {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), open: Vec::new() }
    }

    /// The file name of call `d` started at `utc`.
    fn name(d: &Digital, utc: f64) -> String {
        let slot = d.slot.map(|s| format!("_slot{s}")).unwrap_or_default();
        let to = match (&d.dst_call, d.call.as_str()) {
            (Some(c), _) => format!("_to{}", clean(c)),
            (None, "group") => format!("_TG{}", d.dst),
            (None, _) => format!("_to{}", d.dst),
        };
        let from = d.src_call.as_deref().map_or_else(|| d.src.to_string(), clean);
        format!("{}_{}{slot}{to}_from{from}", stamp(utc), clean(&d.protocol))
    }

    /// Call `d` is under way: its file is created unless it is open already (another call open
    /// on its slot is closed first).
    pub fn start(&mut self, d: &Digital, utc: f64) -> std::io::Result<()> {
        let key = (d.protocol.clone(), d.slot.unwrap_or(0));
        if self.open.iter().any(|c| c.key == key && c.who == (d.src, d.dst)) {
            return Ok(());
        }
        self.close(&key);
        std::fs::create_dir_all(&self.dir)?;
        let base = Self::name(d, utc);
        // Never overwrite: a second call in the same second gets a number.
        let mut file = None;
        for n in 1..100 {
            let name = if n == 1 { format!("{base}.wav") } else { format!("{base}-{n}.wav") };
            match OpenOptions::new().write(true).create_new(true).open(self.dir.join(name)) {
                Ok(f) => {
                    file = Some(f);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        let mut file = file.ok_or(std::io::ErrorKind::AlreadyExists)?;
        let rate = sdr_vocoder::RATE as u32;
        let mut header = Vec::with_capacity(44);
        for part in [
            &b"RIFF"[..], &36u32.to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &1u16.to_le_bytes(),
            &rate.to_le_bytes(), &(2 * rate).to_le_bytes(), &2u16.to_le_bytes(), &16u16.to_le_bytes(), b"data", &0u32.to_le_bytes(),
        ] {
            header.extend_from_slice(part);
        }
        file.write_all(&header)?;
        self.open.push(Call { key, who: (d.src, d.dst), file, bytes: 0 });
        Ok(())
    }

    /// One decoded frame of 8 kHz speech of `protocol` on `slot` (0 when it has none).
    pub fn write(&mut self, protocol: &str, slot: u8, pcm: &[i16]) {
        if let Some(c) = self.open.iter_mut().find(|c| (c.key.0.as_str(), c.key.1) == (protocol, slot)) {
            let data: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
            if c.file.write_all(&data).is_ok() {
                c.bytes += data.len() as u32;
            }
        }
    }

    /// Call `d` ended: its file is finished and closed.
    pub fn end(&mut self, d: &Digital) {
        let key = (d.protocol.clone(), d.slot.unwrap_or(0));
        if self.open.iter().any(|c| c.key == key && c.who == (d.src, d.dst)) {
            self.close(&key);
        }
    }

    fn close(&mut self, key: &(String, u8)) {
        if let Some(i) = self.open.iter().position(|c| &c.key == key) {
            self.open.swap_remove(i).finish();
        }
    }

    /// Calls with a file open now.
    #[cfg(test)]
    pub fn open_calls(&self) -> usize {
        self.open.len()
    }
}

impl Drop for CallWavs {
    fn drop(&mut self) {
        self.open.drain(..).for_each(Call::finish);
    }
}

/// Wall-clock UTC seconds now.
pub(crate) fn utc_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_opens_its_file_and_its_end_closes_it() {
        let dir = std::env::temp_dir().join(format!("rustsdr-callwav-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&dir);
        let mut w = CallWavs::new(&dir);
        let call = Digital { protocol: "DMR".into(), kind: "voice_start".into(), slot: Some(2), call: "group".into(), src: 2_620_123, dst: 262, ..Default::default() };
        // One hour, two minutes and three seconds into the Unix epoch.
        let utc = 3723.0;
        w.start(&call, utc).unwrap();
        w.start(&call, utc + 1.0).unwrap();
        assert_eq!(w.open_calls(), 1);
        let path = w.dir.join("19700101-010203_DMR_slot2_TG262_from2620123.wav");
        assert!(path.exists());
        w.write("DMR", 2, &[1, -2, 3]);
        w.write("DMR", 1, &[9; 10]);
        // Another call's end leaves it open.
        w.end(&Digital { src: 5, ..call.clone() });
        assert_eq!(w.open_calls(), 1);
        w.end(&call);
        assert_eq!(w.open_calls(), 0);
        let wav = std::fs::read(&path).unwrap();
        assert_eq!(wav.len(), 44 + 6);
        assert_eq!((&wav[..4], &wav[4..8], &wav[40..44]), (&b"RIFF"[..], &42u32.to_le_bytes()[..], &6u32.to_le_bytes()[..]));
        assert_eq!(&wav[44..], &[1, 0, 0xFE, 0xFF, 3, 0]);
        // The same call again in the same second gets its own file; callsigns name it.
        w.start(&call, utc).unwrap();
        let ysf = Digital { protocol: "YSF".into(), src_call: Some("OZ1/ABC".into()), dst_call: Some("ALL".into()), ..Default::default() };
        w.start(&ysf, utc).unwrap();
        drop(w);
        assert!(dir.join("19700101-010203_DMR_slot2_TG262_from2620123-2.wav").exists());
        assert!(dir.join("19700101-010203_YSF_toALL_fromOZ1ABC.wav").exists());
        _ = std::fs::remove_dir_all(&dir);
    }
}
