//! IMSI-catcher / fake-base-station warning (item: the defensive counterpart to the cell map). A
//! rogue cell — a fake base station used to catch phone identities — gives itself away in the same
//! broadcast every phone reads before it connects: it often lists no neighbour cells (so a phone
//! will not reselect away), forces re-registration with a very short T3212 timer (to make the phone
//! send its identity), accepts very weak phones (to reach far), and sits on an area code (LAC)
//! unlike the real cells of the same network around it. None of these alone is proof, so a cell is
//! flagged only when it trips two or more.
//!
//! This reads only the public broadcast RustSDR already decodes (`sdr-ch-gsm`); it never touches any
//! subscriber identity. shortcut: GSM only for now — the LTE/NR scan does not carry the neighbour
//! list or timers; add the 2G-downgrade and LAC-flap signs when a live 4G/5G SIB feed exists.

use std::collections::BTreeMap;

/// A cell seen more than this long ago is forgotten (a catcher is mobile and temporary).
const WINDOW_S: f64 = 3600.0;
/// A T3212 re-registration timer at or below this many minutes is suspicious (normal is 30–240).
const SHORT_T3212_MIN: u64 = 6;
/// Accepting phones weaker than this (dBm) is suspicious — it reaches far to trap distant phones.
const LOW_ACCESS_DBM: f64 = -110.0;
/// A network needs at least this many cells before a lone area code stands out as odd.
const LONE_LAC_MIN_CELLS: usize = 3;

/// One GSM cell's broadcast, as much as bears on whether it is rogue.
pub struct Cell {
    /// A stable id for this cell (e.g. "ARFCN 75 CID 1234").
    pub key: String,
    pub mcc: String,
    pub mnc: String,
    pub lac: Option<u64>,
    /// Number of neighbour cells advertised; None if the neighbour block was not decoded.
    pub neighbours: Option<usize>,
    pub t3212_min: Option<u64>,
    pub rxlev_access_min_dbm: Option<f64>,
    pub now: f64,
}

struct Seen {
    mcc: String,
    mnc: String,
    lac: Option<u64>,
    neighbours: Option<usize>,
    t3212_min: Option<u64>,
    access_dbm: Option<f64>,
    t: f64,
}

#[derive(Default)]
pub struct Watch {
    cells: BTreeMap<String, Seen>,
}

/// A flagged cell and the reasons it looks rogue.
pub struct Warning {
    pub key: String,
    pub reasons: Vec<String>,
}

impl Watch {
    /// Record a cell's latest broadcast.
    pub fn observe(&mut self, c: &Cell) {
        self.cells.retain(|_, s| c.now - s.t <= WINDOW_S);
        self.cells.insert(
            c.key.clone(),
            Seen {
                mcc: c.mcc.clone(),
                mnc: c.mnc.clone(),
                lac: c.lac,
                neighbours: c.neighbours,
                t3212_min: c.t3212_min,
                access_dbm: c.rxlev_access_min_dbm,
                t: c.now,
            },
        );
    }

    /// Cells that trip two or more rogue signs, worst first.
    pub fn warnings(&self) -> Vec<Warning> {
        // How many cells of each network share each LAC, to spot a lone one.
        let mut lac_count: BTreeMap<(&str, &str, u64), usize> = BTreeMap::new();
        let mut net_cells: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for s in self.cells.values() {
            *net_cells.entry((&s.mcc, &s.mnc)).or_default() += 1;
            if let Some(lac) = s.lac {
                *lac_count.entry((&s.mcc, &s.mnc, lac)).or_default() += 1;
            }
        }
        let mut out = Vec::new();
        for (key, s) in &self.cells {
            let mut reasons = Vec::new();
            if s.neighbours == Some(0) {
                reasons.push("lists no neighbour cells".to_string());
            }
            if let Some(t) = s.t3212_min.filter(|t| *t <= SHORT_T3212_MIN) {
                reasons.push(format!("forces re-registration every {t} min"));
            }
            if let Some(d) = s.access_dbm.filter(|d| *d <= LOW_ACCESS_DBM) {
                reasons.push(format!("accepts very weak phones (down to {d:.0} dBm)"));
            }
            if let Some(lac) = s.lac
                && net_cells.get(&(s.mcc.as_str(), s.mnc.as_str())).copied().unwrap_or(0) >= LONE_LAC_MIN_CELLS
                && lac_count.get(&(s.mcc.as_str(), s.mnc.as_str(), lac)).copied().unwrap_or(0) == 1
            {
                reasons.push("sits on an area code (LAC) unlike the network's other cells".to_string());
            }
            if reasons.len() >= 2 {
                out.push(Warning { key: key.clone(), reasons });
            }
        }
        out.sort_by(|a, b| b.reasons.len().cmp(&a.reasons.len()).then_with(|| a.key.cmp(&b.key)));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(key: &str, lac: u64, neighbours: Option<usize>, t3212: Option<u64>, access: Option<f64>) -> Cell {
        Cell { key: key.into(), mcc: "238".into(), mnc: "01".into(), lac: Some(lac), neighbours, t3212_min: t3212, rxlev_access_min_dbm: access, now: 0.0 }
    }

    #[test]
    fn a_rogue_cell_tripping_several_signs_is_flagged() {
        let mut w = Watch::default();
        // Three ordinary cells of one network: neighbours listed, normal timer, shared LAC.
        w.observe(&cell("A", 100, Some(6), Some(60), Some(-104.0)));
        w.observe(&cell("B", 100, Some(5), Some(120), Some(-104.0)));
        w.observe(&cell("C", 100, Some(7), Some(60), Some(-104.0)));
        // A rogue: no neighbours, re-registers every 1 min, lone LAC.
        w.observe(&cell("ROGUE", 999, Some(0), Some(1), Some(-104.0)));
        let warns = w.warnings();
        assert_eq!(warns.len(), 1, "{:?}", warns.iter().map(|w| &w.key).collect::<Vec<_>>());
        assert_eq!(warns[0].key, "ROGUE");
        assert_eq!(warns[0].reasons.len(), 3);
    }

    #[test]
    fn one_sign_alone_is_not_enough() {
        let mut w = Watch::default();
        // A weak-decode cell with just an empty neighbour list, nothing else odd.
        w.observe(&cell("A", 100, Some(0), Some(60), Some(-100.0)));
        w.observe(&cell("B", 100, Some(4), Some(60), Some(-100.0)));
        w.observe(&cell("C", 100, Some(4), Some(60), Some(-100.0)));
        assert!(w.warnings().is_empty());
    }
}
