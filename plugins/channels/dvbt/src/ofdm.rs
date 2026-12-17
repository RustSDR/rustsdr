//! DVB-T OFDM frame structure (ETSI EN 300 744 §4.4–4.6): modes, guard intervals, pilot and TPS
//! carrier positions, the pilot reference sequence, and which carriers carry data in each symbol.

use num_complex::Complex32;

/// Elementary period T for an 8 MHz channel is 7/64 µs; other bandwidths scale it (7 MHz: 1/8 µs).
pub fn elementary_rate(bw_hz: f64) -> f64 {
    bw_hz * 8.0 / 7.0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    K2,
    K8,
}

impl Mode {
    pub fn fft(self) -> usize {
        match self {
            Mode::K2 => 2048,
            Mode::K8 => 8192,
        }
    }
    pub fn kmax(self) -> usize {
        match self {
            Mode::K2 => 1704,
            Mode::K8 => 6816,
        }
    }
    /// Data cells per symbol (Nmax of the symbol interleaver).
    pub fn cells(self) -> usize {
        match self {
            Mode::K2 => 1512,
            Mode::K8 => 6048,
        }
    }
    pub fn continual(self) -> &'static [u16] {
        &CONTINUAL[..if self == Mode::K2 { 45 } else { 177 }]
    }
    pub fn tps(self) -> &'static [u16] {
        &TPS[..if self == Mode::K2 { 17 } else { 68 }]
    }
    pub fn name(self) -> &'static str {
        match self {
            Mode::K2 => "2k",
            Mode::K8 => "8k",
        }
    }
    /// TPS bits s38–s39.
    pub fn from_tps(v: u8) -> Option<Self> {
        match v {
            0 => Some(Mode::K2),
            1 => Some(Mode::K8),
            _ => None,
        }
    }
    pub fn tps_code(self) -> u8 {
        self as u8
    }
}

/// Guard interval as a fraction of the useful symbol: 1/32, 1/16, 1/8, 1/4 (TPS codes 0–3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guard(pub u8);

impl Guard {
    pub fn denominator(self) -> usize {
        32 >> self.0
    }
    pub fn samples(self, fft: usize) -> usize {
        fft / self.denominator()
    }
    pub fn name(self) -> &'static str {
        ["1/32", "1/16", "1/8", "1/4"][self.0 as usize & 3]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Constellation {
    Qpsk,
    Qam16,
    Qam64,
}

impl Constellation {
    pub fn bits(self) -> usize {
        match self {
            Constellation::Qpsk => 2,
            Constellation::Qam16 => 4,
            Constellation::Qam64 => 6,
        }
    }
    /// 1/√(mean energy) of the integer grid: c = z × this.
    pub fn norm(self) -> f32 {
        match self {
            Constellation::Qpsk => 1.0 / 2f32.sqrt(),
            Constellation::Qam16 => 1.0 / 10f32.sqrt(),
            Constellation::Qam64 => 1.0 / 42f32.sqrt(),
        }
    }
    pub fn from_tps(v: u8) -> Option<Self> {
        [Constellation::Qpsk, Constellation::Qam16, Constellation::Qam64].get(v as usize).copied()
    }
    pub fn tps_code(self) -> u8 {
        self as u8
    }
    pub fn name(self) -> &'static str {
        ["QPSK", "16-QAM", "64-QAM"][self as usize]
    }

    /// The cell for bits y0..y(v-1) (y0 first), figure 9a: y0/y1 give the signs of Re/Im,
    /// (y2, y4) and (y3, y5) the Gray-coded magnitudes.
    pub fn map(self, y: &[u8]) -> Complex32 {
        let mag = |a: Option<&u8>, b: Option<&u8>| -> f32 {
            match (a, b) {
                (None, _) => 1.0,
                (Some(&a), None) => [3.0, 1.0][a as usize],
                (Some(&a), Some(&b)) => {
                    if a == 0 {
                        7.0 - 2.0 * b as f32
                    } else {
                        1.0 + 2.0 * b as f32
                    }
                }
            }
        };
        let v = self.bits();
        let (re_m, im_m) = (mag(y.get(2).filter(|_| v > 2), y.get(4).filter(|_| v > 4)), mag(y.get(3).filter(|_| v > 2), y.get(5).filter(|_| v > 4)));
        let sign = |b: u8| 1.0 - 2.0 * b as f32;
        Complex32::new(sign(y[0]) * re_m, sign(y[1]) * im_m) * self.norm()
    }

    /// Soft bits of an equalised cell, positive = 0, scaled by `w` (channel power).
    pub fn demap(self, c: Complex32, w: f32, out: &mut Vec<f32>) {
        let z = c / self.norm();
        let (re, im) = (z.re, z.im);
        out.push(re * w);
        out.push(im * w);
        match self {
            Constellation::Qpsk => {}
            Constellation::Qam16 => {
                out.push((re.abs() - 2.0) * w);
                out.push((im.abs() - 2.0) * w);
            }
            Constellation::Qam64 => {
                out.push((re.abs() - 4.0) * w);
                out.push((im.abs() - 4.0) * w);
                out.push(((re.abs() - 4.0).abs() - 2.0) * w);
                out.push(((im.abs() - 4.0).abs() - 2.0) * w);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeRate {
    R12,
    R23,
    R34,
    R56,
    R78,
}

impl CodeRate {
    pub fn from_tps(v: u8) -> Option<Self> {
        [CodeRate::R12, CodeRate::R23, CodeRate::R34, CodeRate::R56, CodeRate::R78].get(v as usize).copied()
    }
    pub fn tps_code(self) -> u8 {
        self as u8
    }
    pub fn name(self) -> &'static str {
        ["1/2", "2/3", "3/4", "5/6", "7/8"][self as usize]
    }
    /// Table 2 puncturing: per period position, (keep X, keep Y).
    pub fn pattern(self) -> &'static [(bool, bool)] {
        const T: bool = true;
        const F: bool = false;
        match self {
            CodeRate::R12 => &[(T, T)],
            CodeRate::R23 => &[(T, T), (F, T)],
            CodeRate::R34 => &[(T, T), (F, T), (T, F)],
            CodeRate::R56 => &[(T, T), (F, T), (T, F), (F, T), (T, F)],
            CodeRate::R78 => &[(T, T), (F, T), (F, T), (F, T), (T, F), (F, T), (T, F)],
        }
    }
}

/// Table 7: continual pilot carriers (the first 45 are the 2K set).
pub const CONTINUAL: [u16; 177] = [
    0, 48, 54, 87, 141, 156, 192, 201, 255, 279, 282, 333, 432, 450, 483, 525, 531, 618, 636, 714, 759, 765, 780, 804, 873, 888, 918, 939, 942, 969, 984, 1050, 1101, 1107, 1110,
    1137, 1140, 1146, 1206, 1269, 1323, 1377, 1491, 1683, 1704, 1752, 1758, 1791, 1845, 1860, 1896, 1905, 1959, 1983, 1986, 2037, 2136, 2154, 2187, 2229, 2235, 2322, 2340, 2418,
    2463, 2469, 2484, 2508, 2577, 2592, 2622, 2643, 2646, 2673, 2688, 2754, 2805, 2811, 2814, 2841, 2844, 2850, 2910, 2973, 3027, 3081, 3195, 3387, 3408, 3456, 3462, 3495, 3549,
    3564, 3600, 3609, 3663, 3687, 3690, 3741, 3840, 3858, 3891, 3933, 3939, 4026, 4044, 4122, 4167, 4173, 4188, 4212, 4281, 4296, 4326, 4347, 4350, 4377, 4392, 4458, 4509, 4515,
    4518, 4545, 4548, 4554, 4614, 4677, 4731, 4785, 4899, 5091, 5112, 5160, 5166, 5199, 5253, 5268, 5304, 5313, 5367, 5391, 5394, 5445, 5544, 5562, 5595, 5637, 5643, 5730, 5748,
    5826, 5871, 5877, 5892, 5916, 5985, 6000, 6030, 6051, 6054, 6081, 6096, 6162, 6213, 6219, 6222, 6249, 6252, 6258, 6318, 6381, 6435, 6489, 6603, 6795, 6816,
];

/// Table 8: TPS carriers (the first 17 are the 2K set).
pub const TPS: [u16; 68] = [
    34, 50, 209, 346, 413, 569, 595, 688, 790, 901, 1073, 1219, 1262, 1286, 1469, 1594, 1687, 1738, 1754, 1913, 2050, 2117, 2273, 2299, 2392, 2494, 2605, 2777, 2923, 2966, 2990,
    3173, 3298, 3391, 3442, 3458, 3617, 3754, 3821, 3977, 4003, 4096, 4198, 4309, 4481, 4627, 4670, 4694, 4877, 5002, 5095, 5146, 5162, 5321, 5458, 5525, 5681, 5707, 5800, 5902,
    6013, 6185, 6331, 6374, 6398, 6581, 6706, 6799,
];

/// What each carrier of a mode carries.
pub struct Layout {
    pub mode: Mode,
    pub kmax: usize,
    /// Centre carrier (k' = 0).
    pub kc: usize,
    /// Reference sequence w_k (§4.5.2): pilots are ±4/3, the first TPS cell ±1, both 2(1/2 − w_k).
    pub w: Vec<bool>,
    pub is_continual: Vec<bool>,
    pub is_tps: Vec<bool>,
    /// Data carriers in increasing k, per `l mod 4`.
    pub data: [Vec<u16>; 4],
}

impl Layout {
    pub fn new(mode: Mode) -> Self {
        let kmax = mode.kmax();
        // X^11 + X^2 + 1, all ones: one output per carrier, starting 11111111111 00...
        let mut reg = 0x7FFu16;
        let w = (0..=kmax)
            .map(|_| {
                let out = (reg >> 10) & 1;
                let fb = ((reg >> 10) ^ (reg >> 1)) & 1;
                reg = ((reg << 1) | fb) & 0x7FF;
                out == 1
            })
            .collect();
        let mut is_continual = vec![false; kmax + 1];
        let mut is_tps = vec![false; kmax + 1];
        mode.continual().iter().for_each(|&k| is_continual[k as usize] = true);
        mode.tps().iter().for_each(|&k| is_tps[k as usize] = true);
        let data = std::array::from_fn(|p| (0..=kmax).filter(|&k| !is_continual[k] && !is_tps[k] && k % 12 != 3 * p).map(|k| k as u16).collect());
        Self { mode, kmax, kc: kmax / 2, w, is_continual, is_tps, data }
    }

    pub fn is_scattered(&self, k: usize, l: usize) -> bool {
        k % 12 == 3 * (l % 4)
    }

    /// Value of a (boosted) pilot on carrier k.
    pub fn pilot(&self, k: usize) -> f32 {
        if self.w[k] { -4.0 / 3.0 } else { 4.0 / 3.0 }
    }

    /// FFT bin of carrier k in an `n`-point FFT centred on the channel.
    pub fn bin(&self, k: usize, n: usize) -> usize {
        (k as isize - self.kc as isize).rem_euclid(n as isize) as usize
    }
}

/// European channel rasters: UHF 21–69 (8 MHz, 306 + 8N MHz) and VHF band III 5–12 (7 MHz, 142.5 + 7N MHz).
pub fn channel_hz(ch: u32) -> Option<(f64, f64)> {
    match ch {
        5..=12 => Some((142.5e6 + 7e6 * ch as f64, 7e6)),
        21..=69 => Some((306e6 + 8e6 * ch as f64, 8e6)),
        _ => None,
    }
}

/// The channel whose raster centre is within 1 MHz of `hz`.
pub fn channel_of(hz: f64) -> Option<u32> {
    (5..=69).find(|&c| channel_hz(c).is_some_and(|(f, _)| (f - hz).abs() < 1e6))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_and_data_carriers() {
        assert!(CONTINUAL.windows(2).all(|w| w[0] < w[1]) && TPS.windows(2).all(|w| w[0] < w[1]));
        assert_eq!((Mode::K2.continual().last(), Mode::K2.tps().last()), (Some(&1704), Some(&1687)));
        for mode in [Mode::K2, Mode::K8] {
            let l = Layout::new(mode);
            // §4.5.1: the number of data carriers is the same in every symbol.
            assert!(l.data.iter().all(|d| d.len() == mode.cells()), "{mode:?}");
            // TPS never sits on a pilot; continual pilots are on the scattered grid.
            assert!(mode.tps().iter().all(|&k| k % 3 != 0) && mode.continual().iter().all(|&k| k % 3 == 0));
        }
        // The reference sequence starts 1111111111100.
        let w = &Layout::new(Mode::K2).w;
        assert!(w[..11].iter().all(|&b| b) && !w[11] && !w[12]);
        assert_eq!(channel_hz(21), Some((474e6, 8e6)));
        assert_eq!(channel_hz(12), Some((226.5e6, 7e6)));
        assert_eq!(channel_of(546.2e6), Some(30));
    }

    #[test]
    fn mapping_follows_figure_9a() {
        let c = |cst: Constellation, y: &[u8]| {
            let z = cst.map(y) / cst.norm();
            Complex32::new(z.re.round(), z.im.round())
        };
        assert_eq!(c(Constellation::Qpsk, &[1, 0]), Complex32::new(-1.0, 1.0));
        assert_eq!(c(Constellation::Qam16, &[0, 0, 1, 0]), Complex32::new(1.0, 3.0));
        assert_eq!(c(Constellation::Qam16, &[1, 1, 0, 1]), Complex32::new(-3.0, -1.0));
        assert_eq!(c(Constellation::Qam64, &[0, 0, 1, 0, 1, 0]), Complex32::new(3.0, 7.0));
        assert_eq!(c(Constellation::Qam64, &[1, 0, 0, 1, 1, 1]), Complex32::new(-5.0, 3.0));
        // Hard decisions of the soft demapper give the bits back.
        for cst in [Constellation::Qpsk, Constellation::Qam16, Constellation::Qam64] {
            for v in 0..1u32 << cst.bits() {
                let y: Vec<u8> = (0..cst.bits()).map(|i| (v >> i & 1) as u8).collect();
                let mut s = Vec::new();
                cst.demap(cst.map(&y), 1.0, &mut s);
                assert_eq!(s.iter().map(|&x| (x < 0.0) as u8).collect::<Vec<_>>(), y);
            }
        }
    }
}
