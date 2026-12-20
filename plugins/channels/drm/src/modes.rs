//! DRM30 robustness modes A–D, spectrum occupancy and the cell tables of ETSI ES 201 980 (§8):
//! frequency, time and gain reference cells, and where the FAC, SDC and MSC cells sit in a frame.
//! Every length is a sample count at the 12 kHz baseband (elementary period T = 1/12000 s).
//!
//! Ported from SDRangel `modemdrm/drmparameters.cpp`, `drmcellmap.cpp` and `drmmsc.cpp` (capacity
//! table) (GPL-3.0-or-later), © Jon Beniston, M7RCE.

use num_complex::Complex32;

/// Base sample rate (Hz): the DRM elementary period is 1/12000 s.
pub const RATE: f64 = 12_000.0;

/// Transmission frames per super frame (modes A–D).
pub const FRAMES: usize = 3;

/// Robustness mode (ES 201 980 §8). Mode E (DRM+) is out of scope.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    A,
    B,
    C,
    D,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::A, Mode::B, Mode::C, Mode::D];

    /// FFT size = useful-part samples Tu/T.
    pub fn fft(self) -> usize {
        [288, 256, 176, 112][self.index()]
    }

    /// Guard-interval samples Tg/T.
    pub fn guard(self) -> usize {
        [32, 64, 64, 88][self.index()]
    }

    /// OFDM symbols per 400 ms transmission frame Ns.
    pub fn symbols_per_frame(self) -> usize {
        [15, 15, 20, 24][self.index()]
    }

    /// Whole-symbol length (useful + guard), in samples.
    pub fn symbol_len(self) -> usize {
        self.fft() + self.guard()
    }

    /// Carrier spacing (Hz).
    pub fn spacing_hz(self) -> f64 {
        RATE / self.fft() as f64
    }

    pub fn index(self) -> usize {
        self as usize
    }

    /// Carriers never transmitted (Table 50): mode A drops {−1, 0, 1}, the others drop {0}.
    pub fn unused(self, k: i32) -> bool {
        match self {
            Mode::A => (-1..=1).contains(&k),
            _ => k == 0,
        }
    }

    /// Frequency reference carriers (Table 51), present in every symbol.
    pub fn freq_pilots(self) -> [i32; 3] {
        [[18, 54, 72], [16, 48, 64], [11, 33, 44], [7, 21, 28]][self.index()]
    }

    /// Gain reference lattice (x, y, k0): in symbol s the pilots sit on k = k0 + x·(s mod y) + x·y·p.
    fn lattice(self) -> (i32, i32, i32) {
        [(4, 5, 2), (2, 3, 1), (2, 2, 1), (1, 3, 1)][self.index()]
    }

    /// Symbols of the first frame of a super frame that carry the SDC.
    pub fn sdc_symbols(self) -> usize {
        [2, 2, 3, 3][self.index()]
    }
}

/// Active carrier range [kmin, kmax] for a mode and spectrum occupancy (Tables 48/49); `None` for a
/// combination the standard does not define.
pub fn spectrum(mode: Mode, so: u8) -> Option<(i32, i32)> {
    const R: [[Option<(i32, i32)>; 6]; 4] = [
        [Some((2, 102)), Some((2, 114)), Some((-102, 102)), Some((-114, 114)), Some((-98, 314)), Some((-110, 350))],
        [Some((1, 91)), Some((1, 103)), Some((-91, 91)), Some((-103, 103)), Some((-87, 279)), Some((-99, 311))],
        [None, None, None, Some((-69, 69)), None, Some((-67, 213))],
        [None, None, None, Some((-44, 44)), None, Some((-43, 135))],
    ];
    R[mode.index()].get(so as usize).copied().flatten()
}

/// Nominal bandwidth (kHz) of a spectrum-occupancy code, for display.
pub fn so_bandwidth_khz(so: u8) -> f64 {
    [4.5, 5.0, 9.0, 10.0, 18.0, 20.0].get(so as usize).copied().unwrap_or(10.0)
}

/// SDC data-field length in bytes (Table 21) for SDC mode 0 (16-QAM) or 1 (4-QAM).
pub fn sdc_data_bytes(mode: Mode, so: u8, sdc_mode: u8) -> Option<usize> {
    const L: [[[i16; 6]; 2]; 4] = [
        [[37, 43, 85, 97, 184, 207], [17, 20, 41, 47, 91, 102]],
        [[28, 33, 66, 76, 143, 161], [13, 15, 32, 37, 70, 79]],
        [[-1, -1, -1, 68, -1, 147], [-1, -1, -1, 32, -1, 72]],
        [[-1, -1, -1, 33, -1, 78], [-1, -1, -1, 15, -1, 38]],
    ];
    let v = *L[mode.index()].get(sdc_mode as usize)?.get(so as usize)?;
    (v > 0).then_some(v as usize)
}

/// MSC cells per super frame (NSFA) and per multiplex frame (NMUX), Tables 41–45. The NSFA − 3·NMUX
/// dummy cells at the end carry nothing.
pub fn msc_capacity(mode: Mode, so: u8) -> Option<(usize, usize)> {
    const C: [[(usize, usize); 6]; 4] = [
        [(3778, 1259), (4268, 1422), (7897, 2632), (8877, 2959), (16394, 5464), (18354, 6118)],
        [(2900, 966), (3330, 1110), (6153, 2051), (7013, 2337), (12747, 4249), (14323, 4774)],
        [(0, 0), (0, 0), (0, 0), (5532, 1844), (0, 0), (11603, 3867)],
        [(0, 0), (0, 0), (0, 0), (3679, 1226), (0, 0), (7819, 2606)],
    ];
    let c = *C[mode.index()].get(so as usize)?;
    (c.0 > 0).then_some(c)
}

/// Time reference cells of symbol 0 (Table 52): (carrier, phase in 1/1024 turns).
const TIME_REFS: [&[(i32, i32)]; 4] = [
    &[
        (17, 973), (18, 205), (19, 717), (21, 264), (28, 357), (29, 357), (32, 952), (33, 440), (39, 856), (40, 88),
        (41, 88), (53, 68), (54, 836), (55, 836), (56, 836), (60, 1008), (61, 1008), (63, 752), (71, 215), (72, 215),
        (73, 727),
    ],
    &[
        (14, 304), (16, 331), (18, 108), (20, 620), (24, 192), (26, 704), (32, 44), (36, 432), (42, 588), (44, 844),
        (48, 651), (49, 651), (50, 651), (54, 460), (56, 460), (62, 944), (64, 555), (66, 940), (68, 428),
    ],
    &[
        (8, 722), (10, 466), (11, 214), (12, 214), (14, 479), (16, 516), (18, 260), (22, 577), (24, 662), (28, 3),
        (30, 771), (32, 392), (33, 392), (36, 37), (38, 37), (42, 474), (44, 242), (45, 242), (46, 754),
    ],
    &[
        (5, 636), (6, 124), (7, 788), (8, 788), (9, 200), (11, 688), (12, 152), (14, 920), (15, 920), (17, 644),
        (18, 388), (20, 652), (21, 1014), (23, 176), (24, 176), (26, 752), (27, 496), (28, 332), (29, 432), (30, 964),
        (32, 452),
    ],
];

pub fn time_refs(mode: Mode) -> &'static [(i32, i32)] {
    TIME_REFS[mode.index()]
}

/// FAC cells (Tables 85–88): per symbol, the carriers.
const FAC: [&[(usize, &[i32])]; 4] = [
    &[
        (2, &[26, 46, 66, 86]),
        (3, &[10, 30, 50, 70, 90]),
        (4, &[14, 22, 34, 62, 74, 94]),
        (5, &[26, 38, 58, 66, 78]),
        (6, &[22, 30, 42, 62, 70, 82]),
        (7, &[26, 34, 46, 66, 74, 86]),
        (8, &[10, 30, 38, 50, 58, 70, 78, 90]),
        (9, &[14, 22, 34, 42, 62, 74, 82, 94]),
        (10, &[26, 38, 46, 66, 86]),
        (11, &[10, 30, 50, 70, 90]),
        (12, &[14, 34, 74, 94]),
        (13, &[38, 58, 78]),
    ],
    &[
        (2, &[13, 25, 43, 55, 67]),
        (3, &[15, 27, 45, 57, 69]),
        (4, &[17, 29, 47, 59, 71]),
        (5, &[19, 31, 49, 61, 73]),
        (6, &[9, 21, 33, 51, 63, 75]),
        (7, &[11, 23, 35, 53, 65, 77]),
        (8, &[13, 25, 37, 55, 67, 79]),
        (9, &[15, 27, 39, 57, 69, 81]),
        (10, &[17, 29, 41, 59, 71, 83]),
        (11, &[19, 31, 43, 61, 73]),
        (12, &[21, 33, 45, 63, 75]),
        (13, &[23, 35, 47, 65, 77]),
    ],
    &[
        (3, &[9, 21, 45, 57]),
        (4, &[23, 35, 47]),
        (5, &[13, 25, 37, 49]),
        (6, &[15, 27, 39, 51]),
        (7, &[5, 17, 29, 41, 53]),
        (8, &[7, 19, 31, 43, 55]),
        (9, &[9, 21, 45, 57]),
        (10, &[23, 35, 47]),
        (11, &[13, 25, 37, 49]),
        (12, &[15, 27, 39, 51]),
        (13, &[5, 17, 29, 41, 53]),
        (14, &[7, 19, 31, 43, 55]),
        (15, &[9, 21, 45, 57]),
        (16, &[23, 35, 47]),
        (17, &[13, 25, 37, 49]),
        (18, &[15, 27, 39, 51]),
    ],
    &[
        (3, &[9, 18, 27]),
        (4, &[10, 19]),
        (5, &[11, 20, 29]),
        (6, &[12, 30]),
        (7, &[13, 22, 31]),
        (8, &[5, 14, 23, 32]),
        (9, &[6, 15, 24, 33]),
        (10, &[16, 25, 34]),
        (11, &[8, 17, 26, 35]),
        (12, &[9, 18, 27, 36]),
        (13, &[10, 19, 37]),
        (14, &[11, 20, 29]),
        (15, &[12, 30]),
        (16, &[13, 22, 31]),
        (17, &[5, 14, 23, 32]),
        (18, &[6, 15, 24, 33]),
        (19, &[16, 25, 34]),
        (20, &[8, 17, 26, 35]),
        (21, &[9, 18, 27, 36]),
        (22, &[10, 19, 37]),
    ],
];

fn modulo(v: i32, m: i32) -> i32 {
    v.rem_euclid(m)
}

/// Phase (1/1024 turns) of a frequency reference cell (Table 51; mode D's 7 and 21 flip every symbol).
fn freq_phase(mode: Mode, s: usize, k: i32) -> i32 {
    let odd = (s % 2) as i32 * 512;
    match (mode, k) {
        (Mode::A, 18) => 205,
        (Mode::A, 54) => 836,
        (Mode::A, 72) => 215,
        (Mode::B, 16) => 331,
        (Mode::B, 48) => 651,
        (Mode::B, 64) => 555,
        (Mode::C, 11) => 214,
        (Mode::C, 33) => 392,
        (Mode::C, 44) => 242,
        (Mode::D, 7) => modulo(788 + odd, 1024),
        (Mode::D, 21) => modulo(1014 + odd, 1024),
        (Mode::D, 28) => 332,
        _ => 0,
    }
}

/// Phase (1/1024 turns) of the gain reference on carrier `k` of symbol `s` (§8.4.4.3, Tables 53–57).
fn gain_phase(mode: Mode, s: usize, k: i32) -> i32 {
    const WA: [[i32; 3]; 5] = [[228, 341, 455], [455, 569, 683], [683, 796, 910], [910, 0, 114], [114, 228, 341]];
    const ZA: [[i32; 3]; 5] = [[0, 81, 248], [18, 106, 106], [122, 116, 31], [129, 129, 39], [33, 32, 111]];
    const WB: [[i32; 5]; 3] = [[512, 0, 512, 0, 512], [0, 512, 0, 512, 0], [512, 0, 512, 0, 512]];
    const ZB: [[i32; 5]; 3] = [[0, 57, 164, 64, 12], [168, 255, 161, 106, 118], [25, 232, 132, 233, 38]];
    const WC: [[i32; 10]; 2] =
        [[465, 372, 279, 186, 93, 0, 931, 838, 745, 652], [931, 838, 745, 652, 559, 465, 372, 279, 186, 93]];
    const ZC: [[i32; 10]; 2] =
        [[0, 76, 29, 76, 9, 190, 161, 248, 33, 108], [179, 178, 83, 253, 127, 105, 101, 198, 250, 145]];
    const WD: [[i32; 8]; 3] =
        [[366, 439, 512, 585, 658, 731, 805, 878], [731, 805, 878, 951, 0, 73, 146, 219], [73, 146, 219, 293, 366, 439, 512, 585]];
    const ZD: [[i32; 8]; 3] =
        [[0, 240, 17, 60, 220, 38, 151, 101], [110, 7, 78, 82, 175, 150, 106, 25], [165, 7, 252, 124, 253, 177, 197, 142]];
    let (x, y, k0) = mode.lattice();
    let (n, m) = (s % y as usize, s / y as usize);
    let p = (k - k0 - n as i32 * x) / (x * y);
    let s1 = 1 + s as i32;
    let phase = match mode {
        Mode::A => 4 * ZA[n][m] + p * WA[n][m] + p * p * s1 * 36,
        Mode::B => 4 * ZB[n][m] + p * WB[n][m] + p * p * s1 * 12,
        Mode::C => 4 * ZC[n][m] + p * WC[n][m] + p * p * s1 * 12,
        Mode::D => 4 * ZD[n][m] + p * WD[n][m] + p * p * s1 * 14,
    };
    modulo(phase, 1024)
}

/// The two outermost gain references on each edge are boosted (amplitude 2 instead of √2).
fn boosted(mode: Mode, so: u8, k: i32) -> bool {
    let Some((lo, hi)) = spectrum(mode, so) else { return false };
    let step = match mode {
        Mode::A => 4,
        Mode::B | Mode::C => 2,
        Mode::D => 1,
    };
    k == lo || k == lo + step || k == hi || k == hi - step
}

/// A reference cell's value from its phase (1/1024 turns) and amplitude.
fn cell(phase: i32, amp: f32) -> Complex32 {
    Complex32::from_polar(amp, std::f32::consts::TAU * phase as f32 / 1024.0)
}

/// The cell map of one mode and spectrum occupancy.
pub struct Grid {
    pub mode: Mode,
    pub so: u8,
    pub kmin: i32,
    pub kmax: i32,
    /// `refs[s][k − kmin]`: the known value of a reference cell, `None` for a data or unused cell.
    refs: Vec<Vec<Option<Complex32>>>,
    /// FAC cells (symbol, carrier) in transmission order.
    pub fac: Vec<(usize, i32)>,
    /// SDC cells of the super frame's first frame.
    pub sdc: Vec<(usize, i32)>,
    /// MSC cells of each frame of the super frame.
    pub msc: [Vec<(usize, i32)>; FRAMES],
}

impl Grid {
    pub fn new(mode: Mode, so: u8) -> Option<Grid> {
        let (kmin, kmax) = spectrum(mode, so)?;
        let ns = mode.symbols_per_frame();
        let width = (kmax - kmin + 1) as usize;
        let rt2 = std::f32::consts::SQRT_2;
        let mut refs = vec![vec![None; width]; ns];
        for (s, row) in refs.iter_mut().enumerate() {
            let mut set = |k: i32, v: Complex32| {
                if (kmin..=kmax).contains(&k) && !mode.unused(k) {
                    row[(k - kmin) as usize] = Some(v);
                }
            };
            let (x, y, k0) = mode.lattice();
            let base = k0 + x * (s as i32 % y);
            for k in kmin..=kmax {
                if modulo(k - base, x * y) == 0 {
                    set(k, cell(gain_phase(mode, s, k), if boosted(mode, so, k) { 2.0 } else { rt2 }));
                }
            }
            for k in mode.freq_pilots() {
                set(k, cell(freq_phase(mode, s, k), rt2));
            }
            if s == 0 {
                for &(k, ph) in time_refs(mode) {
                    set(k, cell(ph, rt2));
                }
            }
        }
        let fac: Vec<(usize, i32)> =
            FAC[mode.index()].iter().flat_map(|&(s, ks)| ks.iter().map(move |&k| (s, k))).collect();
        let data = |s: usize, k: i32| !mode.unused(k) && refs[s][(k - kmin) as usize].is_none();
        let sdc: Vec<(usize, i32)> =
            (0..mode.sdc_symbols()).flat_map(|s| (kmin..=kmax).map(move |k| (s, k))).filter(|&(s, k)| data(s, k)).collect();
        let msc = std::array::from_fn(|f| {
            (0..ns)
                .flat_map(|s| (kmin..=kmax).map(move |k| (s, k)))
                .filter(|&(s, k)| data(s, k) && !fac.contains(&(s, k)) && !(f == 0 && s < mode.sdc_symbols()))
                .collect()
        });
        Some(Grid { mode, so, kmin, kmax, refs, fac, sdc, msc })
    }

    /// The known value of the cell (s, k), if it is a reference cell.
    pub fn reference(&self, s: usize, k: i32) -> Option<Complex32> {
        self.refs[s].get((k - self.kmin) as usize).copied().flatten()
    }

    /// Whether carrier `k` lies on the gain lattice in symbol `s`, and the symbol phase (s mod y)
    /// at which carrier `k` is a gain reference (`None` if it never is).
    pub fn gain_phase_of(&self, k: i32) -> Option<usize> {
        let (x, y, k0) = self.mode.lattice();
        (modulo(k - k0, x) == 0 && !self.mode.unused(k)).then(|| modulo((k - k0) / x, y) as usize)
    }

    /// Lattice period in symbols (y).
    pub fn pilot_period(&self) -> usize {
        self.mode.lattice().1 as usize
    }
}
