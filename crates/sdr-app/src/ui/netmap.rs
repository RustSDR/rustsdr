//! The network map of the IEEE 802.15.4 decoders (Zigbee, Zigbee on 868 / 915 MHz, Wi-SUN): per
//! network (PAN), which devices exchange frames over one radio hop, from the MAC addresses of
//! every decoded frame, and how many. Long addresses are "device #N" already.

use crate::ui::theme;
use eframe::egui::{self, RichText};
use serde_json::Value;
use std::collections::BTreeMap;

/// Pairs kept per decoder and network: a busy band overnight stops adding new ones there.
const MAX_PAIRS: usize = 500;

/// A network: PAN, how many devices, and the links (device, device, frames).
pub(crate) type Pan<'a> = (&'a str, usize, Vec<(&'a str, &'a str, u32)>);

/// (decoder, PAN) › (device, device) in order › frames between them.
#[derive(Default)]
pub(crate) struct NetMap(BTreeMap<(String, String), BTreeMap<(String, String), u32>>);

impl NetMap {
    /// A decoded frame of decoder `kind`: its hop is counted. Broadcasts and frames without both
    /// ends add nothing.
    pub fn add(&mut self, kind: &str, p: &Value) {
        let (Some(pan), Some(src), Some(dst)) = (p["pan"].as_str(), p["src"].as_str(), p["dst"].as_str()) else {
            return;
        };
        if src.is_empty() || dst.is_empty() || src == dst || matches!(dst, "0xFFFF" | "0xFFFD" | "0xFFFC") {
            return;
        }
        let pair = if src < dst { (src, dst) } else { (dst, src) };
        let links = self.0.entry((kind.into(), pan.into())).or_default();
        if links.len() < MAX_PAIRS || links.contains_key(&(pair.0.into(), pair.1.into())) {
            *links.entry((pair.0.into(), pair.1.into())).or_default() += 1;
        }
    }

    /// Decoder `kind`'s networks: PAN, how many devices, and the links, busiest first.
    pub fn pans(&self, kind: &str) -> Vec<Pan<'_>> {
        self.0
            .iter()
            .filter(|((k, _), _)| k == kind)
            .map(|((_, pan), links)| {
                let mut devices: Vec<&str> = links.keys().flat_map(|(a, b)| [a.as_str(), b.as_str()]).collect();
                devices.sort_unstable();
                devices.dedup();
                let mut l: Vec<(&str, &str, u32)> = links.iter().map(|((a, b), &n)| (a.as_str(), b.as_str(), n)).collect();
                l.sort_by_key(|x| std::cmp::Reverse(x.2));
                (pan.as_str(), devices.len(), l)
            })
            .collect()
    }

    /// The map under the device table, when decoder `kind` has heard any links.
    pub fn ui(&self, ui: &mut egui::Ui, kind: &str) {
        let pans = self.pans(kind);
        if pans.is_empty() {
            return;
        }
        ui.add_space(8.0);
        egui::CollapsingHeader::new("Network map").default_open(true).show(ui, |ui| {
            ui.label(RichText::new("Who exchanges frames with whom over one radio hop, per network, from the frames' addresses. Broadcasts are left out.").small().color(theme::TEXT_DIM));
            for (pan, n, links) in pans {
                ui.label(RichText::new(format!("PAN {pan} · {n} devices")).strong());
                egui::Grid::new(("netmap", pan)).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                    for (a, b, count) in links {
                        ui.label(RichText::new(a).monospace());
                        ui.label("↔");
                        ui.label(RichText::new(b).monospace());
                        ui.label(RichText::new(format!("{count} frames")).color(theme::TEXT_DIM));
                        ui.end_row();
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Both directions of a hop are one link; broadcasts, other networks and other decoders stay apart.
    #[test]
    fn links_per_network() {
        let mut m = NetMap::default();
        let f = |pan: &str, src: &str, dst: &str| json!({"pan": pan, "src": src, "dst": dst});
        for p in [f("1A62", "0x1234", "0x0000"), f("1A62", "0x0000", "0x1234"), f("1A62", "0x1234", "0x0000"), f("1A62", "device #1", "0x0000"), f("1A62", "0x1234", "0xFFFF"), f("BEEF", "0x0001", "0x0002")] {
            m.add("zigbee", &p);
        }
        m.add("wisun", &f("1A62", "0x0007", "0x0008"));
        m.add("zigbee", &json!({"pan": "1A62", "src": "0x1234", "dst": ""}));
        let pans = m.pans("zigbee");
        assert_eq!(pans.len(), 2);
        assert_eq!(pans[0], ("1A62", 3, vec![("0x0000", "0x1234", 3), ("0x0000", "device #1", 1)]));
        assert_eq!(pans[1], ("BEEF", 2, vec![("0x0001", "0x0002", 1)]));
        assert_eq!(m.pans("wisun").len(), 1);
    }
}
