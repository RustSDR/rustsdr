//! The block palette: what each kind is (ports, parameters) and its thin wrapper over `sdr-dsp`.

use crate::{BlockSpec, Buf, PortType, Tag};
use num_complex::Complex32;
use sdr_core::PluginEvent;
use sdr_dsp::audio::{Agc, CarrierAgc, DcBlock, Deemphasis, FmDiscriminator};
use sdr_dsp::filter::{ComplexAgc, FftFilter, Hilbert, IqBalance};
use sdr_dsp::fsk::Fsk;
use sdr_dsp::packet::{HdlcDeframer, Nrzi, ToneDiscriminator, ZeroCrossingClock};
use sdr_dsp::psk::Psk;
use sdr_dsp::sync::{Costas, FllBandEdge, SymbolSync, Ted};
use sdr_dsp::{Decimator, Fir, Nco, Resampler, Spectrum, bandpass_taps, lowpass_taps, rrc_taps};
use sdr_plugin_api::ChannelOutput;
use serde_json::json;
use std::collections::VecDeque;

use PortType::{Bytes, Complex, Packets, Real};

/// The audio rate of "Audio out".
pub const AUDIO_RATE: f64 = 48_000.0;
/// Probes send at most this many updates a second, each with at most `PROBE_POINTS` points.
const PROBE_HZ: f64 = 15.0;
const PROBE_POINTS: usize = 1024;

/// A number parameter, a choice when `choices` is not empty (then `default` is the index), or text
/// when `text` is set (to its default).
pub struct Param {
    pub key: &'static str,
    pub label: &'static str,
    pub default: f64,
    pub range: (f64, f64),
    pub choices: &'static [&'static str],
    pub text: Option<&'static str>,
}

pub struct Kind {
    pub id: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    pub help: &'static str,
    pub inputs: &'static [PortType],
    pub outputs: &'static [PortType],
    pub params: &'static [Param],
}

const fn num(key: &'static str, label: &'static str, default: f64, lo: f64, hi: f64) -> Param {
    Param { key, label, default, range: (lo, hi), choices: &[], text: None }
}

const fn pick(key: &'static str, label: &'static str, choices: &'static [&'static str]) -> Param {
    Param { key, label, default: 0.0, range: (0.0, 0.0), choices, text: None }
}

const fn text(key: &'static str, label: &'static str, default: &'static str) -> Param {
    Param { key, label, default: 0.0, range: (0.0, 0.0), choices: &[], text: Some(default) }
}

const fn kind(
    id: &'static str,
    name: &'static str,
    group: &'static str,
    help: &'static str,
    inputs: &'static [PortType],
    outputs: &'static [PortType],
    params: &'static [Param],
) -> Kind {
    Kind { id, name, group, help, inputs, outputs, params }
}

/// Palette groups in display order.
pub const GROUPS: &[&str] = &["Source", "Filters", "Demod", "Sync", "Inspect", "Math", "Stream", "Bits", "FEC", "Decoders", "Output", "Probes", "Sub-graph"];

/// Constellation sizes of Costas and PSK slicer, in the order of their choices.
const ORDERS: [u32; 3] = [2, 4, 8];

pub const KINDS: &[Kind] = &[
    kind("iq_in", "Receiver IQ", "Source", "The receiver's IQ, centred on it, decimated to about this rate.", &[], &[Complex], &[num("rate_hz", "Rate (Hz)", 48_000.0, 1_000.0, 2_500_000.0)]),
    kind("signal_source", "Signal source", "Source", "A test signal at this rate, paced by the receiver's IQ: a tone, a constant, square, triangle or sawtooth. Nothing is transmitted.", &[], &[Complex], &[num("rate_hz", "Rate (Hz)", 48_000.0, 100.0, 2_500_000.0), pick("wave", "Waveform", &["tone", "constant", "square", "triangle", "sawtooth"]), num("freq_hz", "Frequency (Hz)", 1_000.0, -1_250_000.0, 1_250_000.0), num("amplitude", "Amplitude", 1.0, 0.0, 10.0)]),
    kind("noise_source", "Noise source", "Source", "Gaussian (this RMS) or uniform (± this) complex noise at this rate, paced by the receiver's IQ. Nothing is transmitted.", &[], &[Complex], &[num("rate_hz", "Rate (Hz)", 48_000.0, 100.0, 2_500_000.0), pick("dist", "Distribution", &["gaussian", "uniform"]), num("amplitude", "Amplitude", 0.1, 0.0, 10.0)]),
    kind("file_source", "File source", "Source", "IQ from a recording, looped at its own rate and paced by the receiver's IQ: SigMF (.sigmf-meta), WAV, or raw (.cu8, .cs16, .cf32 …; add ?rate=… when the name does not say it).", &[], &[Complex], &[text("path", "File", "")]),
    kind("shift", "Frequency shift", "Filters", "Moves a signal at this offset down to the centre.", &[Complex], &[Complex], &[num("freq_hz", "Offset (Hz)", 0.0, -1_250_000.0, 1_250_000.0)]),
    kind("low_pass", "Low-pass", "Filters", "Keeps ± the cutoff around the centre.", &[Complex], &[Complex], &[num("cutoff_hz", "Cutoff (Hz)", 5_000.0, 10.0, 1_250_000.0), num("taps", "Taps", 65.0, 9.0, 1023.0)]),
    kind("high_pass", "High-pass", "Filters", "Removes ± the cutoff around the centre and keeps the rest.", &[Complex], &[Complex], &[num("cutoff_hz", "Cutoff (Hz)", 1_000.0, 10.0, 1_250_000.0), num("taps", "Taps", 65.0, 9.0, 1023.0)]),
    kind("band_pass", "Band-pass", "Filters", "Keeps low to high; both may be on one side (as for SSB).", &[Complex], &[Complex], &[num("low_hz", "Low (Hz)", 300.0, -1_250_000.0, 1_250_000.0), num("high_hz", "High (Hz)", 3_000.0, -1_250_000.0, 1_250_000.0), num("taps", "Taps", 65.0, 9.0, 1023.0)]),
    kind("band_reject", "Band-reject", "Filters", "Removes low to high and keeps the rest.", &[Complex], &[Complex], &[num("low_hz", "Low (Hz)", -1_000.0, -1_250_000.0, 1_250_000.0), num("high_hz", "High (Hz)", 1_000.0, -1_250_000.0, 1_250_000.0), num("taps", "Taps", 65.0, 9.0, 1023.0)]),
    kind("xlating_fir", "Frequency-translating FIR", "Filters", "Shift, low-pass and keep one sample in N in one block: picks a narrow channel out of a wide one.", &[Complex], &[Complex], &[num("freq_hz", "Offset (Hz)", 0.0, -1_250_000.0, 1_250_000.0), num("cutoff_hz", "Cutoff (Hz)", 5_000.0, 10.0, 1_250_000.0), num("factor", "Decimation", 1.0, 1.0, 1_000.0), num("taps", "Taps", 65.0, 9.0, 1023.0)]),
    kind("interp_fir", "Interpolating FIR", "Filters", "Raises the rate N times: zeros in between, then a low-pass at the old band edge.", &[Complex], &[Complex], &[num("factor", "Factor", 2.0, 1.0, 64.0), num("taps", "Taps", 65.0, 9.0, 1023.0)]),
    kind("iir", "IIR filter", "Filters", "y = (Σ b·x − Σ a·y) / a0 with your taps, oldest last, commas between them.", &[Real], &[Real], &[text("b", "Feed-forward b", "0.1"), text("a", "Feedback a", "1, -0.9")]),
    kind("single_pole_iir", "Single-pole IIR", "Filters", "y += α (x − y): a smooth low-pass; α = 1 passes everything.", &[Real], &[Real], &[num("alpha", "α", 0.1, 0.0001, 1.0)]),
    kind("decimate", "Decimate", "Filters", "Low-pass, then keeps one sample in N.", &[Complex], &[Complex], &[num("factor", "Factor", 2.0, 1.0, 100.0)]),
    kind("resample", "Resample", "Filters", "Changes the rate of a real signal.", &[Real], &[Real], &[num("rate_hz", "Rate (Hz)", 48_000.0, 100.0, 1_000_000.0)]),
    kind("fft_low_pass", "FFT low-pass", "Filters", "Low-pass by fast convolution (overlap-save), for long filters.", &[Complex], &[Complex], &[num("cutoff_hz", "Cutoff (Hz)", 5_000.0, 10.0, 1_250_000.0), num("taps", "Taps", 1023.0, 9.0, 16_383.0)]),
    kind("fft_xlating", "Frequency-translating FFT filter", "Filters", "Shift, low-pass by fast convolution and keep one sample in N: picks a narrow channel out of a wide one with a long filter at little cost.", &[Complex], &[Complex], &[num("freq_hz", "Offset (Hz)", 0.0, -1_250_000.0, 1_250_000.0), num("cutoff_hz", "Cutoff (Hz)", 5_000.0, 10.0, 1_250_000.0), num("factor", "Decimation", 1.0, 1.0, 1_000.0), num("taps", "Taps", 1023.0, 9.0, 16_383.0)]),
    kind("channelizer", "Polyphase channelizer", "Filters", "Splits the input into N equal channels at once, each at the N-th of the rate: output 1 is centred on 0 Hz, output k on (k − 1)·rate/N, the upper half being the negative frequencies. A polyphase filter bank and one FFT.", &[Complex], &[Complex], &[num("channels", "Channels (N)", 4.0, 2.0, 32.0), num("taps", "Taps per channel", 16.0, 2.0, 64.0)]),
    kind("rrc", "RRC filter", "Filters", "Root-raised-cosine matched filter for PSK.", &[Complex], &[Complex], &[num("baud", "Baud", 2_400.0, 1.0, 1_000_000.0), num("rolloff", "Roll-off", 0.35, 0.05, 1.0)]),
    kind("iq_balance", "IQ balance", "Filters", "Removes the DC spike and the mirror images of an unbalanced receiver.", &[Complex], &[Complex], &[num("tau_ms", "Averaging (ms)", 200.0, 1.0, 10_000.0)]),
    kind("hilbert", "Hilbert", "Filters", "Real signal to complex (analytic): a tone at +f stays only at +f.", &[Real], &[Complex], &[num("taps", "Taps", 65.0, 3.0, 1023.0)]),
    kind("dc_block", "DC block", "Filters", "Removes the steady part (an FM offset, an AM carrier).", &[Real], &[Real], &[num("cutoff_hz", "Cutoff (Hz)", 30.0, 0.1, 1_000.0)]),
    kind("deemphasis", "De-emphasis", "Filters", "FM de-emphasis: 50 µs in Europe, 75 µs in the Americas.", &[Real], &[Real], &[num("tau_us", "Time constant (µs)", 50.0, 1.0, 2_000.0)]),
    kind("fir_design", "Filter designer", "Filters", "Designs a filter to a spec and runs it: windowed (Kaiser, Hamming, Hann, Blackman) or equiripple (Parks–McClellan). Taps 0 takes the fewest that meet the ripple and attenuation; the taps and the response show here while the graph runs.", &[Complex], &[Complex], &[pick("band", "Type", &["low-pass", "high-pass", "band-pass", "band-reject"]), pick("method", "Method", &["equiripple", "kaiser", "hamming", "hann", "blackman"]), num("f1_hz", "Cutoff or low edge (Hz)", 5_000.0, 0.0, 1_250_000.0), num("f2_hz", "High edge (Hz)", 10_000.0, 0.0, 1_250_000.0), num("transition_hz", "Transition width (Hz)", 1_000.0, 1.0, 1_250_000.0), num("ripple_db", "Passband ripple (dB)", 0.5, 0.01, 10.0), num("atten_db", "Stopband attenuation (dB)", 60.0, 10.0, 150.0), num("taps", "Taps (0 = fewest)", 0.0, 0.0, 4_095.0)]),
    kind("am_demod", "AM demod", "Demod", "Envelope divided by the carrier: the modulation.", &[Complex], &[Real], &[]),
    kind("fm_demod", "FM demod", "Demod", "Quadrature discriminator; 1.0 out at the deviation.", &[Complex], &[Real], &[num("deviation_hz", "Deviation (Hz)", 5_000.0, 10.0, 200_000.0)]),
    kind("agc", "AGC", "Demod", "Keeps the level near the target.", &[Real], &[Real], &[num("attack_ms", "Attack (ms)", 2.0, 0.0, 1_000.0), num("decay_ms", "Decay (ms)", 300.0, 1.0, 10_000.0), num("target", "Target", 0.5, 0.01, 1.0)]),
    kind("complex_agc", "Complex AGC", "Demod", "Keeps the magnitude of complex samples at the reference.", &[Complex], &[Complex], &[num("attack_ms", "Attack (ms)", 2.0, 0.01, 1_000.0), num("decay_ms", "Decay (ms)", 50.0, 0.1, 10_000.0), num("reference", "Reference", 1.0, 0.01, 10.0)]),
    kind("psk_demod", "PSK demod", "Demod", "QPSK or OQPSK: RRC (roll-off 0.6), AGC, Gardner clock and Costas in one; soft bits I, Q, I, Q … out.", &[Complex], &[Real], &[num("baud", "Baud", 72_000.0, 1.0, 1_000_000.0), pick("mode", "Mode", &["qpsk", "oqpsk"])]),
    kind("fsk_demod", "FSK demod", "Demod", "2-FSK centred on 0 Hz: discriminator, adaptive threshold and clock; 1 = the higher tone.", &[Complex], &[Bytes], &[num("baud", "Baud", 9_600.0, 1.0, 1_000_000.0), num("deviation_hz", "Deviation (Hz)", 4_800.0, 10.0, 500_000.0)]),
    kind("pll", "PLL carrier tracking", "Demod", "Locks to a carrier and turns it to 0 Hz; the second output is the carrier's frequency (Hz).", &[Complex], &[Complex, Real], &[num("loop_hz", "Loop bandwidth (Hz)", 50.0, 0.1, 10_000.0), num("max_hz", "Largest offset (Hz)", 1_000.0, 1.0, 1_250_000.0)]),
    kind("ff_agc", "Feed-forward AGC", "Demod", "Scales each sample by the reference over the largest magnitude in the next N: no overshoot at a sudden jump; N − 1 samples late.", &[Complex], &[Complex], &[num("samples", "N", 100.0, 1.0, 100_000.0), num("reference", "Reference", 1.0, 0.01, 10.0)]),
    kind("cpm_demod", "CPM demod (GMSK, MSK)", "Demod", "Continuous-phase FSK (GMSK and MSK are index 0.5, 2 levels): discriminator, one-symbol average and Gardner timing; one value per symbol, the levels at ±1, ±3 ….", &[Complex], &[Real], &[num("baud", "Baud", 9_600.0, 1.0, 1_000_000.0), num("index", "Modulation index", 0.5, 0.01, 4.0), pick("levels", "Levels", &["2", "4", "8"]), num("loop_bw", "Loop bandwidth", 0.01, 0.0005, 0.2)]),
    kind("cpm_coherent", "CPM demod, coherent (trellis)", "Demod", "Maximum-likelihood CPM: Viterbi on the trellis of the carrier's phase and the last symbols, each branch the waveform its symbol makes. Needs a whole number of samples a symbol, the symbol clock lined up (Offset skips samples at the start) and the carrier near 0 Hz; each path follows the carrier's phase. One value per symbol, the levels at ±1, ±3 …, Traceback symbols late.", &[Complex], &[Real], &[num("baud", "Baud", 1_200.0, 1.0, 1_000_000.0), num("index", "Modulation index (k/p)", 0.5, 0.0625, 4.0), pick("levels", "Levels", &["2", "4", "8"]), pick("pulse", "Pulse", &["gaussian", "rectangular", "raised cosine"]), num("length", "Pulse length (symbols)", 3.0, 1.0, 4.0), num("bt", "Gaussian BT", 0.3, 0.1, 2.0), num("depth", "Traceback (symbols)", 32.0, 4.0, 1_024.0), num("offset", "Offset (samples)", 0.0, 0.0, 64.0)]),
    kind("squelch", "Squelch", "Demod", "Passes the signal while its power is above the threshold, silence otherwise. Tags \"burst\" where it opens and \"burst_end\" where it closes.", &[Complex], &[Complex], &[num("threshold_db", "Threshold (dBFS)", -60.0, -140.0, 0.0)]),
    kind("ctcss_squelch", "CTCSS squelch", "Demod", "Passes audio while its sub-audible tone is there (0 Hz: any of the 50 standard tones), silence otherwise. Opens within about half a second.", &[Real], &[Real], &[num("tone_hz", "Tone (Hz)", 0.0, 0.0, 260.0)]),
    kind("afsk_demod", "AFSK tones", "Demod", "Mark minus space tone strength over one bit (> 0 is mark).", &[Real], &[Real], &[num("mark_hz", "Mark (Hz)", 1_200.0, 10.0, 20_000.0), num("space_hz", "Space (Hz)", 2_200.0, 10.0, 20_000.0), num("baud", "Baud", 1_200.0, 1.0, 100_000.0)]),
    kind("fll", "FLL band-edge", "Sync", "Pulls a PSK signal's centre to 0 Hz before the matched filter; put a complex AGC before it.", &[Complex], &[Complex], &[num("baud", "Baud", 2_400.0, 1.0, 1_000_000.0), num("rolloff", "Roll-off", 0.35, 0.05, 1.0), num("taps", "Taps", 45.0, 5.0, 511.0), num("loop_bw", "Loop bandwidth", 0.004, 0.0001, 0.1)]),
    kind("symbol_sync", "Symbol sync", "Sync", "One sample per symbol at the symbol centres (Gardner, or Mueller-Müller after the carrier is locked).", &[Complex], &[Complex], &[num("baud", "Baud", 2_400.0, 1.0, 1_000_000.0), pick("ted", "Detector", &["gardner", "mueller-muller"]), num("loop_bw", "Loop bandwidth", 0.01, 0.0005, 0.2)]),
    kind("pfb_sync", "Polyphase clock sync", "Sync", "Matched RRC filter and symbol timing in one: a bank of sub-filters at fractions of a sample, steered to the peak of the filtered pulse. One sample per symbol; put an AGC before it.", &[Complex], &[Complex], &[num("baud", "Baud", 2_400.0, 1.0, 1_000_000.0), num("rolloff", "Roll-off", 0.35, 0.05, 1.0), num("arms", "Sub-filters", 32.0, 2.0, 256.0), num("loop_bw", "Loop bandwidth", 0.03, 0.0005, 0.2)]),
    kind("costas", "Costas loop", "Sync", "Locks the carrier of PSK symbols: BPSK on the I axis, QPSK on the diagonals.", &[Complex], &[Complex], &[pick("order", "Type", &["bpsk", "qpsk", "8psk"]), num("loop_bw", "Loop bandwidth", 0.0628, 0.001, 0.5)]),
    kind("cma", "CMA equaliser", "Sync", "Blind equaliser for constant-modulus signals (PSK, FSK): an adaptive FIR that pulls each output's magnitude to the modulus, undoing echoes and filter tilt whatever the carrier's phase. Give it 1 or 2 samples a symbol (after Symbol sync, or at twice the baud); one symbol out per Samples per symbol in. Put a Costas loop after it.", &[Complex], &[Complex], &[num("taps", "Taps", 11.0, 1.0, 127.0), num("mu", "Step size (μ)", 0.005, 0.0, 0.5), num("modulus", "Modulus", 1.0, 0.01, 10.0), num("sps", "Samples per symbol", 1.0, 1.0, 8.0)]),
    kind("baud_estimator", "Baud estimator", "Inspect", "The symbol rate of an unknown signal, one estimate per N samples (0 when none): FAC (first zero of the autocorrelation; best for square pulses) or nonlinear (the line at the symbol rate in |x[n] − x[n−1]|²; best for shaped pulses). Wire it to a Number probe.", &[Complex], &[Real], &[pick("method", "Method", &["fac", "nonlinear"]), num("size", "N (samples)", 65_536.0, 1_024.0, 1_048_576.0)]),
    kind("power", "x², x⁴, x⁸", "Inspect", "Raises each sample to a power, keeping its magnitude: BPSK (x²), QPSK (x⁴) or 8PSK (x⁸) becomes a carrier at that multiple of its offset. Wire it to a Spectrum probe.", &[Complex], &[Complex], &[pick("power", "Power", &["x²", "x⁴", "x⁸"])]),
    kind("cyclo", "Cyclostationary", "Inspect", "x[n] times x[n − lag] conjugated: its spectrum has lines at the symbol rate and its multiples (the cycle frequencies), wherever the carrier is. Wire it to a Spectrum probe.", &[Complex], &[Complex], &[num("lag", "Lag (samples)", 1.0, 1.0, 64.0)]),
    kind("drift", "Drift inspector", "Inspect", "The carrier's offset (Hz) once per N samples, from the line of x, x², x⁴ or x⁸ (pick the PSK order; x for a carrier); 0 when there is no line. Wire it to a Scope or Number probe to watch it drift.", &[Complex], &[Real], &[pick("power", "Power", &["x", "x²", "x⁴", "x⁸"]), num("size", "N (samples)", 65_536.0, 1_024.0, 1_048_576.0)]),
    kind("power_meter", "Power inspector", "Inspect", "The mean power (dBFS) once per N samples: fades, bursts and the noise floor over time. Wire it to a Scope or Number probe.", &[Complex], &[Real], &[num("size", "N (samples)", 4_096.0, 16.0, 1_048_576.0)]),
    kind("complex_to", "Complex to real", "Math", "One part of each complex sample.", &[Complex], &[Real], &[pick("part", "Part", &["magnitude", "phase", "real", "imaginary", "power"])]),
    kind("math", "Math", "Math", "Each sample times, plus, or the absolute value.", &[Real], &[Real], &[pick("op", "Operation", &["multiply", "add", "absolute"]), num("value", "Value", 1.0, -1e6, 1e6)]),
    kind("script", "Script (samples)", "Math", "Your own function, in Rhai: x is this run's samples (an array), rate their rate and state a map kept between runs; the last value is the output array (x.map(|v| v * v) squares them). Sandboxed: no files or network, and each run is stopped at the time limit or when it builds something too large.", &[Real], &[Real], &[text("code", "Script", "x.map(|v| v * 0.5)"), num("time_ms", "Time limit per run (ms)", 50.0, 1.0, 10_000.0)]),
    kind("moving_average", "Moving average", "Math", "Mean of the last N samples.", &[Real], &[Real], &[num("length", "Length", 8.0, 1.0, 4_096.0)]),
    kind("add", "Add", "Math", "The two inputs added sample by sample.", &[Complex, Complex], &[Complex], &[]),
    kind("multiply", "Multiply", "Math", "The two inputs multiplied sample by sample (a mixer).", &[Complex, Complex], &[Complex], &[]),
    kind("conjugate", "Conjugate", "Math", "Flips the sign of Q: the spectrum mirrored.", &[Complex], &[Complex], &[]),
    kind("float_to_complex", "Real to complex", "Math", "The first input as I, the second as Q.", &[Real, Real], &[Complex], &[]),
    kind("integrate", "Integrate", "Math", "The sum of each N samples; one out per N in.", &[Complex], &[Complex], &[num("length", "N", 8.0, 1.0, 65_536.0)]),
    kind("threshold", "Threshold", "Math", "1 once the signal rises above high, 0 once it falls below low.", &[Real], &[Real], &[num("low", "Low", 0.25, -1e6, 1e6), num("high", "High", 0.75, -1e6, 1e6)]),
    kind("fft", "FFT", "Math", "Each N samples become their N-point spectrum, 0 Hz in the middle.", &[Complex], &[Complex], &[num("size", "Size", 1_024.0, 2.0, 65_536.0), pick("window", "Window", &["hann", "none"])]),
    kind("goertzel", "Goertzel", "Math", "The power at one frequency over each N samples (a sine of amplitude A gives A²).", &[Real], &[Real], &[num("freq_hz", "Frequency (Hz)", 1_000.0, 0.0, 1_250_000.0), num("length", "N", 480.0, 2.0, 1_000_000.0)]),
    kind("delay", "Delay", "Stream", "The signal N samples later.", &[Complex], &[Complex], &[num("samples", "Samples", 1.0, 0.0, 1_000_000.0)]),
    kind("skip_head", "Skip head", "Stream", "Drops the first N samples, passes the rest.", &[Complex], &[Complex], &[num("samples", "Samples", 1_000.0, 0.0, 1e12)]),
    kind("head", "Head", "Stream", "Passes the first N samples, then nothing.", &[Complex], &[Complex], &[num("samples", "Samples", 48_000.0, 0.0, 1e12)]),
    kind("keep_1_in_n", "Keep 1 in N", "Stream", "Keeps one sample in N, with no filter.", &[Complex], &[Complex], &[num("n", "N", 2.0, 1.0, 100_000.0)]),
    kind("interleave", "Interleave", "Stream", "One sample from each input in turn.", &[Real, Real], &[Real], &[]),
    kind("deinterleave", "Deinterleave", "Stream", "Samples to the two outputs in turn (soft bits I, Q, I, Q … to I and Q).", &[Real], &[Real, Real], &[]),
    kind("selector", "Selector", "Stream", "Passes one of the two inputs.", &[Complex, Complex], &[Complex], &[pick("input", "Input", &["first", "second"])]),
    kind("valve", "Valve", "Stream", "Passes the signal, or nothing.", &[Complex], &[Complex], &[pick("state", "State", &["open", "closed"])]),
    kind("sample_and_hold", "Sample and hold", "Stream", "Takes the first input where the second (bits) is 1 and holds it in between.", &[Real, Bytes], &[Real], &[]),
    kind("peak_detector", "Peak detector", "Stream", "1 at each peak above the threshold, 0 elsewhere; one sample late.", &[Real], &[Bytes], &[num("threshold", "Threshold", 0.5, -1e6, 1e6)]),
    kind("clock_recovery", "Clock recovery", "Bits", "One sample per symbol, timed from the zero crossings.", &[Real], &[Real], &[num("baud", "Baud", 1_200.0, 1.0, 100_000.0)]),
    kind("slicer", "Binary slicer", "Bits", "1 above zero, 0 below.", &[Real], &[Bytes], &[]),
    kind("psk_slicer", "PSK slicer", "Bits", "Each symbol to its bits: BPSK 1, QPSK 2 (I then Q, 1 above zero), 8PSK 3 (Gray).", &[Complex], &[Bytes], &[pick("order", "Type", &["bpsk", "qpsk", "8psk"])]),
    kind("constellation_decoder", "Constellation decoder", "Bits", "Each symbol to its bits, hard (nearest point) and soft (> 0 is 1, for Viterbi): BPSK, QPSK, 8PSK as the PSK slicer, 16QAM Gray-coded per axis, I bits first. Unit power, as after a Costas loop and AGC.", &[Complex], &[Bytes, Real], &[pick("type", "Type", &["bpsk", "qpsk", "8psk", "16qam"])]),
    kind("repack", "Repack bits", "Bits", "The low k bits of each byte, regrouped l bits a byte (1 and 2: bits to 2-bit symbols).", &[Bytes], &[Bytes], &[num("k", "Bits in (k)", 1.0, 1.0, 8.0), num("l", "Bits out (l)", 2.0, 1.0, 8.0), pick("order", "Bit order", &["msb first", "lsb first"])]),
    kind("symbol_map", "Symbol map", "Bits", "Each value to the one at that place in the table (0, 1, 3, 2 turns positions into Gray code).", &[Bytes], &[Bytes], &[text("table", "Table", "0, 1, 3, 2")]),
    kind("chunks_to_symbols", "Chunks to symbols", "Bits", "Each value to the complex point at that place in the table: a reference constellation to compare with, or symbols to feed a test. Nothing is transmitted.", &[Bytes], &[Complex], &[text("table", "Table", "-1, 1")]),
    kind("nrzi", "NRZI decode", "Bits", "No change = 1, a change = 0.", &[Bytes], &[Bytes], &[]),
    kind("hdlc", "HDLC deframe", "Bits", "Flags, bit unstuffing and the CRC-16 check; frames out.", &[Bytes], &[Packets], &[]),
    kind("access_code", "Access code", "Bits", "Finds a sync word in the bits (up to N wrong) and gives the bytes after it as a frame. The code is hex (0x1ACFFC1D) or bits (0110…). The second output is the bits, with a \"sync\" tag (bits wrong) on the first bit after each match.", &[Bytes], &[Packets, Bytes], &[text("code", "Code", "0x1ACFFC1D"), num("errors", "Bits wrong", 0.0, 0.0, 16.0), num("length", "Frame bytes", 64.0, 1.0, 65_536.0)]),
    kind("descrambler", "Descrambler", "Bits", "Self-synchronising descrambler: each bit xor the earlier bits whose places are set in the mask (G3RUH x^17 + x^12 + 1 is 135168).", &[Bytes], &[Bytes], &[num("mask", "Mask", 135_168.0, 1.0, 9.007_199_254_740_991e15)]),
    kind("diff_decode", "Differential decode", "Bits", "A change = 1, no change = 0.", &[Bytes], &[Bytes], &[]),
    kind("pack", "Pack bits", "Bits", "Bits into bytes, N bytes a frame.", &[Bytes], &[Packets], &[num("length", "Frame bytes", 1.0, 1.0, 65_536.0), pick("order", "Bit order", &["msb first", "lsb first"])]),
    kind("unpack", "Unpack bits", "Bits", "Frames into bits.", &[Packets], &[Bytes], &[pick("order", "Bit order", &["msb first", "lsb first"])]),
    kind("script_bits", "Script (bits)", "Bits", "Your own function on bits, in Rhai: x is this run's bits (0 and 1), state a map kept between runs; the last value is the output (non-zero is 1). Sandboxed, with a time limit per run.", &[Bytes], &[Bytes], &[text("code", "Script", "x.map(|b| 1 - b)"), num("time_ms", "Time limit per run (ms)", 50.0, 1.0, 10_000.0)]),
    kind("viterbi", "Viterbi", "FEC", "Rate 1/2, K = 7 convolutional decoder on soft bits (> 0 is 1), in pairs. Taps with the newest bit lowest; CCSDS (171, 133 octal) is 79 and 109.", &[Real], &[Bytes], &[num("g1", "Taps 1", 79.0, 1.0, 127.0), num("g2", "Taps 2", 109.0, 1.0, 127.0)]),
    kind("reed_solomon", "Reed-Solomon", "FEC", "Corrects each frame (a codeword of up to 255 bytes, parity last; GF(256) 0x11D, roots from α^0) and drops it when it cannot.", &[Packets], &[Packets], &[num("parity", "Parity bytes", 16.0, 2.0, 64.0)]),
    kind("crc", "CRC check", "FEC", "Keeps frames whose last bytes are their CRC, without it; drops the rest.", &[Packets], &[Packets], &[pick("type", "CRC", &["crc16-x25", "crc16-ccitt", "crc16-xmodem", "crc32", "crc32-mpeg2"])]),
    kind("trellis_viterbi", "Trellis decoder (Viterbi)", "FEC", "The most likely input on any trellis you give: inputs per step, then for each state and input (state 0's inputs first) the next state and the output symbol, sent as this many bits, MSB first. Soft bits in (> 0 is 1); the inputs' bits out, held back by the traceback depth. The default is the K = 3 (7, 5) code.", &[Real], &[Bytes], &[num("inputs", "Inputs per step", 2.0, 2.0, 256.0), text("next", "Next state", "0, 2, 0, 2, 1, 3, 1, 3"), text("outputs", "Output symbol", "0, 3, 3, 0, 2, 1, 1, 2"), num("bits", "Bits per output", 2.0, 1.0, 16.0), num("block", "Traceback depth (steps)", 64.0, 4.0, 100_000.0)]),
    kind("trellis_bcjr", "Trellis decoder (BCJR)", "FEC", "Max-log-MAP on any trellis you give (as the Viterbi trellis decoder), a block of steps at a time with the start and end states unknown: a soft value per input bit out (> 0 is 1), for a decoder after it.", &[Real], &[Real], &[num("inputs", "Inputs per step", 2.0, 2.0, 256.0), text("next", "Next state", "0, 2, 0, 2, 1, 3, 1, 3"), text("outputs", "Output symbol", "0, 3, 3, 0, 2, 1, 1, 2"), num("bits", "Bits per output", 2.0, 1.0, 16.0), num("block", "Block (steps)", 256.0, 4.0, 100_000.0)]),
    kind("ldpc", "LDPC decoder", "FEC", "Min-sum belief propagation on any parity-check matrix: each check's bit positions (0 is a codeword's first bit), semicolons between checks. N soft bits in (> 0 is 1) per codeword; its first K bits out once every check holds, nothing when they still fail. The default is the Hamming (7, 4) code.", &[Real], &[Bytes], &[num("n", "Codeword bits (N)", 7.0, 2.0, 65_536.0), text("checks", "Checks", "0 1 2 4; 0 1 3 5; 0 2 3 6"), num("keep", "Bits out (K, 0 = all)", 4.0, 0.0, 65_536.0), num("iterations", "Iterations", 50.0, 1.0, 1_000.0)]),
    kind("polar", "Polar decoder", "FEC", "5G NR polar code (3GPP TS 38.212, as on the PBCH: N at most 512, E at least N): E soft bits in (> 0 is 1), successive-cancellation list decoding, the K bits out (the CRC included) from the likeliest path that passes the CRC.", &[Real], &[Bytes], &[num("k", "K (bits, CRC included)", 56.0, 1.0, 164.0), num("e", "E (coded bits)", 864.0, 32.0, 8_192.0), num("list", "List size", 8.0, 1.0, 32.0), pick("crc", "CRC", &["crc24c", "none"]), pick("interleave", "Input interleaver", &["on", "off"])]),
    kind("header_payload", "Header/payload demux", "FEC", "Splits each frame into a header and a payload whose length is a field of the header (big-endian, at byte at, width bytes) times scale plus extra (a CRC, say); frames too short are dropped.", &[Packets], &[Packets, Packets], &[num("header", "Header bytes", 4.0, 0.0, 65_536.0), num("at", "Length at byte", 0.0, 0.0, 65_535.0), num("width", "Length bytes", 1.0, 1.0, 4.0), num("scale", "Scale", 1.0, 0.0, 65_536.0), num("extra", "Plus", 0.0, -65_536.0, 65_536.0)]),
    kind("header_payload_tags", "Header/payload demux (tags)", "FEC", "On samples, steered by stream tags: a trigger tag starts a header of fixed length on the first output; the payload follows on the second, as long as a length tag (on the trigger or inside the header) times the scale, else Payload (0: up to the end tag). Its first item is tagged packet_len.", &[Complex], &[Complex, Complex], &[text("trigger", "Trigger tag", "burst"), num("header", "Header (samples)", 32.0, 0.0, 1_048_576.0), text("length_key", "Length tag", "length"), num("scale", "Samples per length unit", 1.0, 0.0, 65_536.0), num("payload", "Payload (samples, 0 = to the end tag)", 0.0, 0.0, 16_777_216.0), text("end", "End tag", "burst_end")]),
    kind("burst_to_pdu", "Burst to PDU", "Bits", "The items from a start tag to an end tag (not included), or to a \"length\" tag's count, or Length, become one frame; the start tag goes with it. Bits may be packed into bytes.", &[Bytes], &[Packets], &[text("start", "Start tag", "burst"), text("end", "End tag", "burst_end"), num("length", "Length", 4_096.0, 1.0, 65_536.0), pick("order", "Bits", &["as they are", "msb first", "lsb first"])]),
    kind("wpcr", "Wpcr", "Bits", "Whole-packet clock recovery: each tagged burst (\"burst\" to \"burst_end\") is sliced at the middle of its two levels and its symbol rate read from the spectrum of its transitions; bits out, tagged with the burst's baud and length.", &[Real], &[Bytes], &[num("max", "Longest burst (samples)", 65_536.0, 16.0, 4_194_304.0)]),
    kind("il2p", "IL2P", "FEC", "IL2P packets (sync word 0xF15E48, either polarity): header and payload Reed-Solomon corrected and descrambled, then given out as AX.25 frames for Text out.", &[Bytes], &[Packets], &[]),
    kind("decoder", "Decoder", "Decoders", "A whole decoder, as Decode runs it, on this signal: what it finds shows in its usual views, its sound comes out here. Give it at least the rate it needs; settings are its JSON settings (empty: its defaults).", &[Complex], &[Real], &[text("plugin", "Decoder", "aprs"), text("settings", "Settings (JSON)", "")]),
    kind("aprs_frames", "APRS (from frames)", "Decoders", "AX.25 frames (from HDLC deframe) to APRS packets, shown in the APRS view.", &[Packets], &[], &[]),
    kind("ais_frames", "AIS (from frames)", "Decoders", "HDLC frames to AIS messages, shown with the ships.", &[Packets], &[], &[pick("channel", "Channel", &["A", "B"])]),
    kind("pocsag_bits", "POCSAG (from bits)", "Decoders", "Bits at the baud rate, either polarity, to pager messages.", &[Bytes], &[], &[pick("baud", "Baud", &["512", "1200", "2400"])]),
    kind("rtty_levels", "RTTY (from levels)", "Decoders", "A mark-minus-space level averaged over one bit (> 0 is mark) to RTTY text: start bit, 5 ITA2 bits, stop bits.", &[Real], &[], &[num("baud", "Baud", 45.45, 10.0, 300.0), pick("polarity", "Polarity", &["normal", "inverted"])]),
    kind("ffsk_bits", "FFSK (from soft bits)", "Decoders", "Soft bits at 1200 baud (> 0 is the 1200 Hz tone, as AFSK tones and Clock recovery give them) to MDC1200, FleetSync and end-of-train bursts, shown in the tones view.", &[Real], &[], &[]),
    kind("adsb_magnitude", "ADS-B (from magnitude)", "Decoders", "The magnitude of a 1090 MHz signal at 2 MS/s or more to aircraft: preambles, PPM bits, CRC.", &[Real], &[], &[]),
    kind("apt_words", "NOAA APT (from envelope)", "Decoders", "The 2400 Hz subcarrier's envelope at 4160 words a second (put a Resample before it) to picture lines: sync, levels, lines.", &[Real], &[], &[]),
    kind("ism_levels", "ISM OOK (from levels)", "Decoders", "On/off levels (above 0.5 is on, as Threshold gives them) to ISM devices: pulse widths, then the protocol rows.", &[Real], &[], &[num("min_pulse_us", "Shortest pulse (µs)", 25.0, 1.0, 10_000.0), num("max_gap_us", "Longest gap (µs)", 10_000.0, 100.0, 1_000_000.0)]),
    kind("file_sink", "File sink", "Output", "Writes the samples to a file: raw (cf32, I and Q as 32-bit floats) or WAV (2 channels, 32-bit float) at the port's rate. Desktop only; it starts a new file each time the graph is built.", &[Complex], &[], &[text("path", "File", ""), pick("format", "Format", &["raw", "wav"])]),
    kind("file_sink_real", "File sink (real)", "Output", "Writes real samples to a file: raw (f32) or WAV (1 channel, 32-bit float) at the port's rate. Desktop only.", &[Real], &[], &[text("path", "File", ""), pick("format", "Format", &["raw", "wav"])]),
    kind("audio_out", "Audio out", "Output", "Plays the signal (one per graph).", &[Real], &[], &[num("volume", "Volume", 1.0, 0.0, 4.0)]),
    kind("text_out", "Text out", "Output", "Lists each frame: AX.25 as text, hex or plain text.", &[Packets], &[], &[pick("format", "Format", &["ax25", "hex", "text"])]),
    kind("scope", "Scope", "Probes", "The signal against time.", &[Real], &[], &[]),
    kind("spectrum", "Spectrum", "Probes", "Power against frequency.", &[Complex], &[], &[]),
    kind("constellation", "Constellation", "Probes", "I against Q.", &[Complex], &[], &[]),
    kind("eye", "Eye", "Probes", "Two-symbol traces on top of each other.", &[Real], &[], &[num("baud", "Baud", 1_200.0, 1.0, 100_000.0)]),
    kind("histogram", "Histogram", "Probes", "How often each value occurs: two peaks for clean binary symbols.", &[Real], &[], &[]),
    kind("bit_raster", "Bit raster", "Probes", "Bits as a picture, a set number per row: repeating frames show as stripes.", &[Bytes], &[], &[num("width", "Bits per row", 64.0, 8.0, 512.0)]),
    kind("symbol_recorder", "Symbol recorder", "Probes", "Records this many symbols (each byte one, as a slicer or constellation decoder gives them) and shows them as a raster, a set number per row; once full, Save symbols writes them as text, one hex digit each. Change a parameter to record again.", &[Bytes], &[], &[num("length", "Symbols", 4_096.0, 16.0, 1_048_576.0), num("width", "Symbols per row", 64.0, 8.0, 512.0)]),
    kind("number", "Number", "Probes", "The mean of the latest samples as a number.", &[Real], &[], &[]),
    kind("time_probe", "Time probe", "Probes", "Up to 4 traces against time, held still by a trigger on the first: a level crossed on a rising or falling edge, or a stream tag; free runs without one.", &[Real], &[], &[num("traces", "Traces", 2.0, 1.0, 4.0), pick("trigger", "Trigger", &["free", "level", "tag"]), pick("edge", "Edge", &["rising", "falling"]), num("level", "Level", 0.5, -1e6, 1e6), text("tag", "Tag", "burst"), num("length", "Points per trace", 256.0, 16.0, 1_024.0), num("pre", "Before the trigger (%)", 10.0, 0.0, 90.0)]),
    kind("pad_in", "Pad in", "Sub-graph", "An input of this graph when it is used as a block in another (in the order of the list).", &[], &[], &[pick("type", "Type", &["complex", "real", "bytes", "packets"])]),
    kind("pad_out", "Pad out", "Sub-graph", "An output of this graph when it is used as a block in another.", &[], &[], &[pick("type", "Type", &["complex", "real", "bytes", "packets"])]),
    kind("hier", "Sub-graph", "", "A saved graph used as one block: its pads are the ports, its variables the parameters.", &[], &[], &[]),
    kind("placeholder", "GNU Radio block", "", "Stands in for a GNU Radio block that has no match here; the graph cannot run until it is replaced or deleted.", &[], &[], &[text("grc_id", "GNU Radio id", "")]),
];

pub fn kind_of(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

/// A running block. `iq` is the channel input (only "Receiver IQ" reads it); sinks write to `out`.
pub trait Block: Send {
    fn work(&mut self, iq: &[Complex32], ins: &[&Buf], outs: &mut [Buf], out: &mut ChannelOutput);

    /// Whether the engine copies the first input's tags onto the outputs; blocks that read tags
    /// and make their own say no.
    fn passes_tags(&self) -> bool {
        true
    }
}

/// Builds a block for input rate `rate`; returns it with its output rate.
pub fn make(spec: &BlockSpec, rate: f64) -> Result<(Box<dyn Block>, f64), String> {
    let n = |k: &str| spec.num(k);
    let id = spec.id.clone();
    let b: (Box<dyn Block>, f64) = match spec.kind.as_str() {
        "iq_in" => {
            let factor = ((rate / n("rate_hz")).floor() as usize).max(1);
            (Box::new(IqIn(Decimator::new(factor))), rate / factor as f64)
        }
        "shift" => (Box::new(Shift(Nco::new(n("freq_hz"), rate))), rate),
        "low_pass" => {
            let taps = (n("taps") as usize).clamp(9, 1023) | 1;
            (Box::new(LowPass(Fir::lowpass(taps, (n("cutoff_hz") / rate).min(0.5)))), rate)
        }
        "high_pass" => {
            let t = lowpass_taps(odd(n("taps")), (n("cutoff_hz") / rate).min(0.5)).into_iter().map(|t| Complex32::new(t, 0.0)).collect();
            (Box::new(LowPass(Fir::new(invert(t)))), rate)
        }
        "band_pass" | "band_reject" => {
            let (a, b) = (n("low_hz") / rate, n("high_hz") / rate);
            let t = bandpass_taps(odd(n("taps")), a.min(b).max(-0.5), a.max(b).min(0.5));
            (Box::new(LowPass(Fir::new(if spec.kind == "band_pass" { t } else { invert(t) }))), rate)
        }
        "decimate" => {
            let f = (n("factor") as usize).max(1);
            (Box::new(Decimate(Decimator::new(f))), rate / f as f64)
        }
        "resample" => {
            let to = n("rate_hz").max(1.0);
            (Box::new(Resample(Resampler::new(rate, to))), to)
        }
        "fft_low_pass" => {
            let taps = (n("taps") as usize).clamp(9, 16_383) | 1;
            let t: Vec<Complex32> = lowpass_taps(taps, (n("cutoff_hz") / rate).min(0.5)).into_iter().map(|t| Complex32::new(t, 0.0)).collect();
            (Box::new(FftLowPass(FftFilter::new(&t))), rate)
        }
        "rrc" => {
            let t = rrc_taps((rate / n("baud").max(1.0)) as f32, n("rolloff") as f32, 6.0);
            (Box::new(LowPass(Fir::new(t.into_iter().map(|t| Complex32::new(t, 0.0)).collect()))), rate)
        }
        "iq_balance" => (Box::new(InPlaceC(Box::new(IqBalance::new((n("tau_ms") * 1e-3 * rate) as f32)))), rate),
        "hilbert" => (Box::new(HilbertBlock(Hilbert::new(n("taps") as usize))), rate),
        "complex_agc" => {
            let per = |ms: f64| (1.0 / (ms * 1e-3 * rate).max(1.0)) as f32;
            (Box::new(InPlaceC(Box::new(ComplexAgc::new(per(n("attack_ms")), per(n("decay_ms")), n("reference") as f32)))), rate)
        }
        "psk_demod" => {
            let baud = n("baud").clamp(1.0, rate / 2.0);
            (Box::new(PskDemod(Psk::new(rate, baud, spec.choice("mode") == 1))), 2.0 * baud)
        }
        "fsk_demod" => {
            let baud = n("baud").clamp(1.0, rate / 2.0);
            (Box::new(FskDemod(Fsk::new(rate, 0.0, baud, n("deviation_hz").max(1.0)))), baud)
        }
        "fll" => {
            let f = FllBandEdge::new((rate / n("baud").max(1.0)) as f32, n("rolloff") as f32, n("taps") as usize, n("loop_bw") as f32);
            (Box::new(InPlaceC(Box::new(f))), rate)
        }
        "symbol_sync" => {
            let baud = n("baud").clamp(1.0, rate / 1.5);
            let ted = if spec.choice("ted") == 1 { Ted::MuellerMuller } else { Ted::Gardner };
            (Box::new(Sync(SymbolSync::new((rate / baud) as f32, ted, n("loop_bw") as f32))), baud)
        }
        "costas" => (Box::new(InPlaceC(Box::new(Costas::new(ORDERS[spec.choice("order")], n("loop_bw") as f32)))), rate),
        "dc_block" => (Box::new(RealOp(Box::new(DcBlock::new(rate, n("cutoff_hz"))))), rate),
        "deemphasis" => (Box::new(RealOp(Box::new(Deemphasis::new(rate, n("tau_us") * 1e-6)))), rate),
        "agc" => {
            let agc = Agc::new(rate, n("attack_ms") * 1e-3, n("decay_ms") * 1e-3, 0.0, n("target") as f32);
            (Box::new(RealOp(Box::new(agc))), rate)
        }
        "am_demod" => (Box::new(AmDemod(CarrierAgc::new(rate, 0.1))), rate),
        "fm_demod" => (Box::new(FmDemod(FmDiscriminator::new(rate, n("deviation_hz").max(1.0)))), rate),
        "squelch" => (Box::new(Squelch { threshold: n("threshold_db") as f32, open: false }), rate),
        "afsk_demod" => {
            let t = ToneDiscriminator::new(rate, n("mark_hz"), n("space_hz"), n("baud").max(1.0));
            (Box::new(Afsk(t)), rate)
        }
        "complex_to" => (Box::new(ComplexTo(spec.choice("part"))), rate),
        "math" => (Box::new(Math(spec.choice("op"), n("value") as f32)), rate),
        "moving_average" => {
            let len = (n("length") as usize).clamp(1, 4096);
            (Box::new(MovingAverage { hist: VecDeque::from(vec![0.0; len]), sum: 0.0 }), rate)
        }
        "clock_recovery" => {
            let baud = n("baud").clamp(1.0, rate / 2.0);
            (Box::new(Clock(ZeroCrossingClock::new(rate, baud))), baud)
        }
        "slicer" => (Box::new(Slicer), rate),
        "nrzi" => (Box::new(NrziBlock(Nrzi::default())), rate),
        "hdlc" => (Box::new(Hdlc(HdlcDeframer::default())), rate),
        "audio_out" => (Box::new(AudioOut(Resampler::new(rate, AUDIO_RATE), n("volume") as f32, Vec::new())), rate),
        "text_out" => (Box::new(TextOut { id, format: spec.choice("format") }), rate),
        "scope" | "eye" | "constellation" | "spectrum" | "histogram" | "bit_raster" | "number" => {
            let probe = Probe {
                id,
                kind: kind_of(&spec.kind).map_or("", |k| k.id),
                rate,
                every: (rate / PROBE_HZ).max(1.0) as usize,
                count: 0,
                real: VecDeque::new(),
                iq: VecDeque::new(),
                spectrum: (spec.kind == "spectrum").then(|| Spectrum::new(512, 512)),
                last: None,
                sps: rate / n("baud").max(1.0),
                bits: VecDeque::new(),
                width: (n("width") as usize).clamp(8, 512),
            };
            (Box::new(probe), rate)
        }
        _ => return crate::stream::make(spec, rate),
    };
    Ok(b)
}

/// A tap count from a parameter: odd, so the filter has a centre tap.
fn odd(taps: f64) -> usize {
    (taps as usize).clamp(9, 1023) | 1
}

/// The taps of all-pass minus this filter: low-pass becomes high-pass, band-pass band-reject.
fn invert(mut taps: Vec<Complex32>) -> Vec<Complex32> {
    taps.iter_mut().for_each(|t| *t = -*t);
    let mid = taps.len() / 2;
    taps[mid] += 1.0;
    taps
}

struct IqIn(Decimator);
impl Block for IqIn {
    fn work(&mut self, iq: &[Complex32], _: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(iq, &mut outs[0].c);
    }
}

struct Shift(Nco);
impl Block for Shift {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].c.extend_from_slice(&ins[0].c);
        self.0.mix(&mut outs[0].c);
    }
}

struct LowPass(Fir);
impl Block for LowPass {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].c.extend_from_slice(&ins[0].c);
        self.0.process(&mut outs[0].c);
    }
}

struct Decimate(Decimator);
impl Block for Decimate {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(&ins[0].c, &mut outs[0].c);
    }
}

struct Resample(Resampler);
impl Block for Resample {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(&ins[0].r, &mut outs[0].r);
    }
}

/// An in-place real filter from `sdr-dsp`.
trait InPlace: Send {
    fn run(&mut self, buf: &mut [f32]);
}
impl InPlace for DcBlock {
    fn run(&mut self, buf: &mut [f32]) {
        self.process(buf)
    }
}
impl InPlace for Deemphasis {
    fn run(&mut self, buf: &mut [f32]) {
        self.process(buf)
    }
}
impl InPlace for Agc {
    fn run(&mut self, buf: &mut [f32]) {
        self.process(buf)
    }
}

struct RealOp(Box<dyn InPlace>);
impl Block for RealOp {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].r.extend_from_slice(&ins[0].r);
        self.0.run(&mut outs[0].r);
    }
}

/// An in-place complex block from `sdr-dsp`.
trait InPlaceComplex: Send {
    fn run(&mut self, buf: &mut [Complex32]);
}
macro_rules! in_place_complex {
    ($($t:ty),*) => {$(
        impl InPlaceComplex for $t {
            fn run(&mut self, buf: &mut [Complex32]) {
                self.process(buf)
            }
        }
    )*};
}
in_place_complex!(IqBalance, ComplexAgc, FllBandEdge, Costas);

struct InPlaceC(Box<dyn InPlaceComplex>);
impl Block for InPlaceC {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].c.extend_from_slice(&ins[0].c);
        self.0.run(&mut outs[0].c);
    }
}

struct FftLowPass(FftFilter);
impl Block for FftLowPass {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(&ins[0].c, &mut outs[0].c);
    }
}

struct HilbertBlock(Hilbert);
impl Block for HilbertBlock {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(&ins[0].r, &mut outs[0].c);
    }
}

struct PskDemod(Psk);
impl Block for PskDemod {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(&ins[0].c, &mut outs[0].r);
    }
}

struct FskDemod(Fsk);
impl Block for FskDemod {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let out = &mut outs[0].b;
        self.0.process(&ins[0].c, |s| {
            out.push(u8::from(s));
            false
        });
    }
}

struct Sync(SymbolSync);
impl Block for Sync {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(&ins[0].c, &mut outs[0].c);
    }
}

struct AmDemod(CarrierAgc);
impl Block for AmDemod {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].r.extend(ins[0].c.iter().map(|s| s.norm()));
        self.0.process(&mut outs[0].r);
    }
}

struct FmDemod(FmDiscriminator);
impl Block for FmDemod {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(&ins[0].c, &mut outs[0].r);
    }
}

struct Squelch {
    threshold: f32,
    open: bool,
}
impl Block for Squelch {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let x = &ins[0].c;
        if x.is_empty() {
            return;
        }
        let db = 10.0 * (x.iter().map(|s| s.norm_sqr()).sum::<f32>() / x.len() as f32).max(1e-20).log10();
        // 2 dB hysteresis so it does not chatter at the threshold.
        let was = self.open;
        self.open = db >= self.threshold - if self.open { 2.0 } else { 0.0 };
        if self.open != was {
            let key = if self.open { "burst" } else { "burst_end" };
            outs[0].tags.push(Tag::new(0, key, json!((db * 10.0).round() / 10.0)));
        }
        if self.open {
            outs[0].c.extend_from_slice(x);
        } else {
            outs[0].c.resize(x.len(), Complex32::default());
        }
    }
}

struct Afsk(ToneDiscriminator);
impl Block for Afsk {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(&ins[0].r, &mut outs[0].r);
    }
}

struct ComplexTo(usize);
impl Block for ComplexTo {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let f: fn(&Complex32) -> f32 = match self.0 {
            0 => |s| s.norm(),
            1 => |s| s.arg(),
            2 => |s| s.re,
            3 => |s| s.im,
            _ => |s| s.norm_sqr(),
        };
        outs[0].r.extend(ins[0].c.iter().map(f));
    }
}

struct Math(usize, f32);
impl Block for Math {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let v = self.1;
        let x = ins[0].r.iter();
        match self.0 {
            0 => outs[0].r.extend(x.map(|s| s * v)),
            1 => outs[0].r.extend(x.map(|s| s + v)),
            _ => outs[0].r.extend(x.map(|s| s.abs())),
        }
    }
}

struct MovingAverage {
    hist: VecDeque<f32>,
    sum: f64,
}
impl Block for MovingAverage {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        let n = self.hist.len() as f64;
        for &s in &ins[0].r {
            self.sum += s as f64 - self.hist.pop_front().unwrap_or(0.0) as f64;
            self.hist.push_back(s);
            outs[0].r.push((self.sum / n) as f32);
        }
    }
}

struct Clock(ZeroCrossingClock);
impl Block for Clock {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        self.0.process(&ins[0].r, &mut outs[0].r);
    }
}

struct Slicer;
impl Block for Slicer {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].b.extend(ins[0].r.iter().map(|&s| u8::from(s > 0.0)));
    }
}

struct NrziBlock(Nrzi);
impl Block for NrziBlock {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].b.extend(ins[0].b.iter().map(|&b| u8::from(self.0.decode(b != 0))));
    }
}

struct Hdlc(HdlcDeframer);
impl Block for Hdlc {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], outs: &mut [Buf], _: &mut ChannelOutput) {
        outs[0].p.extend(ins[0].b.iter().filter_map(|&b| self.0.push(b != 0)));
    }
}

struct AudioOut(Resampler, f32, Vec<f32>);
impl Block for AudioOut {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        self.2.clear();
        self.0.process(&ins[0].r, &mut self.2);
        let v = self.1;
        out.audio.extend(self.2.iter().map(|s| (s * v).clamp(-1.0, 1.0)));
    }
}

struct TextOut {
    id: String,
    format: usize,
}
impl Block for TextOut {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        for (i, f) in ins[0].p.iter().enumerate() {
            let hex = || f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
            let text = match self.format {
                0 => sdr_ch_aprs::parse_frame(f).map_or_else(hex, |p| {
                    let path: String = p.path.iter().map(|h| format!(",{h}")).collect();
                    format!("{}>{}{path}:{}", p.from, p.to, p.info)
                }),
                1 => hex(),
                _ => String::from_utf8_lossy(f).into_owned(),
            };
            // The PDU's metadata after it.
            let meta: Vec<String> = ins[0].tags_at(i).map(|t| format!("{}={}", t.key, t.value)).collect();
            let text = if meta.is_empty() { text } else { format!("{text} [{}]", meta.join(", ")) };
            out.events.push(PluginEvent { source: 0, kind: "flow_text".into(), payload: json!({ "block": self.id, "text": text }) });
        }
    }
}

/// Scope, Eye, Constellation, Spectrum, Histogram and Bit raster: `flow_probe` events, at most 15
/// a second. A histogram sends 64 counts over ± `range`; a bit raster its last bits, in whole rows
/// of `width`.
struct Probe {
    id: String,
    kind: &'static str,
    rate: f64,
    every: usize,
    count: usize,
    real: VecDeque<f32>,
    iq: VecDeque<Complex32>,
    spectrum: Option<Spectrum>,
    last: Option<Vec<f32>>,
    sps: f64,
    bits: VecDeque<u8>,
    width: usize,
}
impl Block for Probe {
    fn work(&mut self, _: &[Complex32], ins: &[&Buf], _: &mut [Buf], out: &mut ChannelOutput) {
        let (r, c, b) = (&ins[0].r, &ins[0].c, &ins[0].b);
        if let Some(s) = &mut self.spectrum {
            if let Some(f) = s.push(c) {
                self.last = Some(f);
            }
        } else {
            fn keep<T>(q: &mut VecDeque<T>) {
                q.drain(..q.len().saturating_sub(PROBE_POINTS)).for_each(drop);
            }
            self.real.extend(r.iter().copied());
            keep(&mut self.real);
            let n = if self.kind == "constellation" { PROBE_POINTS / 2 } else { PROBE_POINTS };
            self.iq.extend(c.iter().copied());
            self.iq.drain(..self.iq.len().saturating_sub(n)).for_each(drop);
            self.bits.extend(b.iter().copied());
            keep(&mut self.bits);
        }
        self.count += r.len() + c.len() + b.len();
        if self.count < self.every {
            return;
        }
        self.count = 0;
        let round = |v: f32| (v * 1e4).round() / 1e4;
        let peak = self.real.iter().fold(1e-9f32, |m, v| m.max(v.abs()));
        let points = match self.kind {
            "spectrum" => match self.last.take() {
                Some(f) => json!(f.iter().map(|&v| round(v)).collect::<Vec<_>>()),
                None => return,
            },
            "constellation" => json!(self.iq.iter().map(|s| [round(s.re), round(s.im)]).collect::<Vec<_>>()),
            "histogram" => json!(histogram(self.real.make_contiguous(), peak)),
            "number" => json!([round(self.real.iter().sum::<f32>() / self.real.len().max(1) as f32)]),
            "bit_raster" => {
                let skip = self.bits.len() % self.width;
                json!(self.bits.iter().skip(skip).copied().collect::<Vec<_>>())
            }
            _ => json!(self.real.iter().map(|&v| round(v)).collect::<Vec<_>>()),
        };
        if points.as_array().is_some_and(|a| a.is_empty()) {
            return;
        }
        out.events.push(PluginEvent {
            source: 0,
            kind: "flow_probe".into(),
            payload: json!({ "block": self.id, "probe": self.kind, "rate": self.rate, "sps": self.sps, "width": self.width, "range": round(peak), "points": points }),
        });
    }
}

/// Counts in 64 bins over ± `peak`.
fn histogram(x: &[f32], peak: f32) -> Vec<u32> {
    let mut h = vec![0; 64];
    for v in x {
        h[(((v / peak + 1.0) * 32.0) as usize).min(63)] += 1;
    }
    h
}
