//! Noise figure by the Y-factor method: a noise source of known excess noise ratio (ENR) at the
//! receiver's input is switched off and on, and Y = P_on / P_off. With ENR and the noise factor
//! F as linear ratios and the source's off state at T0 = 290 K: F = ENR / (Y − 1), so
//! NF = ENR(dB) − 10·log10(Y − 1).

/// Reference temperature, kelvin.
pub const T0: f64 = 290.0;

/// Noise figure in dB from the ENR (dB) and a linear Y factor; `None` when Y ≤ 1 (the source
/// added nothing measurable).
pub fn nf_db(enr_db: f64, y: f64) -> Option<f64> {
    (y > 1.0).then(|| enr_db - 10.0 * (y - 1.0).log10())
}

/// Equivalent noise temperature (K) of a noise figure in dB.
pub fn noise_temp(nf_db: f64) -> f64 {
    T0 * (10f64.powf(nf_db / 10.0) - 1.0)
}

/// An ENR table: one `MHz dB` pair per line (spaces, tabs, commas or semicolons between them;
/// `#` starts a comment). Sorted by frequency, in Hz; unreadable lines are left out.
pub fn parse_enr(text: &str) -> Vec<(f64, f64)> {
    let mut t: Vec<(f64, f64)> = text
        .lines()
        .filter_map(|l| {
            let mut it = l.split('#').next()?.split([' ', '\t', ',', ';']).filter(|s| !s.is_empty()).map(str::parse::<f64>);
            match (it.next(), it.next()) {
                (Some(Ok(mhz)), Some(Ok(db))) if mhz > 0.0 => Some((mhz * 1e6, db)),
                _ => None,
            }
        })
        .collect();
    t.sort_by(|a, b| a.0.total_cmp(&b.0));
    t
}

/// The ENR (dB) at `hz`: straight-line between the table's points, the end values outside them.
pub fn enr_at(table: &[(f64, f64)], hz: f64) -> Option<f64> {
    let (first, last) = (table.first()?, table.last()?);
    if hz <= first.0 {
        return Some(first.1);
    }
    if hz >= last.0 {
        return Some(last.1);
    }
    let w = table.windows(2).find(|w| hz <= w[1].0)?;
    let ((f0, e0), (f1, e1)) = (w[0], w[1]);
    Some(e0 + (e1 - e0) * (hz - f0) / (f1 - f0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textbook_y_factor_values() {
        // ENR 15 dB, Y = 10 dB: NF = 15 − 10·log10(9) = 5.46 dB.
        assert!((nf_db(15.0, 10.0).unwrap() - 5.458).abs() < 1e-3);
        // ENR 5 dB, Y = 3 dB: NF = 5 − 10·log10(10^0.3 − 1) = 5.02 dB.
        assert!((nf_db(5.0, 10f64.powf(0.3)).unwrap() - 5.021).abs() < 1e-3);
        // The same as F = ENR/(Y − 1) in linear terms.
        let (enr, y) = (10f64.powf(1.52), 7.3);
        assert!((10f64.powf(nf_db(15.2, y).unwrap() / 10.0) - enr / (y - 1.0)).abs() < 1e-9);
        assert_eq!(nf_db(15.0, 1.0), None);
        // NF 3.01 dB (F = 2) is 290 K; 0 dB is 0 K.
        assert!((noise_temp(10.0 * 2f64.log10()) - 290.0).abs() < 1e-9);
        assert!(noise_temp(0.0).abs() < 1e-9);
    }

    #[test]
    fn enr_table_reads_and_interpolates() {
        let t = parse_enr("# freq  ENR\n1000 14.0\n10, 15.5\n\nbad line\n500\t15.0  # mid\n");
        assert_eq!(t, vec![(10e6, 15.5), (500e6, 15.0), (1000e6, 14.0)]);
        assert_eq!(enr_at(&t, 1e6), Some(15.5));
        assert_eq!(enr_at(&t, 5e9), Some(14.0));
        assert!((enr_at(&t, 750e6).unwrap() - 14.5).abs() < 1e-12);
        assert_eq!(enr_at(&[], 1e6), None);
    }
}
