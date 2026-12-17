//! DRM30 OFDM robustness modes A–D and the cell grid, from `docs/specs/drm.md` §2 (ES 201 980
//! Tables 2/47/48/49/50). Base elementary period T = 1/12000 s, so every length here is a sample
//! count at the 12 kHz baseband.
//!
//! The spec gives the OFDM parameters exactly but notes (§9.2) that the full per-mode scattered-
//! pilot lattice and the FAC/SDC/MSC cell partition tables must be copied from the standard before a
//! bit-exact receiver is possible. This module therefore uses the exact mode parameters and carrier
//! ranges, and a **self-consistent** pilot/FAC/SDC/MSC partition shared by the synthesiser and the
//! receiver, so the whole chain round-trips. See the `shortcut:` note on [`Grid`].

/// Base sample rate (Hz): the DRM elementary period is 1/12000 s.
pub const RATE: f64 = 12_000.0;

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

    /// FFT size = useful-part samples Tu/T (Table 2.1).
    pub fn fft(self) -> usize {
        match self {
            Mode::A => 288,
            Mode::B => 256,
            Mode::C => 176,
            Mode::D => 112,
        }
    }

    /// Guard-interval samples Tg/T (Table 2.1).
    pub fn guard(self) -> usize {
        match self {
            Mode::A => 32,
            Mode::B => 64,
            Mode::C => 64,
            Mode::D => 88,
        }
    }

    /// OFDM symbols per 400 ms transmission frame Ns (Table 2.1).
    pub fn symbols_per_frame(self) -> usize {
        match self {
            Mode::A => 15,
            Mode::B => 15,
            Mode::C => 20,
            Mode::D => 24,
        }
    }

    /// Whole-symbol length (useful + guard), in samples.
    pub fn symbol_len(self) -> usize {
        self.fft() + self.guard()
    }

    /// Samples in one 400 ms transmission frame.
    pub fn frame_len(self) -> usize {
        self.symbol_len() * self.symbols_per_frame()
    }

    pub fn index(self) -> usize {
        Mode::ALL.iter().position(|&m| m == self).unwrap()
    }

    pub fn from_index(i: usize) -> Option<Mode> {
        Mode::ALL.get(i).copied()
    }

    /// Active carrier range [kmin, kmax] for spectrum occupancy 3 (10 kHz), ES 201 980 Table 49.
    /// k = 0 is the reference (DC) carrier. Only SO 3 is laid out here (see [`Grid`] `shortcut:`).
    fn carrier_range(self) -> (i32, i32) {
        match self {
            Mode::A => (-114, 114),
            Mode::B => (-103, 103),
            Mode::C => (-69, 69),
            Mode::D => (-44, 44),
        }
    }

    /// Carriers never transmitted (ES 201 980 Table 50): mode A drops {−1,0,1}, the others drop {0}.
    fn unused(self, k: i32) -> bool {
        match self {
            Mode::A => (-1..=1).contains(&k),
            _ => k == 0,
        }
    }

    /// Active carrier indices (DC-relative), low to high, with the unused carriers removed.
    pub fn carriers(self) -> Vec<i32> {
        let (lo, hi) = self.carrier_range();
        (lo..=hi).filter(|&k| !self.unused(k)).collect()
    }
}

/// Nominal bandwidth (kHz) of a spectrum-occupancy code (Table 2.2), for display.
pub fn so_bandwidth_khz(so: u8) -> f64 {
    [4.5, 5.0, 9.0, 10.0, 18.0, 20.0].get(so as usize).copied().unwrap_or(10.0)
}

/// Which logical channel a cell carries.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cell {
    /// Scattered gain-reference pilot (known value, used for channel estimation).
    Pilot,
    /// Fast Access Channel (4-QAM).
    Fac,
    /// Service Description Channel (first symbol of the super frame's first frame).
    Sdc,
    /// Main Service Channel.
    Msc,
}

/// The time/frequency cell map of one mode: for every (symbol, carrier) within a frame, what it
/// carries, plus the known pilot values. `super_first` marks the first frame of a 3-frame super
/// frame, whose symbol 0 carries the SDC.
///
/// shortcut: the pilot lattice (freq spacing 4, time step 1), the FAC region (each frame's last
/// symbol) and the SDC region (super-frame symbol 0) are a self-consistent stand-in for the exact
/// ES 201 980 §7/§8.4 cell tables, which the spec (§9.2) says must be transcribed from the standard.
/// Upgrade to the real tables for interoperability with on-air DRM; the structure (sync, pilots,
/// QAM, coding, FAC→SDC→MSC) is already in place.
pub struct Grid {
    pub mode: Mode,
    pub carriers: Vec<i32>,
    /// `kind[s][i]` is the cell type of the i-th active carrier in symbol s of a frame.
    kind: Vec<Vec<Cell>>,
    /// Known pilot value for an (s, carrier index) that is a pilot.
    pilot: Vec<Vec<num_complex::Complex32>>,
}

/// Pilot lattice: frequency spacing and per-symbol time shift.
const PILOT_SPACING: usize = 4;
/// OFDM symbols at the end of each frame that carry the FAC, and at the start of the super frame
/// that carry the SDC. Two keeps the FAC/SDC big enough even in mode D.
pub const FAC_SYMBOLS: usize = 2;
pub const SDC_SYMBOLS: usize = 3;

impl Grid {
    pub fn new(mode: Mode) -> Self {
        let carriers = mode.carriers();
        let ns = mode.symbols_per_frame();
        let mut kind = vec![vec![Cell::Msc; carriers.len()]; ns];
        let mut pilot = vec![vec![num_complex::Complex32::default(); carriers.len()]; ns];
        for (s, row) in kind.iter_mut().enumerate() {
            for (i, &k) in carriers.iter().enumerate() {
                // Scattered pilot on the diagonal lattice.
                if (k - s as i32).rem_euclid(PILOT_SPACING as i32) == 0 {
                    row[i] = Cell::Pilot;
                    pilot[s][i] = pilot_value(k, s);
                } else if s >= ns - FAC_SYMBOLS {
                    row[i] = Cell::Fac; // FAC in each frame's last FAC_SYMBOLS symbols
                }
            }
        }
        Self { mode, carriers, kind, pilot }
    }

    /// The cell type of carrier index `i` in symbol `s`, given whether this is the super frame's
    /// first frame (its symbol 0 data cells carry the SDC).
    pub fn cell(&self, s: usize, i: usize, super_first: bool) -> Cell {
        let c = self.kind[s][i];
        if super_first && s < SDC_SYMBOLS && c == Cell::Msc {
            Cell::Sdc
        } else {
            c
        }
    }

    pub fn pilot_value(&self, s: usize, i: usize) -> num_complex::Complex32 {
        self.pilot[s][i]
    }

    /// Indices (into `carriers`) of the cells of `want` in symbol `s`, in carrier order.
    pub fn cells_of(&self, s: usize, want: Cell, super_first: bool) -> Vec<usize> {
        (0..self.carriers.len()).filter(|&i| self.cell(s, i, super_first) == want).collect()
    }
}

/// Boosted BPSK pilot value from a fixed pattern of (carrier, symbol): amplitude 4/3 as in DRM gain
/// pilots, sign from a cheap hash so the pattern is non-trivial but deterministic.
fn pilot_value(k: i32, s: usize) -> num_complex::Complex32 {
    let h = (k.unsigned_abs() as usize).wrapping_mul(2_654_435_761).wrapping_add(s.wrapping_mul(40_503));
    let sign = if (h >> 16) & 1 == 0 { 1.0 } else { -1.0 };
    num_complex::Complex32::new(1.333_333_3 * sign, 0.0)
}
