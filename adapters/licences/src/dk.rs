//! Denmark: the public frequency register (frekvensregister.sdfi.dk) asked live, one search per
//! click. It has no bulk download or open licence, so nothing is stored: the result page that its
//! own search form opens is fetched and read, then (as its page buttons do) up to 200 licences in
//! pages of 50.

use crate::{Licence, distance_km};

const RESULT: &str = "https://frekvensregister.sdfi.dk/Search/Result.aspx";

/// The register's result page for licences sending anywhere in `lo..=hi` Hz (it matches overlap).
pub fn url(lo_hz: u64, hi_hz: u64) -> String {
    // MHz with a decimal comma, as its search form sends them.
    let mhz = |hz: u64| format!("{}", hz as f64 / 1e6).replace('.', ",");
    format!("{RESULT}?MMSI=&SFS={}&SFE={}", mhz(lo_hz), mhz(hi_hz))
}

/// Licences read at most (4 pages of 50).
const MAX: usize = 200;

/// The licences sending within `tolerance_hz` of `freq_hz`, nearest frequency then nearest to
/// `near` first, and how many the register has in all (up to 200 are read).
pub fn lookup(freq_hz: u64, tolerance_hz: u64, near: Option<(f64, f64)>) -> Result<(Vec<Licence>, usize), String> {
    let link = url(freq_hz.saturating_sub(tolerance_hz), freq_hz + tolerance_hz);
    let client = reqwest::blocking::Client::builder()
        .user_agent("RustSDR")
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| format!("frekvensregister.sdfi.dk: {e}"))?;
    let fetch = |form: Option<String>| {
        let req = match form {
            None => client.get(&link),
            Some(body) => client.post(&link).header("Content-Type", "application/x-www-form-urlencoded").body(body),
        };
        req.send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.text())
            .map_err(|e| format!("frekvensregister.sdfi.dk: {e}"))
    };
    let html = fetch(None)?;
    let (mut found, total) = parse(&html, freq_hz);
    if total > found.len() {
        // The page's own buttons post its form back: 50 a page, then page 2, 3, 4.
        let mut page = fetch(Some(postback(&html, "ctl00$_cph$_rbViewList$2", "", true)))?;
        found = parse(&page, freq_hz).0;
        for n in 2..=total.min(MAX).div_ceil(50) {
            page = fetch(Some(postback(&page, "ctl00$_cph$_cGridView", &format!("Page${n}"), false)))?;
            found.extend(parse(&page, freq_hz).0);
        }
    }
    for l in &mut found {
        l.distance_km = near.zip(l.lat_lon).map(|(a, b)| distance_km(a, b));
    }
    // A licence for a whole band is as near as can be to every frequency in it.
    let gap = |l: &Licence| l.freq_hz.abs_diff(freq_hz).saturating_sub(l.bandwidth_hz.unwrap_or(0) / 2);
    found.sort_by(|a, b| {
        gap(a).cmp(&gap(b)).then(
            a.distance_km.unwrap_or(f64::MAX).total_cmp(&b.distance_km.unwrap_or(f64::MAX)),
        )
    });
    Ok((found, total))
}

/// The form body that the page's `target` button posts back: its hidden fields (without the
/// map data) and the event; `fifty` also picks 50 licences a page.
fn postback(html: &str, target: &str, argument: &str, fifty: bool) -> String {
    let enc = |s: &str| {
        s.bytes()
            .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
            .collect::<String>()
    };
    let attr = |tag: &str, name: &str| tag.split(&format!("{name}=\"")).nth(1).and_then(|r| r.split('"').next()).map(text);
    let mut body: Vec<(String, String)> = html
        .split("<input")
        .skip(1)
        .filter_map(|i| i.split('>').next())
        .filter(|tag| tag.contains("type=\"hidden\""))
        .filter_map(|tag| Some((attr(tag, "name")?, attr(tag, "value").unwrap_or_default())))
        .filter(|(n, _)| n.starts_with("__"))
        .collect();
    body.push(("__EVENTTARGET".into(), target.into()));
    body.push(("__EVENTARGUMENT".into(), argument.into()));
    if fifty {
        body.push(("ctl00$_cph$_rbViewList".into(), "50".into()));
    }
    body.iter().map(|(n, v)| format!("{}={}", enc(n), enc(v))).collect::<Vec<_>>().join("&")
}

/// A frequency cell, "446,0062" or a band "380,1500-384,3000", as (low, high) Hz.
fn band(cell: &str) -> Option<(u64, u64)> {
    let mhz = |m: &str| m.trim().replace(',', ".").parse::<f64>().ok().map(|m| (m * 1e6).round() as u64);
    let c = cell.split_whitespace().collect::<String>();
    match c.split_once('-') {
        Some((lo, hi)) => Some((mhz(lo)?, mhz(hi)?)),
        None => mhz(&c).map(|f| (f, f)),
    }
}

/// The licences on one result page, and the total the page reports ("Viser 1 - 10 af 37").
fn parse(html: &str, freq_hz: u64) -> (Vec<Licence>, usize) {
    let mut out: Vec<Licence> = Vec::new();
    for row in html.split("<tr").skip(1) {
        if row.contains("lnkShowOnMap") {
            // Cells: expand icon, licence number, send MHz, receive MHz, holder, type, place, map.
            let cells: Vec<String> = row.split("<td").skip(1).map(text).collect();
            // The register matches the search on either column (a base sends on one, its mobiles on
            // the other): keep the one nearest the frequency asked about.
            let gap = |(lo, hi): (u64, u64)| lo.saturating_sub(freq_hz).max(freq_hz.saturating_sub(hi));
            let Some((lo, hi)) = [2, 3].iter().filter_map(|&i| band(cells.get(i)?)).min_by_key(|b| gap(*b)) else {
                continue;
            };
            out.push(Licence {
                country: "dk",
                freq_hz: (lo + hi) / 2,
                bandwidth_hz: (hi > lo).then_some(hi - lo),
                licensee: cells.get(4).cloned().unwrap_or_default(),
                service: cells.get(5).cloned().unwrap_or_default(),
                town: cells.get(6).cloned().unwrap_or_default(),
                lat_lon: coordinates(row),
                id: cells.get(1).cloned().unwrap_or_default(),
                expiry: String::new(),
                distance_km: None,
            });
        } else if let Some(l) = out.last_mut() {
            // The details below a licence span several rows (nested tables).
            let words = text(row);
            let after = |label: &str| words.split(label).nth(1).and_then(|r| r.split_whitespace().next()).filter(|v| !v.ends_with(':')).map(str::to_string);
            if let Some(bw) = after("Båndbredde (MHz):").and_then(|m| m.replace(',', ".").parse::<f64>().ok()) {
                l.bandwidth_hz = Some(l.bandwidth_hz.unwrap_or(0).max((bw * 1e6).round() as u64));
            }
            // dd-mm-yyyy → yyyy-mm-dd, like the other registers.
            if let Some(d) = after("Udløbsdato:")
                && let [dd, mm, yyyy] = d.split('-').collect::<Vec<_>>()[..]
            {
                l.expiry = format!("{yyyy}-{mm}-{dd}");
            }
        }
    }
    let words = text(html);
    let total = words.split(" af ").nth(1).and_then(|r| r.split_whitespace().next()).and_then(|n| n.parse().ok()).unwrap_or(out.len());
    (out, total)
}

/// Longitude, latitude from the row's map link (a URL-encoded KML `<coordinates>lon,lat`).
fn coordinates(row: &str) -> Option<(f64, f64)> {
    let c = row.split("%3ccoordinates%3e").nth(1)?.split("%3c").next()?;
    let (lon, lat) = c.split_once("%2c")?;
    Some((lat.parse().ok()?, lon.parse().ok()?))
}

/// The visible text of an HTML fragment: tags out, entities decoded, spaces collapsed.
fn text(html: &str) -> String {
    let mut plain = String::new();
    let mut in_tag = html.find('>').is_some_and(|gt| html.find('<').is_none_or(|lt| gt < lt));
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                plain.push(' ');
            }
            _ if !in_tag => plain.push(ch),
            _ => {}
        }
    }
    let mut out = String::new();
    let mut rest = plain.as_str();
    while let Some(i) = rest.find('&') {
        out += &rest[..i];
        rest = &rest[i..];
        let end = rest.find(';').filter(|&e| e <= 8);
        let ent = end.map(|e| &rest[1..e]);
        let ch = match ent {
            Some("amp") => Some('&'),
            Some("nbsp") => Some(' '),
            Some("lt") => Some('<'),
            Some("gt") => Some('>'),
            Some("quot") => Some('"'),
            Some(e) if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match (ch, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out += rest;
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of one result page, with made-up licences.
    const PAGE: &str = r#"<span>Viser</span> 1 - 2 <span>af</span> 14
<table><tr><th>Tilladelsesnummer</th></tr><tr>
<td><img onclick="x" /></td><td> S000001 - 1 </td><td> 446,0062 </td><td> </td>
<td><span>Testv&#230;rket <br/>Afd. Nord <br/></span></td><td>Persons&#248;gning<br/></td>
<td><span>Aarhus C<br/></span></td><td><a class="lnkShowOnMap" onclick="javascript:ShowOnMap('%3cPoint%3e%0d%0a%3ccoordinates%3e10.2039%2c56.1567%3c%2fcoordinates%3e')">map</a></td>
</tr><tr><td id="ctl00__cph__cGridView_ctl15_detailPanel"><table><tr><td>B&#229;ndbredde (MHz):</td><td>0,0125</td></tr><tr><td>Udl&#248;bsdato:</td><td>31-12-2030</td></tr></table></td></tr><tr>
<td><img /></td><td> S000002 - 1 </td><td> 446,0187 </td><td> </td><td>Firma &amp; Co</td><td>Landmobil</td><td>K&#248;ge</td>
<td><a class="lnkShowOnMap" onclick="x">map</a></td></tr><tr>
<td><img /></td><td> H000003 - 1 </td><td>
 390,1500-394,3000 </td><td>
 380,1500-384,3000
</td><td>Beredskab</td><td>Landsd&#230;kkende</td><td></td><td><a class="lnkShowOnMap" onclick="x">map</a></td></tr></table>
<input type="hidden" name="__VIEWSTATE" id="__VIEWSTATE" value="/wE+a=&amp;b" />
<input type="hidden" name="ctl00$_cph$hidInput" value="big map" />"#;

    #[test]
    fn reads_a_result_page() {
        let (got, total) = parse(PAGE, 382_590_000);
        assert_eq!(total, 14);
        assert_eq!(got.len(), 3);
        // A band licence: the receive band, which holds the frequency asked about.
        assert_eq!((got[2].id.as_str(), got[2].freq_hz, got[2].bandwidth_hz), ("H000003 - 1", 382_225_000, Some(4_150_000)));
        let a = &got[0];
        assert_eq!((a.id.as_str(), a.freq_hz, a.licensee.as_str(), a.service.as_str(), a.town.as_str()), ("S000001 - 1", 446_006_200, "Testværket Afd. Nord", "Personsøgning", "Aarhus C"));
        assert_eq!(a.lat_lon, Some((56.1567, 10.2039)));
        assert_eq!((a.bandwidth_hz, a.expiry.as_str()), (Some(12_500), "2030-12-31"));
        assert_eq!((got[1].licensee.as_str(), got[1].town.as_str(), got[1].lat_lon), ("Firma & Co", "Køge", None));
    }

    /// Asks the real register (network): `cargo test -p sdr-licences -- --ignored dk`.
    #[test]
    #[ignore]
    fn dk_register_answers() {
        let (got, total) = lookup(446_006_250, 6_250, Some((55.676, 12.568))).unwrap();
        assert!(!got.is_empty() && total >= got.len(), "{total} {got:?}");
        assert!(got.iter().all(|l| l.freq_hz.abs_diff(446_006_250) <= 100_000 && !l.licensee.is_empty()), "{got:#?}");
        println!("{total} in all: {got:#?}");
        // A national band licence (TETRA), and a search wide enough to need several pages.
        let (got, _) = lookup(382_590_500, 6_250, None).unwrap();
        assert!(got.iter().any(|l| l.id.starts_with("H102578") && l.bandwidth_hz > Some(4_000_000)), "{got:#?}");
        let (got, total) = lookup(446_100_000, 100_000, None).unwrap();
        assert!(total > 50 && got.len() == total.min(MAX), "{} of {total}", got.len());
    }

    #[test]
    fn pages_post_the_form_back() {
        assert_eq!(
            postback(PAGE, "ctl00$_cph$_cGridView", "Page$2", false),
            "__VIEWSTATE=%2FwE%2Ba%3D%26b&__EVENTTARGET=ctl00%24_cph%24_cGridView&__EVENTARGUMENT=Page%242"
        );
    }

    #[test]
    fn links_search_with_a_decimal_comma() {
        assert_eq!(url(445_993_750, 446_006_250), format!("{RESULT}?MMSI=&SFS=445,99375&SFE=446,00625"));
    }
}
