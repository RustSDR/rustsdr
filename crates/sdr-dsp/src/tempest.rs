// Ported from TempestSDR (GPL-3.0), © Martin Marinov: the screen method, written anew.
//! Emanation lab for your own equipment (receive only): what your own screen and keyboard give off.
//!
//! [`Screen`] rebuilds a picture from the radiated pixel stream of your own monitor, as TempestSDR
//! does (Martin Marinov, github.com/martinmarinov/TempestSDR, GPL-3.0; its method is ported here,
//! written anew): take the magnitude of the IQ near a harmonic of the pixel clock, find the exact
//! frame period by an FFT (Wiener–Khinchin) autocorrelation around the period of the resolution and
//! refresh you picked, fold the samples into rows and columns, average a few frames, and rotate the
//! picture so the blanking interval sits at the edges. The period is re-measured every averaging
//! block, so a slowly drifting clock does not smear the picture vertically over time.
//!
//! [`Keys`] and [`Templates`] are the keyboard lab exercise of "Keystroke Detection by Exploiting
//! Unintended RF Emission from Repaired USB Keyboards" (arXiv 2509.00043, CC BY 4.0): find a
//! burst, normalise it to its 99th percentile and clip, zero what is below half scale, pick the
//! peaks at least 2/3 of a USB bit apart, turn them into an edge series of bit slots, and match it
//! against templates by counting edges in common. Here the templates are bursts the user recorded
//! in the same session by pressing keys when asked, never a bundled or reference set.

use num_complex::Complex32;
use rustfft::FftPlanner;

/// A display mode's total line length and line count (blanking included) and its refresh rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    pub htotal: usize,
    pub vtotal: usize,
    pub refresh_hz: f64,
}

impl Timing {
    pub fn pixel_hz(&self) -> f64 {
        self.htotal as f64 * self.vtotal as f64 * self.refresh_hz
    }
}

/// Common display modes (VESA DMT and CEA-861 timings): name, total pixels per line, total lines,
/// pixel clock in MHz. Pick your own monitor's mode; other refresh rates change the clock.
pub const MODES: [(&str, usize, usize, f64); 13] = [
    ("640 × 480", 800, 525, 25.175),
    ("800 × 600", 1056, 628, 40.0),
    ("1024 × 768", 1344, 806, 65.0),
    ("1280 × 720", 1650, 750, 74.25),
    ("1280 × 1024", 1688, 1066, 108.0),
    ("1366 × 768", 1792, 798, 85.5),
    ("1440 × 900", 1904, 934, 106.5),
    ("1600 × 900", 1800, 1000, 108.0),
    ("1680 × 1050", 2240, 1089, 146.25),
    ("1920 × 1080", 2200, 1125, 148.5),
    ("1920 × 1200", 2080, 1235, 154.0),
    ("2560 × 1440", 2720, 1481, 241.5),
    ("3840 × 2160", 4400, 2250, 594.0),
];

/// The demo radio's test screen: 80 × 48 visible in 100 × 60 totals at 50 Hz (a 300 kHz pixel
/// clock, so its 1000th harmonic is on 300 MHz).
pub const DEMO_SCREEN: Timing = Timing { htotal: 100, vtotal: 60, refresh_hz: 50.0 };
pub const DEMO_ACTIVE: (usize, usize) = (80, 48);

/// `n` harmonics of the pixel clock the radio reaches (`ranges` empty: all), from about `n / 2`
/// below `near_hz` upwards.
pub fn harmonics(pixel_hz: f64, near_hz: f64, ranges: &[(f64, f64)], n: usize) -> Vec<f64> {
    if pixel_hz <= 0.0 {
        return Vec::new();
    }
    let first = ((near_hz / pixel_hz).round() as usize).saturating_sub(n / 2).max(1);
    (first..first + 20_000)
        .map(|k| k as f64 * pixel_hz)
        .filter(|hz| ranges.is_empty() || ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(hz)))
        .take(n)
        .collect()
}

/// A test picture (0 black … 1 white), `w` × `h`: a border, a diagonal and a filled block.
pub fn test_picture(w: usize, h: usize) -> Vec<f32> {
    let mut p = vec![0.0; w * h];
    for y in 0..h {
        for x in 0..w {
            let border = x < 2 || y < 2 || x >= w - 2 || y >= h - 2;
            let diagonal = (x * h).abs_diff(y * w) < w.max(h) * 2;
            let block = (w / 8..w * 3 / 8).contains(&x) && (h / 2..h * 7 / 8).contains(&y);
            p[y * w + x] = if border || diagonal || block { 1.0 } else { 0.0 };
        }
    }
    p
}

/// One frame of a monitor's radiated amplitude, `per_pixel` samples per pixel: the picture in
/// the top-left `active` corner, blanking elsewhere, on a carrier that never quite goes off.
pub fn screen_frame(t: &Timing, active: (usize, usize), picture: &[f32], per_pixel: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(t.htotal * t.vtotal * per_pixel);
    for y in 0..t.vtotal {
        for x in 0..t.htotal {
            let v = if x < active.0 && y < active.1 { picture[y * active.0 + x] } else { 0.0 };
            out.extend(std::iter::repeat_n(0.2 + v, per_pixel));
        }
    }
    out
}

/// The envelope is averaged down to about this rate to search for the frame period.
const SEARCH_RATE: f64 = 2e6;
/// How far from the picked refresh rate the frame period is searched (±).
const SEARCH_TOL: f64 = 0.005;
/// Frames averaged into one picture.
const FRAMES: usize = 16;
/// Correlation at the frame period above which a repeating picture counts as found.
const FOUND: f32 = 0.3;
/// Widest picture made, columns.
const MAX_W: usize = 1024;
/// Common display refresh rates fall in this band (Hz); auto-detect searches the frame period here.
const REFRESH_LO: f64 = 48.0;
const REFRESH_HI: f64 = 92.0;

/// What [`detect`] found: the display timing, and how strong the frame and line periods were (0…1).
#[derive(Clone, Copy, Debug)]
pub struct Detected {
    pub timing: Timing,
    pub frame_strength: f32,
    pub line_strength: f32,
}

/// Width, height and 8-bit grey pixels, top row first.
pub type Picture = (usize, usize, Vec<u8>);

/// Rebuilds the picture of the monitor whose pixel-clock harmonic is in the IQ.
pub struct Screen {
    rate: f64,
    timing: Timing,
    /// Averaging factor and the averaged envelope collected for the frame-period search.
    dec: usize,
    search: Vec<f32>,
    part: (f32, usize),
    /// Frame period in samples, once found, and the correlation there.
    frame: Option<f64>,
    lock: f32,
    w: usize,
    acc: Vec<f32>,
    cnt: Vec<f32>,
    /// Position in the frame (samples) and frames folded since the last picture.
    t: f64,
    folded: usize,
    picture: Option<Picture>,
    pictures: u64,
    /// Radius (pixels) of the horizontal low-pass over each picture row; 0 is off.
    lowpass: usize,
    /// If set, the mode is auto-detected from the first envelope (candidate `(htotal, vtotal)`s)
    /// instead of taken from `timing`; cleared once a mode is found.
    auto: Option<Vec<(usize, usize)>>,
    detected: Option<Detected>,
}

impl Screen {
    pub fn new(timing: Timing, rate: f64) -> Self {
        let dec = ((rate / SEARCH_RATE).round() as usize).max(1);
        Self { rate, timing, dec, search: Vec::new(), part: (0.0, 0), frame: None, lock: 0.0, w: 0, acc: Vec::new(), cnt: Vec::new(), t: 0.0, folded: 0, picture: None, pictures: 0, lowpass: 0, auto: None, detected: None }
    }

    /// Detect the mode from the first envelope rather than using the one given to `new`, choosing
    /// among the candidate `(htotal, vtotal)` pairs. Call before feeding.
    pub fn arm_auto(&mut self, modes: Vec<(usize, usize)>) {
        self.auto = Some(modes);
    }

    /// The mode auto-detect settled on, once it has (the timing it found is also in [`Screen::timing`]).
    pub fn detected(&self) -> Option<Detected> {
        self.detected
    }

    /// Low-pass each row of the picture horizontally by this radius (pixels), to lift weak video out
    /// of the noise (the "Lpass" of the write-ups). 0 is off; takes effect from the next picture.
    pub fn set_lowpass(&mut self, radius: usize) {
        self.lowpass = radius;
    }

    pub fn timing(&self) -> Timing {
        self.timing
    }

    /// The refresh rate measured from the frame period, once searched.
    pub fn refresh_hz(&self) -> Option<f64> {
        self.frame.map(|f| self.rate / f)
    }

    /// How alike one frame is to the next, 0 … 1 (noise: about 0).
    pub fn lock(&self) -> f32 {
        self.lock
    }

    /// A repeating picture was found.
    pub fn found(&self) -> bool {
        self.frame.is_some() && self.lock >= FOUND
    }

    /// The newest picture (width, height, 8-bit grey, top row first) and how many were made.
    pub fn picture(&self) -> Option<(&Picture, u64)> {
        self.picture.as_ref().map(|p| (p, self.pictures))
    }

    pub fn feed(&mut self, iq: &[Complex32]) {
        match self.frame {
            None => self.collect(iq),
            Some(f) => self.fold(iq, f),
        }
    }

    fn collect(&mut self, iq: &[Complex32]) {
        for z in iq {
            self.part.0 += z.norm();
            self.part.1 += 1;
            if self.part.1 == self.dec {
                self.search.push(self.part.0 / self.dec as f32);
                self.part = (0.0, 0);
            }
        }
        let rate_dec = self.rate / self.dec as f64;
        // Auto-detect needs a few frames to resolve the line period; a picked mode needs only ~2.
        let need = if self.auto.is_some() {
            (rate_dec / REFRESH_LO * 4.0) as usize
        } else {
            (rate_dec / self.timing.refresh_hz * (1.0 + SEARCH_TOL) * 2.2) as usize
        };
        if self.search.len() < need.max(64) {
            return;
        }
        if let Some(modes) = self.auto.take() {
            match detect(&self.search, rate_dec, &modes) {
                Some(d) => (self.timing, self.detected) = (d.timing, Some(d)),
                // No mode matched yet: keep collecting and try again with more envelope.
                None => {
                    self.auto = Some(modes);
                    (self.search, self.part) = (Vec::new(), (0.0, 0));
                    return;
                }
            }
        }
        let nominal = rate_dec / self.timing.refresh_hz;
        let (lag, lock) = frame_lag(&self.search, nominal * (1.0 - SEARCH_TOL), nominal * (1.0 + SEARCH_TOL));
        let f = lag * self.dec as f64;
        self.lock = lock;
        self.frame = Some(f);
        self.search = Vec::new();
        self.part = (0.0, 0);
        let line = f / self.timing.vtotal as f64;
        self.w = self.timing.htotal.min(line as usize).clamp(1, MAX_W);
        let n = self.w * self.timing.vtotal;
        (self.acc, self.cnt) = (vec![0.0; n], vec![0.0; n]);
    }

    fn fold(&mut self, iq: &[Complex32], frame: f64) {
        let (h, w) = (self.timing.vtotal, self.w);
        let line = frame / h as f64;
        for z in iq {
            let e = z.norm();
            // The same decimated envelope the search used, kept so finish() can re-measure the period.
            self.part.0 += e;
            self.part.1 += 1;
            if self.part.1 == self.dec {
                self.search.push(self.part.0 / self.dec as f32);
                self.part = (0.0, 0);
            }
            let row = ((self.t / line) as usize).min(h - 1);
            let col = (((self.t - row as f64 * line) / line * w as f64) as usize).min(w - 1);
            self.acc[row * w + col] += e;
            self.cnt[row * w + col] += 1.0;
            self.t += 1.0;
            if self.t >= frame {
                self.t -= frame;
                self.folded += 1;
                if self.folded == FRAMES {
                    self.finish();
                }
            }
        }
    }

    /// Turns the folded frames into a picture and starts folding the next ones.
    fn finish(&mut self) {
        let (h, w) = (self.timing.vtotal, self.w);
        let mut img: Vec<f32> = self.acc.iter().zip(&self.cnt).map(|(a, c)| if *c > 0.0 { a / c } else { 0.0 }).collect();
        // Horizontal blanking is about 5–25 % of a line, vertical about 1–25 % of the frame.
        let col = blank_start(&(0..w).map(|x| (0..h).map(|y| img[y * w + x]).sum::<f32>()).collect::<Vec<_>>(), 0.05, 0.25);
        let row = blank_start(&(0..h).map(|y| img[y * w..(y + 1) * w].iter().sum::<f32>()).collect::<Vec<_>>(), 0.01, 0.25);
        // One rotation of the whole raster: the scan runs on from the end of one line into the next.
        img.rotate_left(row * w + col);
        smooth_rows(&mut img, w, self.lowpass);
        let mut sorted = img.clone();
        sorted.sort_by(f32::total_cmp);
        let (lo, hi) = (sorted[sorted.len() / 50], sorted[sorted.len() * 49 / 50]);
        let span = (hi - lo).max(1e-12);
        let grey = img.iter().map(|v| ((v - lo) / span * 255.0).clamp(0.0, 255.0) as u8).collect();
        self.picture = Some((w, h, grey));
        self.pictures += 1;
        self.folded = 0;
        self.acc.iter_mut().chain(self.cnt.iter_mut()).for_each(|v| *v = 0.0);
        // Re-sync: re-measure the frame period from the envelope gathered while folding, so the
        // next frames fold at the clock's current rate instead of the first measurement. The window
        // is narrow (around the period in use), so it tracks drift but cannot jump to a wrong peak.
        if let Some(frame) = self.frame {
            let nominal = frame / self.dec as f64;
            if self.search.len() as f64 > nominal * (1.0 + SEARCH_TOL) * 2.2 {
                let (lag, lock) = frame_lag(&self.search, nominal * (1.0 - SEARCH_TOL), nominal * (1.0 + SEARCH_TOL));
                self.frame = Some(lag * self.dec as f64);
                self.lock = lock;
            }
        }
        self.search = Vec::new();
        self.part = (0.0, 0);
    }
}

/// The lag between `lo` and `hi` (samples) at which `x` is most like itself, with sub-sample
/// precision, and the correlation there (0 … 1). The peak lag is found from one FFT autocorrelation
/// over the whole series (so the search window can widen at no extra cost); the returned correlation
/// and the sub-sample parabola use the exact normalised correlation at the peak and its neighbours.
fn frame_lag(x: &[f32], lo: f64, hi: f64) -> (f64, f32) {
    let mean = x.iter().sum::<f32>() / x.len() as f32;
    let x: Vec<f32> = x.iter().map(|v| v - mean).collect();
    let (lo, hi) = (lo.floor().max(1.0) as usize, (hi.ceil() as usize).min(x.len() / 2));
    if hi <= lo {
        return (lo as f64, 0.0);
    }
    let m = x.len() - hi - 1;
    let corr = |lag: usize| {
        let (mut xy, mut xx, mut yy) = (0f64, 0f64, 0f64);
        for i in 0..m {
            let (a, b) = (x[i] as f64, x[i + lag] as f64);
            xy += a * b;
            xx += a * a;
            yy += b * b;
        }
        (xy / (xx * yy).sqrt().max(1e-30)) as f32
    };
    let r = acf_fft(&x);
    let best = (lo..=hi).max_by(|&a, &b| r[a].total_cmp(&r[b])).unwrap_or(lo);
    // Parabola through the peak and its neighbours, using the exact normalised correlation.
    let (a, b, d) = (corr(best - 1), corr(best), corr(best + 1));
    let den = a - 2.0 * b + d;
    let frac = if den < 0.0 { (0.5 * (a - d) / den).clamp(-0.5, 0.5) } else { 0.0 };
    (best as f64 + frac as f64, b.max(0.0))
}

/// Unbiased autocorrelation of the real series `x` by FFT (Wiener–Khinchin): the inverse transform
/// of the power spectrum, zero-padded so lags do not wrap, each lag divided by how many products
/// it had. Lag 0 first; its overall scale does not matter, only where the peak is.
fn acf_fft(x: &[f32]) -> Vec<f32> {
    let n = x.len();
    if n == 0 {
        return Vec::new();
    }
    let size = (2 * n).next_power_of_two();
    let mut b: Vec<Complex32> = x.iter().map(|&v| Complex32::new(v, 0.0)).collect();
    b.resize(size, Complex32::default());
    let mut planner = FftPlanner::<f32>::new();
    planner.plan_fft_forward(size).process(&mut b);
    b.iter_mut().for_each(|v| *v = Complex32::new(v.norm_sqr(), 0.0));
    planner.plan_fft_inverse(size).process(&mut b);
    (0..n).map(|t| b[t].re * n as f32 / (n - t) as f32).collect()
}

/// How far the autocorrelation at `lag` rises above the trend through its shoulders `half` either
/// side: a peak's prominence, so the slow decay of the autocorrelation does not favour short lags.
fn prominence(r: &[f32], lag: usize, half: usize) -> f32 {
    if lag < half + 1 || lag + half >= r.len() {
        return f32::MIN;
    }
    r[lag] - 0.5 * (r[lag - half] + r[lag + half])
}

/// The most likely display timing behind the averaged envelope `env` (sample rate `rate`): the frame
/// period is the most prominent autocorrelation peak for a refresh in [`REFRESH_LO`, `REFRESH_HI`],
/// and the mode is whichever candidate `(htotal, vtotal)` has the most prominent line period
/// (frame / vtotal). Lets the Screen lab lock on without the user pre-picking the exact mode.
/// `None` if nothing in the band repeats or no candidate's line period shows.
pub fn detect(env: &[f32], rate: f64, modes: &[(usize, usize)]) -> Option<Detected> {
    if env.len() < 64 || rate <= 0.0 {
        return None;
    }
    let mean = env.iter().sum::<f32>() / env.len() as f32;
    let x: Vec<f32> = env.iter().map(|v| v - mean).collect();
    let r = acf_fft(&x);
    let r0 = r[0].max(1e-20);
    let n = r.len();
    let flo = (rate / REFRESH_HI) as usize;
    let fhi = ((rate / REFRESH_LO) as usize).min(n - 1);
    let half_f = (flo / 8).max(3);
    if fhi <= flo.max(half_f + 1) || fhi + half_f >= n {
        return None;
    }
    let pf = (flo.max(half_f + 1)..=fhi).max_by(|&a, &b| prominence(&r, a, half_f).total_cmp(&prominence(&r, b, half_f)))?;
    if prominence(&r, pf, half_f) <= 0.0 {
        return None;
    }
    let refresh = rate / pf as f64;
    // The mode whose line period (frame / vtotal) is the clearest peak.
    let (mut best, mut best_s) = (None, 0f32);
    for &(h, v) in modes {
        if v < 2 {
            continue;
        }
        let l = (pf as f64 / v as f64).round() as usize;
        let s = prominence(&r, l, (l / 4).max(3)) / r0;
        if s > best_s {
            (best, best_s) = (Some((h, v)), s);
        }
    }
    let (h, v) = best?;
    Some(Detected {
        timing: Timing { htotal: h, vtotal: v, refresh_hz: refresh },
        frame_strength: (r[pf] / r0).clamp(0.0, 1.0),
        line_strength: best_s.clamp(0.0, 1.0),
    })
}

/// Steps a radio through a list of frequencies (the pixel-clock harmonics), dwelling on each long
/// enough for the screen to lock, then settles on the one that locked strongest — so the user does
/// not have to tune each harmonic by hand. [`measure`](Scan::measure) is called once per UI update
/// with the current lock; `dwell` is how many updates to wait on a frequency before reading it.
pub struct Scan {
    freqs: Vec<f64>,
    dwell: u32,
    at: usize,
    waited: u32,
    best: Option<(f64, f32)>,
    done: bool,
}

impl Scan {
    pub fn new(freqs: Vec<f64>, dwell: u32) -> Self {
        Self { freqs, dwell: dwell.max(1), at: 0, waited: 0, best: None, done: false }
    }

    /// The frequency being measured now (tune the radio here); `None` once the scan is done.
    pub fn current(&self) -> Option<f64> {
        if self.done { None } else { self.freqs.get(self.at).copied() }
    }

    /// How many frequencies have been measured, out of the total.
    pub fn progress(&self) -> (usize, usize) {
        (self.at.min(self.freqs.len()), self.freqs.len())
    }

    pub fn done(&self) -> bool {
        self.done
    }

    /// The strongest frequency found so far (the result once [`done`](Scan::done)).
    pub fn best(&self) -> Option<f64> {
        self.best.map(|(f, _)| f)
    }

    /// Record the current frequency's lock, and when its dwell is up move to the next. Returns a
    /// frequency to tune to when it moves on: the next harmonic, or the best one once all are tried.
    pub fn measure(&mut self, lock: f32) -> Option<f64> {
        if self.done {
            return None;
        }
        let Some(freq) = self.freqs.get(self.at).copied() else {
            self.done = true;
            return self.best();
        };
        self.waited += 1;
        if self.waited < self.dwell {
            return None;
        }
        self.waited = 0;
        if self.best.is_none_or(|(_, b)| lock > b) {
            self.best = Some((freq, lock));
        }
        self.at += 1;
        match self.freqs.get(self.at).copied() {
            Some(next) => Some(next),
            None => {
                self.done = true;
                self.best()
            }
        }
    }
}

/// Box-average each `w`-wide row of `img` over a window of `radius` either side (edges clamped), to
/// lift weak video out of the noise. `radius` 0, or a row too short, leaves the row unchanged.
fn smooth_rows(img: &mut [f32], w: usize, radius: usize) {
    if radius == 0 || w < 2 * radius + 1 {
        return;
    }
    for row in img.chunks_mut(w) {
        let src = row.to_vec();
        for (x, out) in row.iter_mut().enumerate() {
            let (lo, hi) = (x.saturating_sub(radius), (x + radius).min(w - 1));
            *out = src[lo..=hi].iter().sum::<f32>() / (hi - lo + 1) as f32;
        }
    }
}

/// Where the picture starts: the index just after the blanking. The blanking is the contiguous
/// (wrapping) run, between `lo` and `hi` of the length, whose mean sits farthest below the mean of
/// the rest. Scoring a whole window by its inside-against-outside mean is steadier on a dark
/// picture than walking outward from the single quietest point.
fn blank_start(sums: &[f32], lo: f64, hi: f64) -> usize {
    let n = sums.len();
    if n < 2 {
        return 0;
    }
    let total: f32 = sums.iter().sum();
    // Prefix sums over the series laid down twice, so a window may cross the end.
    let mut pre = vec![0f32; 2 * n + 1];
    for i in 0..2 * n {
        pre[i + 1] = pre[i] + sums[i % n];
    }
    let wlo = (lo * n as f64).round().clamp(1.0, (n - 1) as f64) as usize;
    let whi = (hi * n as f64).round().clamp(wlo as f64, (n - 1) as f64) as usize;
    let mut best = (0f32, 0usize);
    for w in wlo..=whi {
        let out_n = (n - w) as f32;
        for s in 0..n {
            let inside = (pre[s + w] - pre[s]) / w as f32;
            let outside = (total - (pre[s + w] - pre[s])) / out_n;
            let diff = outside - inside; // blanking is the darker window, so this is positive
            if diff > 0.0 && diff * diff > best.0 {
                best = (diff * diff, (s + w) % n);
            }
        }
    }
    best.1
}

/// USB full speed: 12 Mbit/s, the bit slots of an edge series.
const USB_BIT_HZ: f64 = 12e6;
/// A burst: a 1 µs block this many times above the noise floor.
const TRIGGER: f32 = 3.0;
/// Captured per burst (a USB frame takes about 80 µs), and dead time after one.
const WINDOW_S: f64 = 120e-6;
const HOLDOFF_S: f64 = 5e-3;
/// Edge slots kept per burst.
const SLOTS: usize = 128;

/// Finds keyboard bursts and turns each into an edge series.
pub struct Keys {
    bit: f64,
    block: usize,
    window: usize,
    holdoff: usize,
    floor: Option<f32>,
    cur: Vec<f32>,
    prev: Vec<f32>,
    capture: Option<Vec<f32>>,
    wait: usize,
}

impl Keys {
    pub fn new(rate: f64) -> Self {
        let block = ((rate * 1e-6) as usize).max(4);
        Self {
            bit: (rate / USB_BIT_HZ).max(1.0),
            block,
            window: (rate * WINDOW_S) as usize,
            holdoff: (rate * HOLDOFF_S) as usize,
            floor: None,
            cur: Vec::with_capacity(block),
            prev: Vec::new(),
            capture: None,
            wait: 0,
        }
    }

    /// The edge series of every burst that ended in this block of IQ.
    pub fn feed(&mut self, iq: &[Complex32]) -> Vec<Vec<bool>> {
        let mut out = Vec::new();
        for z in iq {
            if self.wait > 0 {
                self.wait -= 1;
                continue;
            }
            let e = z.norm();
            if let Some(c) = &mut self.capture {
                c.push(e);
                if c.len() >= self.window {
                    out.push(edges(c, self.bit));
                    (self.capture, self.wait) = (None, self.holdoff);
                    self.cur.clear();
                }
                continue;
            }
            self.cur.push(e);
            if self.cur.len() < self.block {
                continue;
            }
            let m = self.cur.iter().sum::<f32>() / self.block as f32;
            let floor = *self.floor.get_or_insert(m);
            if m > TRIGGER * floor {
                let mut c = std::mem::take(&mut self.prev);
                c.append(&mut self.cur);
                self.capture = Some(c);
            } else {
                self.floor = Some(floor + 0.01 * (m - floor));
                self.prev = std::mem::replace(&mut self.cur, Vec::with_capacity(self.block));
            }
        }
        out
    }
}

/// A burst's edge series: normalised to its 99th percentile and clipped, zero below half
/// scale, peaks at least 2/3 of a bit apart, one slot per bit from the first peak.
pub fn edges(env: &[f32], bit: f64) -> Vec<bool> {
    let mut sorted = env.to_vec();
    sorted.sort_by(f32::total_cmp);
    let Some(&top) = sorted.get(sorted.len() * 99 / 100) else { return Vec::new() };
    if top <= 0.0 {
        return Vec::new();
    }
    let x: Vec<f32> = env.iter().map(|v| (v / top).min(1.0)).map(|v| if v < 0.5 { 0.0 } else { v }).collect();
    let sep = ((bit * 2.0 / 3.0).round() as usize).max(1);
    let mut peaks: Vec<usize> = Vec::new();
    for i in 0..x.len() {
        let left = if i > 0 { x[i - 1] } else { 0.0 };
        let right = x.get(i + 1).copied().unwrap_or(0.0);
        if x[i] == 0.0 || x[i] < left || x[i] <= right {
            continue;
        }
        match peaks.last_mut() {
            Some(p) if i - *p < sep => {
                if x[i] > x[*p] {
                    *p = i;
                }
            }
            _ => peaks.push(i),
        }
    }
    let mut series = vec![false; SLOTS];
    if let Some(&p0) = peaks.first() {
        for p in peaks {
            if let Some(s) = series.get_mut(((p - p0) as f64 / bit).round() as usize) {
                *s = true;
            }
        }
    }
    series
}

/// Share of edges two series have in common (an edge one slot off still counts), best over a
/// shift of up to two slots: 0 … 1.
pub fn likeness(a: &[bool], b: &[bool]) -> f32 {
    let count = |s: &[bool]| s.iter().filter(|&&v| v).count();
    let most = count(a).max(count(b));
    if most == 0 {
        return 0.0;
    }
    let at = |s: &[bool], i: isize| i >= 0 && s.get(i as usize).copied().unwrap_or(false);
    (-2isize..=2)
        .map(|shift| {
            let hits = (0..a.len() as isize).filter(|&i| a[i as usize] && (-1..=1).any(|d| at(b, i + shift + d))).count();
            hits as f32 / most as f32
        })
        .fold(0.0, f32::max)
}

/// A match must share this much with its template, and beat the next key by this margin.
const MATCH: f32 = 0.75;
const MARGIN: f32 = 0.05;

/// The keys the user recorded in this session, each with the bursts heard while it was pressed.
/// Kept in memory only.
#[derive(Default)]
pub struct Templates {
    keys: Vec<(String, Vec<Vec<bool>>)>,
}

impl Templates {
    pub fn add(&mut self, key: &str, series: Vec<bool>) {
        if series.iter().any(|&v| v) {
            match self.keys.iter_mut().find(|k| k.0 == key) {
                Some(k) => k.1.push(series),
                None => self.keys.push((key.to_string(), vec![series])),
            }
        }
    }

    /// Recorded bursts of `key`.
    pub fn count(&self, key: &str) -> usize {
        self.keys.iter().find(|k| k.0 == key).map_or(0, |k| k.1.len())
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// The key whose template the series is most like, and how alike, if it clearly matches.
    pub fn best(&self, series: &[bool]) -> Option<(&str, f32)> {
        let mut scores: Vec<(&str, f32)> = self.keys.iter().map(|(k, ex)| (k.as_str(), likeness(template(ex), series))).collect();
        scores.sort_by(|a, b| b.1.total_cmp(&a.1));
        let next = scores.get(1).map_or(0.0, |s| s.1);
        scores.first().copied().filter(|b| b.1 >= MATCH && b.1 >= next + MARGIN)
    }
}

/// The recorded burst most like the others (the medoid), so one bad press does not spoil it.
fn template(ex: &[Vec<bool>]) -> &[bool] {
    let score = |a: &Vec<bool>| ex.iter().map(|b| likeness(a, b)).sum::<f32>();
    ex.iter().max_by(|a, b| score(a).total_cmp(&score(b))).map_or(&[], |v| v.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seeded noise, about `amp` per component.
    fn noise(n: usize, amp: f32, seed: u32) -> Vec<Complex32> {
        let mut x = seed.max(1);
        let mut r = move || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 - 0.5) * 2.0 * amp
        };
        (0..n).map(|_| Complex32::new(r(), r())).collect()
    }

    /// Amplitude `a` on a carrier `off` Hz from the centre, plus noise.
    fn on_air(a: &[f32], off: f64, rate: f64, amp: f32, seed: u32) -> Vec<Complex32> {
        let n = noise(a.len(), amp, seed);
        a.iter().zip(n).enumerate().map(|(i, (&v, z))| Complex32::from_polar(v, (std::f64::consts::TAU * off * i as f64 / rate) as f32) + z).collect()
    }

    #[test]
    fn a_synthetic_screen_is_recovered_and_noise_shows_none() {
        let t = Timing { htotal: 80, vtotal: 50, refresh_hz: 50.0 };
        let active = (64, 40);
        let pic = test_picture(active.0, active.1);
        // 5 samples per pixel at 1 MS/s, but the monitor really runs 0.2 % slow.
        let frame = screen_frame(&t, active, &pic, 5);
        let true_rate = 1e6 * 0.998;
        let n = (1e6 * 0.8) as usize;
        let env: Vec<f32> = (0..n).map(|i| frame[((i as f64 / 1e6 * true_rate) as usize) % frame.len()]).collect();
        let iq = on_air(&env, 120e3, 1e6, 0.1, 7);
        let mut s = Screen::new(t, 1e6);
        for b in iq.chunks(8192) {
            s.feed(b);
        }
        assert!(s.found(), "lock {}", s.lock());
        let hz = s.refresh_hz().unwrap();
        assert!((hz - 50.0 * 0.998).abs() < 0.01, "{hz}");
        let ((w, h, grey), _) = s.picture().expect("a picture");
        assert_eq!((*w, *h), (80, 50));
        // The visible part lines up with the picture sent, top-left.
        let (mut xy, mut xx, mut yy, mut mx, mut my) = (0f64, 0f64, 0f64, 0f64, 0f64);
        let k = (active.0 * active.1) as f64;
        for y in 0..active.1 {
            for x in 0..active.0 {
                (mx, my) = (mx + pic[y * active.0 + x] as f64 / k, my + grey[y * w + x] as f64 / k);
            }
        }
        for y in 0..active.1 {
            for x in 0..active.0 {
                let (a, b) = (pic[y * active.0 + x] as f64 - mx, grey[y * w + x] as f64 - my);
                (xy, xx, yy) = (xy + a * b, xx + a * a, yy + b * b);
            }
        }
        let r = xy / (xx * yy).sqrt();
        assert!(r > 0.9, "picture correlation {r}");

        let mut quiet = Screen::new(t, 1e6);
        quiet.feed(&noise(n, 0.1, 3));
        assert!(!quiet.found(), "noise lock {}", quiet.lock());
    }

    #[test]
    fn frame_lag_finds_the_period_by_fft() {
        // A smooth periodic envelope, period 500.4 samples, 24 periods.
        let period = 500.4_f64;
        let n = 12_000;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let ph = std::f64::consts::TAU * i as f64 / period;
                (ph.sin() + 0.5 * (2.0 * ph).sin()) as f32
            })
            .collect();
        // A search window that brackets the period (as every caller passes) lands on it to
        // sub-sample; the FFT makes a wider window free (multiple-period peaks are the auto-detect
        // item's job, not this one).
        let (lag, lock) = frame_lag(&x, 350.0, 800.0);
        assert!((lag - period).abs() < 0.2, "lag {lag}");
        assert!(lock > 0.9, "lock {lock}");
        // Deterministic noise has no strong period.
        let mut seed = 5u32;
        let z: Vec<f32> = (0..n)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as f32 / u32::MAX as f32 - 0.5
            })
            .collect();
        assert!(frame_lag(&z, 350.0, 800.0).1 < 0.3, "noise lock");
    }

    #[test]
    fn detect_recovers_the_mode_from_the_envelope() {
        let t = Timing { htotal: 80, vtotal: 50, refresh_hz: 50.0 };
        let active = (64, 40);
        let pic = test_picture(active.0, active.1);
        let frame = screen_frame(&t, active, &pic, 5); // 80·50·5 = 20000 samples a frame
        let env: Vec<f32> = (0..120_000).map(|i| frame[i % frame.len()]).collect();
        // The true mode and two decoys with other line counts.
        let modes = [(160, 100), (80, 50), (100, 75)];
        let d = detect(&env, 1e6, &modes).expect("a detection");
        assert!((d.timing.refresh_hz - 50.0).abs() < 0.3, "refresh {}", d.timing.refresh_hz);
        assert_eq!((d.timing.htotal, d.timing.vtotal), (80, 50), "picked the wrong mode");
        assert!(d.frame_strength > 0.3 && d.line_strength > 0.0, "{d:?}");
        // A flat signal has no period.
        assert!(detect(&vec![0.3f32; 120_000], 1e6, &modes).is_none());
    }

    #[test]
    fn scan_settles_on_the_strongest_harmonic() {
        let freqs = vec![100e6, 200e6, 300e6, 400e6];
        let mut s = Scan::new(freqs, 2);
        assert_eq!(s.current(), Some(100e6));
        // The screen locks best at 300 MHz.
        let locks = [0.1f32, 0.2, 0.8, 0.3];
        let mut tuned = Vec::new();
        for _ in 0..100 {
            if s.done() {
                break;
            }
            let lock = locks[s.progress().0.min(3)];
            if let Some(f) = s.measure(lock) {
                tuned.push(f);
            }
        }
        assert!(s.done());
        assert_eq!(s.best(), Some(300e6));
        // It retuned to each next harmonic in turn, then back to the winner.
        assert_eq!(tuned, vec![200e6, 300e6, 400e6, 300e6]);
        // An empty scan finishes at once with no result.
        let mut empty = Scan::new(Vec::new(), 2);
        assert_eq!(empty.measure(0.5), None);
        assert!(empty.done() && empty.best().is_none());
    }

    #[test]
    fn auto_detect_locks_the_screen_without_a_picked_mode() {
        let t = Timing { htotal: 80, vtotal: 50, refresh_hz: 50.0 };
        let active = (64, 40);
        let pic = test_picture(active.0, active.1);
        let frame = screen_frame(&t, active, &pic, 5);
        let true_rate = 1e6 * 0.998;
        let n = (1e6 * 0.8) as usize;
        let env: Vec<f32> = (0..n).map(|i| frame[((i as f64 / 1e6 * true_rate) as usize) % frame.len()]).collect();
        let iq = on_air(&env, 120e3, 1e6, 0.1, 7);
        // Start from an unrelated mode; auto-detect must still find 80 × 50 at ~50 Hz.
        let mut s = Screen::new(Timing { htotal: 1650, vtotal: 750, refresh_hz: 60.0 }, 1e6);
        s.arm_auto([(1650, 750), (80, 50), (800, 525)].into());
        for b in iq.chunks(8192) {
            s.feed(b);
        }
        assert!(s.found(), "lock {}", s.lock());
        let d = s.detected().expect("auto-detected");
        assert_eq!(d.timing.vtotal, 50, "lines {d:?}");
        assert!((s.refresh_hz().unwrap() - 50.0 * 0.998).abs() < 0.05, "{:?}", s.refresh_hz());
    }

    #[test]
    fn the_period_is_retracked_as_the_clock_drifts() {
        let t = Timing { htotal: 80, vtotal: 50, refresh_hz: 50.0 };
        let active = (64, 40);
        let pic = test_picture(active.0, active.1);
        let frame = screen_frame(&t, active, &pic, 5);
        let n = 1_300_000usize;
        // The monitor's clock drifts from 0.1 % slow to 0.1 % fast across the capture, so the frame
        // rate rises from about 49.95 to 50.05 Hz.
        let mut phase = 0f64;
        let env: Vec<f32> = (0..n)
            .map(|i| {
                let v = frame[(phase as usize) % frame.len()];
                phase += 0.999 + 0.002 * i as f64 / n as f64;
                v
            })
            .collect();
        let iq = on_air(&env, 120e3, 1e6, 0.1, 7);
        let mut s = Screen::new(t, 1e6);
        for b in iq.chunks(8192) {
            s.feed(b);
        }
        assert!(s.found(), "lock {}", s.lock());
        // The tracked rate followed the drift past the midpoint toward the late rate; without
        // re-sync it would stay near the first measurement (~49.95 Hz).
        let hz = s.refresh_hz().unwrap();
        assert!(hz > 50.0 && (hz - 50.04).abs() < 0.05, "refresh did not track the drift: {hz}");
    }

    #[test]
    fn blank_window_is_found_on_a_dark_line() {
        // A dim active region (0.5) and a darker blanking run (0.05): the single quietest sample can
        // fall inside the active part, but the window score picks out the blank run. Picture starts
        // just after it.
        let mut line = vec![0.5f32; 100];
        line[80..].fill(0.05);
        assert_eq!(blank_start(&line, 0.05, 0.25), 0); // blank [80,100) → starts at 0
        // Blanking that wraps across the end: dark at 90..100 and 0..10.
        let mut wrap = vec![0.5f32; 100];
        (0..100).for_each(|i| if !(10..90).contains(&i) { wrap[i] = 0.02 });
        assert_eq!(blank_start(&wrap, 0.05, 0.25), 10); // blank [90,110)%100 → starts at 10
        // A single very dark sample (a noise null at 40) inside the active region is darker than any
        // blanking sample: walking out from the quietest point would start the picture at 41, but the
        // window score still finds the true blank run 80..100.
        let mut dip = vec![0.3f32; 100];
        dip[40] = 0.0;
        dip[80..].fill(0.1);
        assert_eq!(blank_start(&dip, 0.05, 0.25), 0); // blank [80,100) → starts at 0, not 41
    }

    #[test]
    fn low_pass_denoises_a_row() {
        // A flat mid-grey row with alternating noise; box-averaging cuts the spread but keeps the mean.
        let mut row: Vec<f32> = (0..20).map(|x| if x % 2 == 0 { 0.4 } else { 0.6 }).collect();
        let before = row.iter().cloned().fold(0.0f32, f32::max) - row.iter().cloned().fold(1.0f32, f32::min);
        let mean_before = row.iter().sum::<f32>() / 20.0;
        smooth_rows(&mut row, 20, 2);
        let after = row.iter().cloned().fold(0.0f32, f32::max) - row.iter().cloned().fold(1.0f32, f32::min);
        let mean_after = row.iter().sum::<f32>() / 20.0;
        assert!(after < before * 0.5, "spread {before} → {after}");
        assert!((mean_after - mean_before).abs() < 0.02, "mean {mean_before} → {mean_after}");
        // Radius 0 is a no-op.
        let mut same = row.clone();
        let copy = same.clone();
        smooth_rows(&mut same, 20, 0);
        assert_eq!(same, copy);
    }

    #[test]
    fn harmonics_stay_in_the_radios_range() {
        let px = DEMO_SCREEN.pixel_hz();
        assert_eq!(px, 300e3);
        assert_eq!(harmonics(148.5e6, 0.0, &[(24e6, 500e6)], 5), [148.5e6, 297e6, 445.5e6]);
        assert_eq!(harmonics(148.5e6, 450e6, &[], 2), [297e6, 445.5e6]);
        assert!(harmonics(px, 300e6, &[], 8).contains(&300e6));
    }

    /// A key's burst: its own edge pattern, `per_bit` samples per bit, starting `at` samples in.
    fn key_burst(key: u32, per_bit: usize, at: usize, out: &mut [f32]) {
        let mut x = key.wrapping_mul(2_654_435_761).wrapping_add(1);
        for slot in 0..400 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            if slot == 0 || x % 5 < 2 {
                out[at + slot * per_bit] = 1.0;
            }
        }
    }

    #[test]
    fn a_recorded_key_is_matched_and_noise_finds_nothing() {
        let rate = 24e6;
        let gap = (rate * 6e-3) as usize;
        // Three presses of each of three keys, then one more of key 1.
        let presses = [0, 0, 0, 1, 1, 1, 2, 2, 2, 1];
        let mut env = vec![0.0f32; gap * (presses.len() + 1)];
        for (i, &k) in presses.iter().enumerate() {
            key_burst(k, 2, gap * (i + 1) + i % 3, &mut env);
        }
        let iq = on_air(&env, 1e6, rate, 0.05, 11);
        let mut keys = Keys::new(rate);
        let bursts: Vec<Vec<bool>> = iq.chunks(65_536).flat_map(|b| keys.feed(b)).collect();
        assert_eq!(bursts.len(), presses.len());
        let mut t = Templates::default();
        for (s, &k) in bursts.iter().zip(&presses).take(9) {
            t.add(["A", "S", "D"][k as usize], s.clone());
        }
        assert_eq!(t.count("S"), 3);
        let (key, score) = t.best(&bursts[9]).expect("a match");
        assert_eq!(key, "S", "{score}");

        let mut quiet = Keys::new(rate);
        assert!(noise(gap * 4, 0.05, 5).chunks(65_536).all(|b| quiet.feed(b).is_empty()));
        // A burst nobody recorded matches no key.
        let mut other = vec![0.0f32; 3000];
        key_burst(9, 2, 100, &mut other);
        assert!(t.best(&edges(&other, 2.0)).is_none());
        assert!(Templates::default().best(&bursts[9]).is_none(), "no templates: no match");
    }
}
