//! The Galileo E1-B primary codes. They are 50 tabulated 4092-chip "memory codes" that cannot be
//! generated, published by the European Union in the Galileo OS SIS ICD as a file attached to the
//! PDF (`C7_E1B.txt`). The ICD's terms allow using and copying them for receivers but not
//! passing that right on, so RustSDR never ships them: [`download`] fetches the ICD from the
//! European GNSS Service Centre when the user asks, takes out the attachment, and keeps it in the
//! settings folder.

use std::path::{Path, PathBuf};

/// The ICD currently in force, as the European GNSS Service Centre publishes it.
pub const ICD_URL: &str = "https://www.gsc-europa.eu/sites/default/files/sites/all/files/Galileo_OS_SIS_ICD_in_force.pdf";
/// About the size of the PDF, for progress text.
pub const APPROX_BYTES: u64 = 5_000_000;
const CODES: usize = 50;
const CHIPS: usize = 4092;
const FILE: &str = "C7_E1B.txt";

/// Where the codes are kept: `<config>/galileo/C7_E1B.txt`.
pub fn path(config: &Path) -> PathBuf {
    config.join("galileo").join(FILE)
}

/// Parses the ICD attachment: one line per code, `E1B__Code_No_NN;` and 1023 hex digits (four
/// chips each, ICD Annex C.2). Returns the 50 hex strings, PRN 1 first, or `None` unless all 50
/// are there and well formed.
pub fn parse(text: &str) -> Option<Vec<String>> {
    let mut codes = vec![String::new(); CODES];
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (name, hex) = line.split_once(';')?;
        let n: usize = name.strip_prefix("E1B__Code_No_")?.parse().ok()?;
        let ok = hex.len() == CHIPS / 4 && hex.bytes().all(|b| b.is_ascii_hexdigit());
        if !(1..=CODES).contains(&n) || !ok || !codes[n - 1].is_empty() {
            return None;
        }
        codes[n - 1] = hex.to_owned();
    }
    codes.iter().all(|c| !c.is_empty()).then_some(codes)
}

/// The downloaded codes, if any.
pub fn load(config: &Path) -> Option<Vec<String>> {
    parse(&std::fs::read_to_string(path(config)).ok()?)
}

/// Finds the E1-B attachment in the ICD PDF: the one compressed stream that inflates to text
/// starting with `E1B__Code_No_01;`. Scanning the streams avoids a PDF parser.
#[cfg(not(target_arch = "wasm32"))]
pub fn extract(pdf: &[u8]) -> Option<String> {
    use std::io::Read;
    const START: &[u8] = b"E1B__Code_No_01;";
    let mut from = 0;
    while let Some(i) = find(&pdf[from..], b"stream") {
        let mut s = from + i + 6;
        from = s;
        if pdf.get(s) == Some(&b'\r') {
            s += 1;
        }
        if pdf.get(s) != Some(&b'\n') {
            continue;
        }
        let mut z = flate2::read::ZlibDecoder::new(&pdf[s + 1..]);
        let mut head = [0u8; START.len()];
        if z.read_exact(&mut head).is_err() || head != START {
            continue;
        }
        let mut rest = Vec::new();
        // The table is about 52 KB; stop well before anything unreasonable.
        z.take(1 << 20).read_to_end(&mut rest).ok()?;
        let mut text = START.to_vec();
        text.extend(rest);
        return String::from_utf8(text).ok();
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Downloads the ICD, checks the E1-B codes in it and saves them (with a note of their source and
/// terms) under `config`. Returns how many codes were saved.
#[cfg(not(target_arch = "wasm32"))]
pub fn download(config: &Path) -> Result<usize, String> {
    let pdf = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(30))
        .timeout(std::time::Duration::from_secs(120))
        .user_agent("rustsdr")
        .build()
        .and_then(|c| c.get(ICD_URL).send())
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.bytes())
        .map_err(|e| format!("Galileo ICD: {e}"))?;
    let text = extract(&pdf).ok_or("Galileo ICD: the E1-B code attachment was not found in the PDF")?;
    let n = parse(&text).ok_or("Galileo ICD: the E1-B code attachment is not 50 codes of 4092 chips")?.len();
    let file = path(config);
    let dir = file.parent().expect("has a folder");
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, &text).and_then(|_| std::fs::rename(&tmp, &file)).map_err(|e| e.to_string())?;
    let note = format!(
        "{FILE} is the E1-B primary code attachment of the Galileo Open Service Signal-In-Space ICD,\n\
         downloaded from {ICD_URL}.\n\
         © European Union. Its use is subject to the ICD's Terms of Use and Annex H; it is not part of\n\
         RustSDR and is not covered by RustSDR's licence. Do not redistribute it.\n"
    );
    std::fs::write(dir.join("SOURCE.txt"), note).map_err(|e| e.to_string())?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic table in the ICD's format (not the real codes).
    fn table() -> String {
        (1..=CODES)
            .map(|n| format!("E1B__Code_No_{n:02};{}\n", format!("{:X}", n % 16).repeat(CHIPS / 4)))
            .collect()
    }

    #[test]
    fn parses_fifty_codes_in_prn_order() {
        let codes = parse(&table()).expect("parsed");
        assert_eq!(codes.len(), 50);
        assert!(codes[2].starts_with("333"));
        assert!(parse(&table().replace("E1B__Code_No_07;7", "E1B__Code_No_07;G")).is_none());
        assert!(parse(&table().replace("E1B__Code_No_07;", "E1B__Code_No_77;")).is_none());
        assert!(parse(&table().lines().take(49).collect::<Vec<_>>().join("\n")).is_none());
    }

    /// A PDF-like file whose table sits in a compressed stream among others is found by its start.
    #[test]
    fn extracts_the_table_from_compressed_streams() {
        use std::io::Write;
        let z = |b: &[u8]| {
            let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(b).unwrap();
            e.finish().unwrap()
        };
        let mut pdf = b"%PDF-1.7\n1 0 obj <</Filter/FlateDecode>>stream\r\n".to_vec();
        pdf.extend(z(b"BT (E1B) Tj ET"));
        pdf.extend(b"\nendstream\nendobj\n2 0 obj <</Type/EmbeddedFile/Filter/FlateDecode>>stream\n");
        pdf.extend(z(table().as_bytes()));
        pdf.extend(b"\nendstream\nendobj\n");
        assert_eq!(extract(&pdf).as_deref(), Some(table().as_str()));
    }

    /// Live: downloads the ICD in force and finds the 50 codes. Run with
    /// `cargo test -p sdr-galileo -- --ignored`.
    #[test]
    #[ignore = "downloads about 5 MB from gsc-europa.eu"]
    fn real_download() {
        let dir = std::env::temp_dir().join(format!("rustsdr-galileo-{}", std::process::id()));
        assert_eq!(download(&dir), Ok(50));
        assert_eq!(load(&dir).map(|c| c.len()), Some(50));
        _ = std::fs::remove_dir_all(&dir);
    }
}
