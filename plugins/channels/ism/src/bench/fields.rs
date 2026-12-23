//! Fields of a group's messages: marked by hand or found from the burst table, shown as decimal,
//! hex, BCD or text. Positions are burst-table columns, so they hold for every lined-up message.

use super::{Table, bytes, crc::Found};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Preamble,
    Sync,
    Length,
    Address,
    Sequence,
    Checksum,
    Data,
}

impl Kind {
    pub const ALL: [Kind; 7] = [Kind::Preamble, Kind::Sync, Kind::Length, Kind::Address, Kind::Sequence, Kind::Checksum, Kind::Data];
    pub fn name(self) -> &'static str {
        match self {
            Kind::Preamble => "Preamble",
            Kind::Sync => "Sync",
            Kind::Length => "Length",
            Kind::Address => "Address",
            Kind::Sequence => "Sequence",
            Kind::Checksum => "Checksum",
            Kind::Data => "Data",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Show {
    #[default]
    Hex,
    Dec,
    Bcd,
    Text,
    Bits,
}

impl Show {
    pub const ALL: [Show; 5] = [Show::Hex, Show::Dec, Show::Bcd, Show::Text, Show::Bits];
    pub fn name(self) -> &'static str {
        match self {
            Show::Hex => "hex",
            Show::Dec => "decimal",
            Show::Bcd => "BCD",
            Show::Text => "text",
            Show::Bits => "bits",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub kind: Kind,
    /// First column and length, in bits.
    pub start: usize,
    pub len: usize,
    pub show: Show,
}

impl Field {
    pub fn new(kind: Kind, start: usize, len: usize) -> Self {
        let show = if matches!(kind, Kind::Length | Kind::Sequence) { Show::Dec } else { Show::Hex };
        Self { name: kind.name().to_string(), kind, start, len, show }
    }

    /// The field's value in one message, or None if the message does not reach all of it.
    pub fn value(&self, row: &[Option<bool>]) -> Option<String> {
        let bits: Vec<bool> = row.get(self.start..self.start + self.len)?.iter().copied().collect::<Option<_>>()?;
        let num = || bits.iter().take(64).fold(0u64, |a, &b| a << 1 | b as u64);
        Some(match self.show {
            Show::Bits => bits.iter().map(|&b| if b { '1' } else { '0' }).collect(),
            Show::Dec if bits.len() <= 64 => num().to_string(),
            Show::Bcd => {
                // Each 4 bits one decimal digit; a nibble above 9 is not BCD.
                let digits: String = bits.chunks(4).map(|c| c.iter().fold(0u32, |a, &b| a << 1 | b as u32)).map(|d| char::from_digit(d, 10).unwrap_or('?')).collect();
                digits
            }
            Show::Text => bytes(&row[self.start..self.start + self.len]).iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' }).collect(),
            _ => {
                let pad = (4 - bits.len() % 4) % 4;
                let v: Vec<bool> = std::iter::repeat_n(false, pad).chain(bits).collect();
                v.chunks(4).map(|c| char::from_digit(c.iter().fold(0u32, |a, &b| a << 1 | b as u32), 16).unwrap_or('?').to_ascii_uppercase()).collect()
            }
        })
    }
}

/// Fields found from the table: preamble and sync (from the lining-up), the checksum (if the
/// finder placed one, `check`), then over whole bytes after the sync: a length byte that counts
/// the bytes after it, a byte that counts up by one from message to message (sequence), runs of
/// bytes the same in every message (address), and the bytes that change (data).
pub fn auto(t: &Table, check: Option<&Found>) -> Vec<Field> {
    let mut out = Vec::new();
    let (d, rows) = (t.data_col, &t.rows);
    if let Some(s) = t.sync_col {
        // The preamble: the alternating columns right before the sync, the same in every message.
        let val = |c: usize| {
            let mut v = rows.iter().filter_map(|r| r.get(c).copied().flatten());
            let first = v.next()?;
            v.all(|b| b == first).then_some(first)
        };
        let mut p = s;
        while p > 0
            && let Some(v) = val(p - 1)
            && (p == s || val(p) != Some(v))
        {
            p -= 1;
        }
        if s - p >= 8 {
            out.push(Field::new(Kind::Preamble, p, s - p));
        }
        out.push(Field::new(Kind::Sync, s, d - s));
    }
    let frames = t.frames();
    let n = frames.iter().map(Vec::len).min().unwrap_or(0);
    if frames.len() < 2 || n == 0 {
        return out;
    }
    // The checksum span, from the shortest frame (fields are fixed columns).
    let check_at = check.map(|c| c.span(n));
    let mut used = vec![false; n];
    if let Some((a, b)) = check_at {
        out.push(Field::new(Kind::Checksum, d + a * 8, (b - a) * 8));
        used[a..b].iter_mut().for_each(|u| *u = true);
    }
    let col = |i: usize| frames.iter().map(|f| f[i]).collect::<Vec<u8>>();
    if let Some(i) = (0..n.min(4)).find(|&i| !used[i] && frames.iter().all(|f| f[i] as usize + i + 1 == f.len() || f[i] as usize + i + 1 + check.map_or(0, |c| c.width as usize / 8) == f.len())) {
        out.push(Field::new(Kind::Length, d + i * 8, 8));
        used[i] = true;
    }
    if let Some(i) = (0..n).find(|&i| {
        let v = col(i);
        !used[i] && v.windows(2).filter(|w| w[1] == w[0].wrapping_add(1)).count() * 10 >= (v.len() - 1) * 8
    }) {
        out.push(Field::new(Kind::Sequence, d + i * 8, 8));
        used[i] = true;
    }
    let mut i = 0;
    while i < n {
        if used[i] {
            i += 1;
            continue;
        }
        let same = |i: usize| col(i).windows(2).all(|w| w[0] == w[1]);
        let kind = if same(i) { Kind::Address } else { Kind::Data };
        let start = i;
        while i < n && !used[i] && (same(i) == (kind == Kind::Address)) {
            i += 1;
        }
        out.push(Field::new(kind, d + start * 8, (i - start) * 8));
    }
    out.sort_by_key(|f| f.start);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::{crc, parse_bits};

    #[test]
    fn values_in_every_form() {
        let row: Vec<Option<bool>> = parse_bits("0x4142 0x29").unwrap().into_iter().map(Some).collect();
        let mut f = Field::new(Kind::Data, 0, 16);
        assert_eq!(f.value(&row).as_deref(), Some("4142"));
        f.show = Show::Text;
        assert_eq!(f.value(&row).as_deref(), Some("AB"));
        f.show = Show::Dec;
        assert_eq!(f.value(&row).as_deref(), Some("16706"));
        let bcd = Field { show: Show::Bcd, ..Field::new(Kind::Data, 16, 8) };
        assert_eq!(bcd.value(&row).as_deref(), Some("29"));
        assert_eq!(Field::new(Kind::Data, 20, 8).value(&row), None, "past the end");
    }

    #[test]
    fn finds_length_sequence_address_data_and_checksum() {
        let sum = |d: &[u8]| d.iter().fold(0u8, |a, &x| a.wrapping_add(x));
        let msgs: Vec<Vec<bool>> = (0u8..4)
            .map(|k| {
                let body = [4, 0xBE, 0xEF, k + 7, 0x20 + k * 3];
                let mut f = body.to_vec();
                f.push(sum(&body));
                let hex: String = f.iter().map(|b| format!("{b:02X}")).collect();
                parse_bits(&format!("1010101010101010 0x2DD4 0x{hex}")).unwrap()
            })
            .collect();
        let t = Table::new(&msgs, Some(&parse_bits("0x2DD4").unwrap()));
        let check = crc::known(&t.frames()).into_iter().find(|f| f.name == "sum8" && f.start == 0 && f.trailing == 0);
        let got: Vec<(Kind, isize, usize)> = auto(&t, check.as_ref()).iter().map(|f| (f.kind, (f.start as isize - t.data_col as isize) / 8 * 8, f.len)).collect();
        assert_eq!(got, [
            (Kind::Preamble, -32, 16),
            (Kind::Sync, -16, 16),
            (Kind::Length, 0, 8),
            (Kind::Address, 8, 16),
            (Kind::Sequence, 24, 8),
            (Kind::Data, 32, 8),
            (Kind::Checksum, 40, 8),
        ]);
    }
}
