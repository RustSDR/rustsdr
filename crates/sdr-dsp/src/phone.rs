//! Phone numbers in decoded text (pager, SMS over trunked radio, ACARS): recognise the ones written
//! in international form and give the E.164 and a grouped national form with the region, offline.
//!
//! Only numbers with a leading `+` or `00` (the international access code) are taken, so the digit
//! runs that fill pager and ACARS text are not misread as phone numbers. A recognised number tells
//! only its region (from the calling code) and how it groups — never where the phone is. Precise
//! carrier and line type are the on-request PhoneInfoga checks (an online lookup, not here); offline
//! a line type is set only for the special network ranges that the number itself names (toll-free,
//! satellite and so on).
//!
//! shortcut: the region is the ISO 3166-1 alpha-2 code (a short tag for shared codes like +1), from
//! the commonly seen calling codes below; a code not in the table shows its digits and "unknown".
//! Extend from the ITU E.164 list as needed. National grouping is a plain threes-from-the-left
//! reading aid, not each country's own format.

/// E.164 allows at most 15 digits after the `+`; a national number is at least 7 here (shorter runs
/// are too ambiguous to call a phone number).
const MAX_E164: usize = 15;
const MIN_DIGITS: usize = 7;

/// A phone number found in text.
#[derive(Clone, Debug, PartialEq)]
pub struct Phone {
    /// The substring as written (trimmed).
    pub raw: String,
    /// Canonical international form, `+<digits>`.
    pub e164: String,
    /// The calling code, e.g. "44"; empty when the code is not in the table.
    pub cc: String,
    /// ISO 3166-1 alpha-2 region, a short tag for a shared code, or "unknown".
    pub region: &'static str,
    /// National part, grouped in threes for reading.
    pub national: String,
    /// Line type knowable from the number alone (special ranges only); `None` otherwise — the
    /// on-request check resolves carrier and line type for ordinary numbers.
    pub line: Option<&'static str>,
}

/// (calling code, region, line type for the special network ranges — "" for an ordinary country).
/// Longest code wins, so +1 beats a bare "1". Codes are tried 3, then 2, then 1 digit long.
#[rustfmt::skip]
const CODES: &[(&str, &str, &str)] = &[
    ("1", "US/CA", ""), ("7", "RU/KZ", ""),
    ("20","EG",""),("211","SS",""),("212","MA",""),("213","DZ",""),("216","TN",""),("218","LY",""),
    ("220","GM",""),("221","SN",""),("222","MR",""),("223","ML",""),("224","GN",""),("225","CI",""),
    ("226","BF",""),("227","NE",""),("228","TG",""),("229","BJ",""),("230","MU",""),("231","LR",""),
    ("232","SL",""),("233","GH",""),("234","NG",""),("235","TD",""),("236","CF",""),("237","CM",""),
    ("238","CV",""),("239","ST",""),("240","GQ",""),("241","GA",""),("242","CG",""),("243","CD",""),
    ("244","AO",""),("245","GW",""),("246","IO",""),("248","SC",""),("249","SD",""),("250","RW",""),
    ("251","ET",""),("252","SO",""),("253","DJ",""),("254","KE",""),("255","TZ",""),("256","UG",""),
    ("257","BI",""),("258","MZ",""),("260","ZM",""),("261","MG",""),("262","RE",""),("263","ZW",""),
    ("264","NA",""),("265","MW",""),("266","LS",""),("267","BW",""),("268","SZ",""),("269","KM",""),
    ("27","ZA",""),("290","SH",""),("291","ER",""),("297","AW",""),("298","FO",""),("299","GL",""),
    ("30","GR",""),("31","NL",""),("32","BE",""),("33","FR",""),("34","ES",""),("350","GI",""),
    ("351","PT",""),("352","LU",""),("353","IE",""),("354","IS",""),("355","AL",""),("356","MT",""),
    ("357","CY",""),("358","FI",""),("359","BG",""),("36","HU",""),("370","LT",""),("371","LV",""),
    ("372","EE",""),("373","MD",""),("374","AM",""),("375","BY",""),("376","AD",""),("377","MC",""),
    ("378","SM",""),("380","UA",""),("381","RS",""),("382","ME",""),("383","XK",""),("385","HR",""),
    ("386","SI",""),("387","BA",""),("389","MK",""),("39","IT",""),("40","RO",""),("41","CH",""),
    ("420","CZ",""),("421","SK",""),("423","LI",""),("43","AT",""),("44","GB",""),("45","DK",""),
    ("46","SE",""),("47","NO",""),("48","PL",""),("49","DE",""),
    ("51","PE",""),("52","MX",""),("53","CU",""),("54","AR",""),("55","BR",""),("56","CL",""),
    ("57","CO",""),("58","VE",""),("500","FK",""),("501","BZ",""),("502","GT",""),("503","SV",""),
    ("504","HN",""),("505","NI",""),("506","CR",""),("507","PA",""),("508","PM",""),("509","HT",""),
    ("590","GP",""),("591","BO",""),("592","GY",""),("593","EC",""),("594","GF",""),("595","PY",""),
    ("596","MQ",""),("597","SR",""),("598","UY",""),("599","CW",""),
    ("60","MY",""),("61","AU",""),("62","ID",""),("63","PH",""),("64","NZ",""),("65","SG",""),
    ("66","TH",""),("670","TL",""),("672","NF",""),("673","BN",""),("674","NR",""),("675","PG",""),
    ("676","TO",""),("677","SB",""),("678","VU",""),("679","FJ",""),("680","PW",""),("682","CK",""),
    ("685","WS",""),("686","KI",""),("687","NC",""),("688","TV",""),("689","PF",""),("691","FM",""),
    ("692","MH",""),
    ("800","Intl","toll-free"),("808","Intl","shared-cost"),("81","JP",""),("82","KR",""),
    ("84","VN",""),("850","KP",""),("852","HK",""),("853","MO",""),("855","KH",""),("856","LA",""),
    ("86","CN",""),("870","Inmarsat","satellite"),("878","UPT","personal"),("880","BD",""),
    ("881","GMSS","satellite"),("882","Network","network"),("883","Network","network"),("886","TW",""),
    ("888","Relief","network"),
    ("90","TR",""),("91","IN",""),("92","PK",""),("93","AF",""),("94","LK",""),("95","MM",""),
    ("960","MV",""),("961","LB",""),("962","JO",""),("963","SY",""),("964","IQ",""),("965","KW",""),
    ("966","SA",""),("967","YE",""),("968","OM",""),("970","PS",""),("971","AE",""),("972","IL",""),
    ("973","BH",""),("974","QA",""),("975","BT",""),("976","MN",""),("977","NP",""),("979","Intl","premium"),
    ("98","IR",""),("992","TJ",""),("993","TM",""),("994","AZ",""),("995","GE",""),("996","KG",""),
    ("998","UZ",""),
];

/// Space the digits in threes from the left — a reading aid, not any country's own format.
fn group(d: &str) -> String {
    d.as_bytes()
        .chunks(3)
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse the digits of one international number (already stripped of `+`/`00` and separators).
fn parse(raw: &str, digits: String) -> Phone {
    let found = (1..=3.min(digits.len())).rev().find_map(|n| {
        let pre = &digits[..n];
        CODES.iter().find(|(c, ..)| *c == pre).map(|&(c, region, line)| (c, region, line))
    });
    let (cc, region, line, national) = match found {
        Some((c, region, line)) => {
            let line = (!line.is_empty()).then_some(line);
            (c.to_string(), region, line, group(&digits[c.len()..]))
        }
        None => (String::new(), "unknown", None, group(&digits)),
    };
    Phone { raw: raw.to_string(), e164: format!("+{digits}"), cc, region, national, line }
}

/// Every international-form phone number in `text`, in order.
pub fn scan(text: &str) -> Vec<Phone> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        // A number starts at a '+', or at "00" (the international access code) on a non-digit edge.
        let plen = if b[i] == b'+' {
            1
        } else if b[i] == b'0' && b.get(i + 1) == Some(&b'0') && (i == 0 || !b[i - 1].is_ascii_digit()) {
            2
        } else {
            i += 1;
            continue;
        };
        let start = i;
        let mut j = i + plen;
        while j < b.len() && (b[j].is_ascii_digit() || matches!(b[j], b' ' | b'-' | b'.' | b'(' | b')')) {
            j += 1;
        }
        let digits: String = b[i + plen..j].iter().filter(|c| c.is_ascii_digit()).map(|&c| c as char).collect();
        if (MIN_DIGITS..=MAX_E164).contains(&digits.len()) {
            out.push(parse(text[start..j].trim(), digits));
        }
        i = j.max(i + 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_international_numbers_with_their_region() {
        let text = "Call +44 7911 123456 or 00 1 202-555-0173; meter 12345678 reads 42";
        let got = scan(text);
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!((got[0].e164.as_str(), got[0].cc.as_str(), got[0].region), ("+447911123456", "44", "GB"));
        assert_eq!(got[0].national, "791 112 345 6");
        assert_eq!(got[0].line, None);
        assert_eq!((got[1].e164.as_str(), got[1].region), ("+12025550173", "US/CA"));
        // A bare digit run (no + or 00) is not a phone number.
        assert!(scan("meter 12345678 reading 998877").is_empty());
    }

    #[test]
    fn special_ranges_carry_a_line_type_and_oddities_are_handled() {
        assert_eq!(scan("ring +800 1234 5678")[0].line, Some("toll-free"));
        assert_eq!(scan("+870 773 111222")[0].region, "Inmarsat");
        // An unassigned code still parses, flagged unknown.
        let u = scan("+9991234567");
        assert_eq!((u[0].region, u[0].cc.as_str()), ("unknown", ""));
        // Too short and longer than E.164 are both rejected.
        assert!(scan("+123").is_empty());
        assert!(scan("+1234567890123456789").is_empty());
    }
}
