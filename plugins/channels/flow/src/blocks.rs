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
/// when `text` is set (to its default). `help` says in plain words what it changes, its unit and a
/// typical value.
pub struct Param {
    pub key: &'static str,
    pub label: &'static str,
    pub default: f64,
    pub range: (f64, f64),
    pub choices: &'static [&'static str],
    pub text: Option<&'static str>,
    pub help: &'static str,
}

impl Param {
    const fn help(self, help: &'static str) -> Param {
        Param { help, ..self }
    }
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
    Param { key, label, default, range: (lo, hi), choices: &[], text: None, help: "" }
}

const fn pick(key: &'static str, label: &'static str, choices: &'static [&'static str]) -> Param {
    Param { key, label, default: 0.0, range: (0.0, 0.0), choices, text: None, help: "" }
}

const fn text(key: &'static str, label: &'static str, default: &'static str) -> Param {
    Param { key, label, default: 0.0, range: (0.0, 0.0), choices: &[], text: Some(default), help: "" }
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
pub const GROUPS: &[&str] = &["Source", "Impairments", "Filters", "Demod", "Sync", "Inspect", "Math", "Stream", "Bits", "FEC", "Decoders", "Output", "Probes", "Transmit", "Sub-graph"];

/// Constellation sizes of Costas and PSK slicer, in the order of their choices.
const ORDERS: [u32; 3] = [2, 4, 8];

/// Parameter help shared by many blocks.
const TAPS: &str = "The filter's length: more taps give a sharper edge but cost more work and delay. 65 is a good start; use more when the cutoff is small next to the rate.";
const FFT_TAPS: &str = "The filter's length; thousands are cheap here. 1023 is a good start, more for a sharper edge.";
const SRC_RATE: &str = "Samples a second it makes, in Hz; pick what the blocks after it expect. 48 000 is a good start.";
const SHIFT_HZ: &str = "Where the wanted channel sits now, in Hz from the centre (negative is below); it is moved to 0 Hz. For a channel 12.5 kHz up, 12500.";
const CUTOFF: &str = "How far from the centre to keep, in Hz, on each side: 5000 keeps a 10 kHz wide channel. About 6000 suits narrow FM voice.";
const FACTOR: &str = "Keep one sample in this many, which divides the rate: 240 kHz in and 5 gives 48 kHz. Keep the new rate above twice the cutoff.";
const BAUD: &str = "Symbols a second of the signal, in baud; it must match the signal (2400, 4800, 9600 …).";
const ROLLOFF: &str = "How much extra bandwidth the transmitter's pulses use, from 0.05 to 1; it must match the signal. 0.35 is common, 0.2 and 0.5 also occur.";
const PSK_TYPE: &str = "The signal's PSK type: bpsk has 2 points, qpsk 4, 8psk 8.";
const BIT_ORDER: &str = "msb first: the first bit is the highest of the byte; lsb first: the first bit is the lowest.";
const SCRIPT_TIME: &str = "The longest one run may take, in milliseconds, before it is stopped. 50 is plenty for simple scripts.";
const TRELLIS_INPUTS: &str = "How many different inputs each step has: 2 for one bit a step.";
const TRELLIS_NEXT: &str = "The next state for each state and input, state 0's inputs first, commas between them.";
const TRELLIS_OUT: &str = "The symbol sent for each state and input, in the same order as Next state.";
const TRELLIS_BITS: &str = "How many bits each output symbol is sent as, highest bit first. 2 for a rate 1/2 code.";
const PAD_TYPE: &str = "What flows through this port: complex IQ samples, real samples, bytes (bits or symbols) or packets (frames).";
const FILE_OUT: &str = "Where to write, as a path on disk; an existing file is overwritten.";
const SAMPLES: &str = "How many samples. At 48 kHz, 48 000 is one second.";
const SEND_TO: &str = "Where to send, as host:port: 127.0.0.1:5000 for a program on this computer.";
const SEND_TYPE: &str = "What it takes and sends: complex as I, Q 32-bit floats; real as 32-bit floats; bits one a byte; packets each frame as it is. All little endian, as GNU Radio reads them.";

pub const KINDS: &[Kind] = &[
    kind("iq_in", "Receiver IQ", "Source",
        "The radio's signal as it arrives: a stream of complex samples centred on the frequency you tuned. Start most graphs here. The rate sets how much bandwidth comes through (48 000 Hz shows 48 kHz around the tuned frequency); lower is lighter, higher shows more.",
        &[], &[Complex],
        &[num("rate_hz", "Rate (Hz)", 48_000.0, 1_000.0, 2_500_000.0).help("Samples a second, which is also the width of spectrum you get, in Hz. The receiver's rate is divided by a whole number, so you get this or a little more. 48 000 suits voice and narrow data, 250 000 broadcast FM.")]),
    kind("signal_source", "Signal source", "Source",
        "Makes a test signal of your own so you can try a graph without a station: a tone, a steady level, or a square, triangle or sawtooth wave. It runs at the pace of the receiver, so a receiver must be running. Feed it to filters and probes to see what they do; nothing is transmitted.",
        &[], &[Complex],
        &[
            num("rate_hz", "Rate (Hz)", 48_000.0, 100.0, 2_500_000.0).help(SRC_RATE),
            pick("wave", "Waveform", &["tone", "constant", "square", "triangle", "sawtooth"]).help("The shape. tone: a pure carrier at the frequency, one line in the spectrum; constant: a steady level; square, triangle and sawtooth repeat at the frequency, on I only."),
            num("freq_hz", "Frequency (Hz)", 1_000.0, -1_250_000.0, 1_250_000.0).help("How often the wave repeats, in Hz; for a tone, how far above the centre it sits (negative is below). 1000 is easy to see on a scope."),
            num("amplitude", "Amplitude", 1.0, 0.0, 10.0).help("How big the signal is, its peak, where 1.0 is full scale. 1.0 is typical; lower it to leave room when you add noise."),
        ]),
    kind("noise_source", "Noise source", "Source",
        "Makes random noise, like the hiss of an empty channel, at the receiver's pace. Add it to a test signal (with Add) to see how a demodulator or decoder copes as the signal gets weaker. Nothing is transmitted.",
        &[], &[Complex],
        &[
            num("rate_hz", "Rate (Hz)", 48_000.0, 100.0, 2_500_000.0).help(SRC_RATE),
            pick("dist", "Distribution", &["gaussian", "uniform"]).help("gaussian: natural hiss, as a radio hears it; uniform: values spread evenly between minus and plus the amplitude."),
            num("amplitude", "Amplitude", 0.1, 0.0, 10.0).help("How strong the noise is, where 1.0 is full scale: the RMS level for gaussian, the largest value for uniform. 0.1 is a quiet hiss under a 1.0 signal."),
        ]),
    kind("file_source", "File source", "Source",
        "Plays IQ from a recording instead of the radio, looped, at the file's own rate. Use it to try a graph on a signal you saved earlier; it is paced by the running receiver. Reads SigMF (.sigmf-meta), WAV and raw files (.cu8, .cs16, .cf32 …).",
        &[], &[Complex],
        &[text("path", "File", "").help("The recording's path on disk. For a raw file whose name does not say the rate, add ?rate=… at the end, such as capture.cf32?rate=250000.")]),
    kind("add_noise", "Add noise", "Impairments",
        "Adds random hiss of a set strength to a signal, as a weak station or a noisy band would. Put it after a test source to see how far down a demodulator or decoder still works. Nothing is transmitted.",
        &[Complex], &[Complex],
        &[num("level_db", "Noise level (dBFS)", -20.0, -150.0, 20.0).help("The noise's RMS level in dB, where 0 is as strong as a full-scale carrier. -20 is 20 dB under a 1.0 signal; lower it until the decoder fails.")]),
    kind("freq_offset", "Frequency offset", "Impairments",
        "Moves the signal off frequency, optionally drifting further as time goes on, like a transmitter that is off tune or warming up, or a satellite's Doppler. Use it to test that a receiver's FLL, PLL or Costas loop follows.",
        &[Complex], &[Complex],
        &[
            num("freq_hz", "Offset (Hz)", 0.0, -1_250_000.0, 1_250_000.0).help("How far to move the signal, in Hz (negative is down). 500 is a typical tuning error for narrow data."),
            num("drift_hz_s", "Drift (Hz/s)", 0.0, -1_000_000.0, 1_000_000.0).help("How fast the offset changes, in Hz a second. 0 keeps it still; a few Hz a second is a slowly warming crystal."),
        ]),
    kind("rate_offset", "Sample-rate offset", "Impairments",
        "Reads the signal as a receiver whose sample clock is a little off would: every tone and symbol rate comes out that much higher or lower. Use it to test that symbol sync and clock recovery follow a transmitter whose clock is not exact.",
        &[Complex], &[Complex],
        &[num("ppm", "Clock error (ppm)", 0.0, -100_000.0, 100_000.0).help("How far off the clock is, in parts per million; positive makes the signal faster. Cheap crystals are 20 to 100 ppm off.")]),
    kind("iq_imbalance", "IQ imbalance", "Impairments",
        "Adds the faults of a cheap receiver's mixer: I and Q at different gains, not quite at right angles, and a DC offset. They put a mirror image of each signal on the other side of 0 Hz and a spike at the centre. Use it to test IQ balance and DC block.",
        &[Complex], &[Complex],
        &[
            num("gain_db", "Gain error (dB)", 0.0, -6.0, 6.0).help("How much stronger Q is than I, in dB. 0.5 is a typical cheap receiver."),
            num("phase_deg", "Phase error (°)", 0.0, -45.0, 45.0).help("How far Q is from a right angle to I, in degrees. 2 to 5 is typical."),
            num("dc_i", "DC offset I", 0.0, -1.0, 1.0).help("A constant added to I, where 1.0 is full scale. 0.01 makes a visible spike."),
            num("dc_q", "DC offset Q", 0.0, -1.0, 1.0).help("A constant added to Q, where 1.0 is full scale."),
        ]),
    kind("multipath", "Multipath", "Impairments",
        "Adds echoes: delayed, weaker copies of the signal, as reflections off hills and buildings make. They smear symbols into each other and cut notches in the spectrum. Use it to test an equaliser or an OFDM receiver.",
        &[Complex], &[Complex],
        &[text("taps", "Taps", "1, 0, 0.3").help("The gain of each path, one per sample of delay, commas between them; a gain may be complex (0.2-0.3j) to turn the echo. 1, 0, 0.3 is the signal plus an echo 2 samples late at 0.3.")]),
    kind("shift", "Frequency shift", "Filters",
        "Slides the whole spectrum so a signal at the offset ends up at the centre (0 Hz). Use it when the signal you want is not where you tuned. It usually follows Receiver IQ, and a low-pass after it keeps only that signal.",
        &[Complex], &[Complex],
        &[num("freq_hz", "Offset (Hz)", 0.0, -1_250_000.0, 1_250_000.0).help(SHIFT_HZ)]),
    kind("low_pass", "Low-pass", "Filters",
        "Keeps what is near the centre and removes everything further out than the cutoff, on both sides. Use it to cut one channel out of a wider signal, dropping neighbours and noise before you demodulate. It usually sits right after Receiver IQ or a frequency shift.",
        &[Complex], &[Complex],
        &[num("cutoff_hz", "Cutoff (Hz)", 5_000.0, 10.0, 1_250_000.0).help(CUTOFF), num("taps", "Taps", 65.0, 9.0, 1023.0).help(TAPS)]),
    kind("high_pass", "High-pass", "Filters",
        "Removes what is near the centre (within the cutoff on both sides) and keeps the rest. Use it to get rid of a strong carrier or the DC spike at 0 Hz while keeping signals further out. It works on complex IQ, after Receiver IQ or a shift.",
        &[Complex], &[Complex],
        &[num("cutoff_hz", "Cutoff (Hz)", 1_000.0, 10.0, 1_250_000.0).help("Everything closer to the centre than this, in Hz, is removed: 1000 removes ±1 kHz around 0 Hz."), num("taps", "Taps", 65.0, 9.0, 1023.0).help(TAPS)]),
    kind("band_pass", "Band-pass", "Filters",
        "Keeps only the frequencies between low and high and removes the rest. Both edges may be on one side of the centre, which keeps one sideband for SSB (300 to 3000 Hz for USB). It goes after Receiver IQ or a shift and before the demodulator.",
        &[Complex], &[Complex],
        &[
            num("low_hz", "Low (Hz)", 300.0, -1_250_000.0, 1_250_000.0).help("The lower edge of what to keep, in Hz from the centre (negative is below). 300 for upper sideband voice, -3000 for lower sideband."),
            num("high_hz", "High (Hz)", 3_000.0, -1_250_000.0, 1_250_000.0).help("The upper edge of what to keep, in Hz from the centre. 3000 for upper sideband voice, -300 for lower sideband."),
            num("taps", "Taps", 65.0, 9.0, 1023.0).help(TAPS),
        ]),
    kind("band_reject", "Band-reject", "Filters",
        "Removes the frequencies between low and high and keeps everything else, like a notch. Use it to cut out one interfering signal or carrier inside your band. It works on complex IQ, before the demodulator.",
        &[Complex], &[Complex],
        &[
            num("low_hz", "Low (Hz)", -1_000.0, -1_250_000.0, 1_250_000.0).help("The lower edge of the part to remove, in Hz from the centre. -1000 with high at 1000 notches out ±1 kHz."),
            num("high_hz", "High (Hz)", 1_000.0, -1_250_000.0, 1_250_000.0).help("The upper edge of the part to remove, in Hz from the centre."),
            num("taps", "Taps", 65.0, 9.0, 1023.0).help(TAPS),
        ]),
    kind("xlating_fir", "Frequency-translating FIR", "Filters",
        "Shift, low-pass and a lower rate in one block: picks one narrow channel out of a wide signal. Use it near the start when the receiver is wide and the wanted signal is off-centre; everything after it then runs at the lower rate.",
        &[Complex], &[Complex],
        &[
            num("freq_hz", "Offset (Hz)", 0.0, -1_250_000.0, 1_250_000.0).help(SHIFT_HZ),
            num("cutoff_hz", "Cutoff (Hz)", 5_000.0, 10.0, 1_250_000.0).help(CUTOFF),
            num("factor", "Decimation", 1.0, 1.0, 1_000.0).help(FACTOR),
            num("taps", "Taps", 65.0, 9.0, 1023.0).help(TAPS),
        ]),
    kind("interp_fir", "Interpolating FIR", "Filters",
        "Raises the sample rate by a whole factor: it puts zeros between the samples, then smooths them with a low-pass. Use it when a later block needs a higher rate, such as more samples a symbol. The signal itself stays the same.",
        &[Complex], &[Complex],
        &[num("factor", "Factor", 2.0, 1.0, 64.0).help("How many times to multiply the rate: 2 turns 24 kHz into 48 kHz."), num("taps", "Taps", 65.0, 9.0, 1023.0).help(TAPS)]),
    kind("iir", "IIR filter", "Filters",
        "A filter you describe by its coefficients, feed-forward b and feedback a, for when you know the exact filter you want. It works on real samples, such as audio after a demodulator. The default is a gentle low-pass.",
        &[Real], &[Real],
        &[
            text("b", "Feed-forward b", "0.1").help("The feed-forward coefficients, the one for the newest sample first, commas between them. 0.1 with a = 1, -0.9 is a smooth low-pass."),
            text("a", "Feedback a", "1, -0.9").help("The feedback coefficients, starting with a0 (not 0), commas between them. Output = (sum of b times inputs minus the rest of a times past outputs) / a0."),
        ]),
    kind("single_pole_iir", "Single-pole IIR", "Filters",
        "The simplest smoothing filter: each output moves a fraction α of the way towards the new input. Use it to steady a jumpy level, such as a magnitude or power reading, before Threshold or a probe.",
        &[Real], &[Real],
        &[num("alpha", "α", 0.1, 0.0001, 1.0).help("How fast it follows, from 0 to 1: 1 passes everything unchanged, 0.01 smooths a lot. 0.1 is a good start.")]),
    kind("decimate", "Decimate", "Filters",
        "Lowers the sample rate by a whole factor, with a low-pass first so nothing folds over. Use it when the signal is narrow but the rate is high, to make the rest of the graph lighter. It usually follows the filter or shift that picked the channel.",
        &[Complex], &[Complex],
        &[num("factor", "Factor", 2.0, 1.0, 100.0).help("Keep one sample in this many: 4 turns 192 kHz into 48 kHz.")]),
    kind("resample", "Resample", "Filters",
        "Changes the rate of real samples (audio or a level) to any rate, not only whole factors. Use it to give a block the rate it expects, such as 4160 for NOAA APT, or to bring audio to a standard rate.",
        &[Real], &[Real],
        &[num("rate_hz", "Rate (Hz)", 48_000.0, 100.0, 1_000_000.0).help("The new rate, in samples a second (Hz). 48 000 for audio, 4160 before NOAA APT.")]),
    kind("fft_low_pass", "FFT low-pass", "Filters",
        "A low-pass like Low-pass, but done with FFTs, so very long and very sharp filters stay cheap. Use it when you need thousands of taps, such as a narrow channel out of a wide signal.",
        &[Complex], &[Complex],
        &[num("cutoff_hz", "Cutoff (Hz)", 5_000.0, 10.0, 1_250_000.0).help(CUTOFF), num("taps", "Taps", 1023.0, 9.0, 16_383.0).help(FFT_TAPS)]),
    kind("fft_xlating", "Frequency-translating FFT filter", "Filters",
        "Shift, low-pass and a lower rate in one block, like the frequency-translating FIR but with FFTs, so a long, sharp filter costs little. Use it to pull a narrow channel out of a very wide signal near the start of a graph.",
        &[Complex], &[Complex],
        &[
            num("freq_hz", "Offset (Hz)", 0.0, -1_250_000.0, 1_250_000.0).help(SHIFT_HZ),
            num("cutoff_hz", "Cutoff (Hz)", 5_000.0, 10.0, 1_250_000.0).help(CUTOFF),
            num("factor", "Decimation", 1.0, 1.0, 1_000.0).help(FACTOR),
            num("taps", "Taps", 1023.0, 9.0, 16_383.0).help(FFT_TAPS),
        ]),
    kind("channelizer", "Polyphase channelizer", "Filters",
        "Splits a wide signal into N equal channels side by side, all at once, each at 1/N of the rate. Output 1 is the centre channel, output k sits (k − 1) channel widths above it, and the upper half of the outputs are the channels below the centre. Use it to watch or decode several channels from one receiver.",
        &[Complex], &[Complex],
        &[
            num("channels", "Channels (N)", 4.0, 2.0, 32.0).help("How many channels; each is the input rate divided by this wide. 4 to 8 is typical."),
            num("taps", "Taps per channel", 16.0, 2.0, 64.0).help("The filter length for each channel: more keeps neighbouring channels apart better. 16 is a good start."),
        ]),
    kind("rrc", "RRC filter", "Filters",
        "The root-raised-cosine filter that matches how PSK and QAM transmitters shape their pulses: it removes noise and lets the symbols be read cleanly. Put it after the carrier is near 0 Hz (after FLL band-edge) and before Symbol sync.",
        &[Complex], &[Complex],
        &[num("baud", "Baud", 2_400.0, 1.0, 1_000_000.0).help(BAUD), num("rolloff", "Roll-off", 0.35, 0.05, 1.0).help(ROLLOFF)]),
    kind("iq_balance", "IQ balance", "Filters",
        "Fixes two faults of cheap receivers: the spike at the centre (DC offset) and faint mirror images of signals on the other side. Put it straight after Receiver IQ when you see them.",
        &[Complex], &[Complex],
        &[num("tau_ms", "Averaging (ms)", 200.0, 1.0, 10_000.0).help("How long it averages to measure the faults, in milliseconds: longer is steadier but slower to adapt. 200 is typical.")]),
    kind("hilbert", "Hilbert", "Filters",
        "Turns a real signal (such as audio) into a complex one with only positive frequencies, so a tone at +f is no longer mirrored at −f. Use it to feed complex-only blocks, such as a shift, from audio.",
        &[Real], &[Complex],
        &[num("taps", "Taps", 65.0, 3.0, 1023.0).help("The filter's length: more taps work better down to low frequencies. 65 is typical.")]),
    kind("dc_block", "DC block", "Filters",
        "Removes the steady offset from a real signal and leaves what changes. Use it after FM demod when the signal is a little off-frequency, or after AM demod to drop the carrier's level; audio or a slicer follows.",
        &[Real], &[Real],
        &[num("cutoff_hz", "Cutoff (Hz)", 30.0, 0.1, 1_000.0).help("Changes slower than this, in Hz, are removed. 30 suits audio; lower it for slow data.")]),
    kind("deemphasis", "De-emphasis", "Filters",
        "Undoes the treble boost that FM transmitters add, so the audio sounds natural and the hiss is lower. Put it after FM demod and before Audio out.",
        &[Real], &[Real],
        &[num("tau_us", "Time constant (µs)", 50.0, 1.0, 2_000.0).help("The time constant, in microseconds: 50 in Europe and most of the world, 75 in the Americas.")]),
    kind("fir_design", "Filter designer", "Filters",
        "Designs a filter from what you want (type, edges, ripple, attenuation) and runs it on complex IQ. Use it when the exact numbers matter; while the graph runs, its taps and response show below the parameters. Taps 0 takes the fewest that meet the spec.",
        &[Complex], &[Complex],
        &[
            pick("band", "Type", &["low-pass", "high-pass", "band-pass", "band-reject"]).help("low-pass keeps the centre, high-pass removes it, band-pass keeps what is between the two edges, band-reject removes it."),
            pick("method", "Method", &["equiripple", "kaiser", "hamming", "hann", "blackman"]).help("equiripple (Parks–McClellan) meets the spec with the fewest taps; kaiser, hamming, hann and blackman are windowed designs, simpler and smoother."),
            num("f1_hz", "Cutoff or low edge (Hz)", 5_000.0, 0.0, 1_250_000.0).help("The cutoff for low- and high-pass, or the lower edge for the band types, in Hz. 5000 suits voice."),
            num("f2_hz", "High edge (Hz)", 10_000.0, 0.0, 1_250_000.0).help("The upper edge, in Hz; only band-pass and band-reject use it."),
            num("transition_hz", "Transition width (Hz)", 1_000.0, 1.0, 1_250_000.0).help("How wide the slope from kept to removed may be, in Hz; narrower needs more taps. 1000 is typical."),
            num("ripple_db", "Passband ripple (dB)", 0.5, 0.01, 10.0).help("How much the level may wobble in the kept part, in dB; smaller needs more taps. 0.5 is typical."),
            num("atten_db", "Stopband attenuation (dB)", 60.0, 10.0, 150.0).help("How far down the removed part must be, in dB. 60 is typical, 80 or more next to strong signals."),
            num("taps", "Taps (0 = fewest)", 0.0, 0.0, 4_095.0).help("The filter's length: 0 takes the fewest that meet the spec, a number forces that length."),
        ]),
    kind("wavelet_denoise", "Wavelet denoise", "Filters",
        "Removes noise from a real signal while keeping its edges sharp, where a low-pass would round them off: it splits each block into wavelets and shrinks the small ones, which are mostly noise. Use it on a noisy level, envelope or slow data before a slicer or Threshold.",
        &[Real], &[Real],
        &[
            pick("wavelet", "Wavelet", &["haar", "db2", "db4"]).help("The wavelet's shape: haar is a square step, best for on/off levels; db2 (Daubechies, 4 taps) and db4 (8 taps) are smoother, for smooth signals."),
            num("levels", "Levels", 4.0, 1.0, 10.0).help("How many times to split; more removes slower noise too. 4 is a good start."),
            num("size", "Block (samples)", 1_024.0, 64.0, 65_536.0).help("Samples treated together (a power of two); the output comes this much later. 1024 is typical."),
            num("threshold", "Threshold", 1.0, 0.0, 10.0).help("How hard to shrink, times the usual threshold worked out from the noise: 1 is the textbook amount, less keeps more detail, 0 passes the signal unchanged."),
        ]),
    kind("am_demod", "AM demod", "Demod",
        "Turns an AM signal into audio by following the size (envelope) of the IQ, divided by the carrier's level so the volume stays even. Put a low-pass (about 5 kHz) before it to pick the station and Audio out after it.",
        &[Complex], &[Real], &[]),
    kind("fm_demod", "FM demod", "Demod",
        "Turns an FM signal into audio or data by measuring how fast its phase turns. Put a low-pass before it to pick the channel; after it come audio blocks (De-emphasis, Audio out) or data blocks (AFSK tones, Clock recovery).",
        &[Complex], &[Real],
        &[num("deviation_hz", "Deviation (Hz)", 5_000.0, 10.0, 200_000.0).help("How far the transmitter swings, in Hz; a swing this big reads 1.0 at the output. 5000 for narrow FM voice, 2500 for narrower channels, 75 000 for broadcast FM.")]),
    kind("agc", "AGC", "Demod",
        "Automatic gain control: keeps a real signal near a steady level, so quiet and loud stations come out alike. Put it after a demodulator, before Audio out or a slicer.",
        &[Real], &[Real],
        &[
            num("attack_ms", "Attack (ms)", 2.0, 0.0, 1_000.0).help("How fast it turns down when the signal gets louder, in milliseconds. 2 is quick, 0 instant."),
            num("decay_ms", "Decay (ms)", 300.0, 1.0, 10_000.0).help("How fast it turns back up when the signal gets quieter, in milliseconds. 300 suits speech."),
            num("target", "Target", 0.5, 0.01, 1.0).help("The level it aims for, where 1.0 is full scale. 0.5 leaves headroom."),
        ]),
    kind("complex_agc", "Complex AGC", "Demod",
        "Keeps the size of complex IQ samples steady, so later blocks see one level whether the signal is strong or weak. Use it before FLL band-edge, a Costas loop or a Constellation probe.",
        &[Complex], &[Complex],
        &[
            num("attack_ms", "Attack (ms)", 2.0, 0.01, 1_000.0).help("How fast it turns down when the signal grows, in milliseconds. 2 is typical."),
            num("decay_ms", "Decay (ms)", 50.0, 0.1, 10_000.0).help("How fast it turns up when the signal shrinks, in milliseconds. 50 is typical."),
            num("reference", "Reference", 1.0, 0.01, 10.0).help("The size it aims for. 1.0 puts PSK points on the unit circle."),
        ]),
    kind("psk_demod", "PSK demod", "Demod",
        "A whole QPSK or OQPSK receiver in one block: matched filter (roll-off 0.6), AGC, symbol timing and carrier lock. Give it the signal centred on 0 Hz, as for the Meteor weather satellites. Out come soft bits I, Q, I, Q … for Viterbi.",
        &[Complex], &[Real],
        &[
            num("baud", "Baud", 72_000.0, 1.0, 1_000_000.0).help("Symbols a second of the signal, in baud. 72 000 for Meteor LRPT."),
            pick("mode", "Mode", &["qpsk", "oqpsk"]).help("qpsk: I and Q change together; oqpsk (offset QPSK): Q changes half a symbol after I. Pick what the signal uses."),
        ]),
    kind("fsk_demod", "FSK demod", "Demod",
        "A whole 2-FSK receiver in one block: frequency discriminator, adaptive threshold and bit clock. Give it the signal centred between its two tones; out come bits at the baud rate, 1 for the higher tone, for NRZI, HDLC or Pack bits.",
        &[Complex], &[Bytes],
        &[
            num("baud", "Baud", 9_600.0, 1.0, 1_000_000.0).help("Bits a second of the signal. 9600 for fast packet radio, 1200 for slow links."),
            num("deviation_hz", "Deviation (Hz)", 4_800.0, 10.0, 500_000.0).help("How far each tone sits from the centre, in Hz: half the distance between them. 4800 is a start at 9600 baud."),
        ]),
    kind("pll", "PLL carrier tracking", "Demod",
        "Locks onto a steady carrier and moves it to exactly 0 Hz, following it as it drifts. Use it for AM with a carrier or to measure a beacon's drift; the second output is the carrier's frequency in Hz, for a Number or Scope probe.",
        &[Complex], &[Complex, Real],
        &[
            num("loop_hz", "Loop bandwidth (Hz)", 50.0, 0.1, 10_000.0).help("How quickly it follows, in Hz: wider locks faster and follows faster drift, narrower ignores more noise. 50 is typical."),
            num("max_hz", "Largest offset (Hz)", 1_000.0, 1.0, 1_250_000.0).help("How far from 0 Hz it looks for the carrier, in Hz. 1000 is typical."),
        ]),
    kind("ff_agc", "Feed-forward AGC", "Demod",
        "Gain control that looks ahead: each sample is scaled by the loudest one in the next N, so a sudden burst never overshoots. Use it for bursty signals such as packets; it delays the signal by N − 1 samples.",
        &[Complex], &[Complex],
        &[
            num("samples", "N", 100.0, 1.0, 100_000.0).help("How many samples it looks ahead: about one symbol or a little more. 100 is a start."),
            num("reference", "Reference", 1.0, 0.01, 10.0).help("The size the loudest sample is scaled to. 1.0 is typical."),
        ]),
    kind("cpm_demod", "CPM demod (GMSK, MSK)", "Demod",
        "Demodulates continuous-phase FSK such as GMSK and MSK (used by AIS and many satellites): discriminator, symbol averaging and timing in one. One value per symbol comes out, near ±1 (and ±3 … with more levels), for a slicer or Viterbi.",
        &[Complex], &[Real],
        &[
            num("baud", "Baud", 9_600.0, 1.0, 1_000_000.0).help("Symbols a second, in baud. 9600 for AIS."),
            num("index", "Modulation index", 0.5, 0.01, 4.0).help("How far the phase turns a symbol: twice the deviation divided by the baud. 0.5 for GMSK and MSK."),
            pick("levels", "Levels", &["2", "4", "8"]).help("How many frequencies the signal uses: 2 for GMSK and MSK, 4 or 8 for multi-level FSK."),
            num("loop_bw", "Loop bandwidth", 0.01, 0.0005, 0.2).help("How quickly the symbol timing adapts (no unit): larger locks faster but jitters more. 0.01 is typical."),
        ]),
    kind("cpm_coherent", "CPM demod, coherent (trellis)", "Demod",
        "The most sensitive CPM demodulator: it follows every path the carrier's phase can take and keeps the likeliest (Viterbi on a trellis). It needs a whole number of samples a symbol, the carrier near 0 Hz and the symbol clock lined up; slower than CPM demod but better in noise. One value per symbol out, at ±1, ±3 …, Traceback symbols late.",
        &[Complex], &[Real],
        &[
            num("baud", "Baud", 1_200.0, 1.0, 1_000_000.0).help("Symbols a second, in baud; the input rate must be a whole multiple of it."),
            num("index", "Modulation index (k/p)", 0.5, 0.0625, 4.0).help("How far the phase turns a symbol, as a fraction such as 1/2. 0.5 for GMSK and MSK."),
            pick("levels", "Levels", &["2", "4", "8"]).help("How many frequencies the signal uses: 2, 4 or 8."),
            pick("pulse", "Pulse", &["gaussian", "rectangular", "raised cosine"]).help("How each frequency change is shaped: gaussian for GMSK, rectangular for plain CPFSK and MSK, raised cosine for smoother links."),
            num("length", "Pulse length (symbols)", 3.0, 1.0, 4.0).help("How many symbols each pulse spreads over: 1 for MSK, 3 for GMSK with BT 0.3."),
            num("bt", "Gaussian BT", 0.3, 0.1, 2.0).help("The Gaussian pulse's bandwidth-time product, for gaussian pulses only: lower is narrower and smears more. 0.3 to 0.5 are common."),
            num("depth", "Traceback (symbols)", 32.0, 4.0, 1_024.0).help("How many symbols it waits before deciding: longer is surer but later. 32 is typical."),
            num("offset", "Offset (samples)", 0.0, 0.0, 64.0).help("Samples skipped at the start so the symbol clock lines up. Try 0 up to one symbol's worth."),
        ]),
    kind("ofdm_rx", "OFDM receiver", "Demod",
        "Reads an OFDM signal (many carriers side by side, as Wi-Fi, DAB and DVB-T use): finds where each symbol starts from its cyclic prefix, corrects a small frequency offset, takes one FFT a symbol and equalises the carriers by the pilots. Out come the data carriers' symbols, lowest carrier first, and each one's nearest constellation point.",
        &[Complex], &[Complex, Bytes],
        &[
            num("fft_size", "FFT size", 64.0, 16.0, 8_192.0).help("Samples in one symbol without its prefix, which is also the number of carrier slots. 64 for Wi-Fi; it must match the signal."),
            num("cp_len", "Cyclic prefix (samples)", 16.0, 1.0, 8_192.0).help("Samples of the symbol's end repeated in front of it. 16 for Wi-Fi (a quarter of 64)."),
            text("carriers", "Carriers", "-26..-1, 1..26").help("The carriers in use, numbered from the centre (0) up and down, as single numbers or ranges a..b with commas between them. -26..-1, 1..26 is Wi-Fi's."),
            text("pilots", "Pilots", "-21, -7, 7, 21").help("The carriers among them that carry a known 1, to measure the channel; the rest carry data. Leave empty for none (then nothing is equalised)."),
            Param { default: 1.0, ..pick("type", "Constellation", &["bpsk", "qpsk", "8psk", "16qam"]) }.help("What each data carrier carries: bpsk, qpsk, 8psk or 16qam, as the Constellation decoder reads them."),
        ]),
    kind("squelch", "Squelch", "Demod",
        "Lets the signal through only while it is strong enough, silence otherwise. Use it to mute the hiss between transmissions or to cut bursts out of the noise; it tags each burst's start (\"burst\") and end (\"burst_end\") for blocks such as Burst to PDU. Put it after the channel filter.",
        &[Complex], &[Complex],
        &[num("threshold_db", "Threshold (dBFS)", -60.0, -140.0, 0.0).help("The power that opens it, in dBFS (0 is full scale). Set it a few dB above the noise floor; -60 is a start.")]),
    kind("ctcss_squelch", "CTCSS squelch", "Demod",
        "Passes audio only while the right sub-audible tone (CTCSS, 67 to 254 Hz) is there, so on a shared channel you hear only one group. Put it after FM demod, before Audio out; it opens within about half a second.",
        &[Real], &[Real],
        &[num("tone_hz", "Tone (Hz)", 0.0, 0.0, 260.0).help("The tone to listen for, in Hz, such as 88.5 or 123. 0 opens on any of the 50 standard tones.")]),
    kind("afsk_demod", "AFSK tones", "Demod",
        "Measures which of two audio tones, mark or space, is stronger over each bit, as 1200 baud packet radio sends them. Give it FM demod's audio; it gives a level above 0 for mark and below 0 for space, for Clock recovery and a slicer.",
        &[Real], &[Real],
        &[
            num("mark_hz", "Mark (Hz)", 1_200.0, 10.0, 20_000.0).help("The mark tone, in Hz. 1200 for APRS and other Bell 202 packet radio."),
            num("space_hz", "Space (Hz)", 2_200.0, 10.0, 20_000.0).help("The space tone, in Hz. 2200 for APRS and other Bell 202 packet radio."),
            num("baud", "Baud", 1_200.0, 1.0, 100_000.0).help("Bits a second. 1200 for APRS."),
        ]),
    kind("fll", "FLL band-edge", "Sync",
        "Pulls a PSK signal's centre to 0 Hz when it is a little off, by balancing the energy at its two band edges. Put a Complex AGC before it and the RRC filter after it.",
        &[Complex], &[Complex],
        &[
            num("baud", "Baud", 2_400.0, 1.0, 1_000_000.0).help(BAUD),
            num("rolloff", "Roll-off", 0.35, 0.05, 1.0).help(ROLLOFF),
            num("taps", "Taps", 45.0, 5.0, 511.0).help("The length of its band-edge filters. 45 is typical."),
            num("loop_bw", "Loop bandwidth", 0.004, 0.0001, 0.1).help("How quickly it follows the offset (no unit, a fraction per sample): larger pulls in faster but wobbles more. 0.004 is typical."),
        ]),
    kind("symbol_sync", "Symbol sync", "Sync",
        "Finds the middle of each symbol and gives one sample per symbol, taken there. Put it after the RRC filter; a Costas loop and a slicer usually follow.",
        &[Complex], &[Complex],
        &[
            num("baud", "Baud", 2_400.0, 1.0, 1_000_000.0).help(BAUD),
            pick("ted", "Detector", &["gardner", "mueller-muller"]).help("How it measures timing: gardner works whatever the carrier is doing; mueller-muller is a little better but needs the carrier locked first."),
            num("loop_bw", "Loop bandwidth", 0.01, 0.0005, 0.2).help("How quickly the timing adapts (no unit): larger locks faster but jitters more. 0.01 is typical."),
        ]),
    kind("pfb_sync", "Polyphase clock sync", "Sync",
        "Matched RRC filter and symbol timing in one, using a bank of filters shifted by fractions of a sample. It gives one sample per symbol at the pulse peaks, instead of RRC plus Symbol sync; put an AGC before it and a Costas loop after it.",
        &[Complex], &[Complex],
        &[
            num("baud", "Baud", 2_400.0, 1.0, 1_000_000.0).help(BAUD),
            num("rolloff", "Roll-off", 0.35, 0.05, 1.0).help(ROLLOFF),
            num("arms", "Sub-filters", 32.0, 2.0, 256.0).help("How many shifted filters: more gives finer timing. 32 is typical."),
            num("loop_bw", "Loop bandwidth", 0.03, 0.0005, 0.2).help("How quickly the timing adapts (no unit): larger locks faster but jitters more. 0.03 is typical."),
        ]),
    kind("costas", "Costas loop", "Sync",
        "Locks onto the carrier of PSK symbols and stops them spinning, so the constellation stands still: BPSK on the I axis, QPSK on the diagonals. Put it after Symbol sync or Polyphase clock sync; a PSK slicer or Constellation decoder follows.",
        &[Complex], &[Complex],
        &[
            pick("order", "Type", &["bpsk", "qpsk", "8psk"]).help(PSK_TYPE),
            num("loop_bw", "Loop bandwidth", 0.0628, 0.001, 0.5).help("How quickly it follows the carrier (no unit, per symbol): larger pulls in a bigger offset but is noisier. 0.0628 is typical."),
        ]),
    kind("cma", "CMA equaliser", "Sync",
        "A blind equaliser: an adaptive filter that undoes echoes and filter tilt on PSK or FSK by pulling every symbol to the same size. Give it 1 or 2 samples a symbol (after Symbol sync, or at twice the baud) and put a Costas loop after it.",
        &[Complex], &[Complex],
        &[
            num("taps", "Taps", 11.0, 1.0, 127.0).help("How long an echo it can undo, in input samples. 11 is typical."),
            num("mu", "Step size (μ)", 0.005, 0.0, 0.5).help("How fast it adapts; too large and it goes unstable, 0 freezes it. 0.005 is typical."),
            num("modulus", "Modulus", 1.0, 0.01, 10.0).help("The size it pulls each symbol to. 1.0 with an AGC before it."),
            num("sps", "Samples per symbol", 1.0, 1.0, 8.0).help("Samples a symbol coming in: 1 after Symbol sync, 2 at twice the baud. One symbol comes out for this many in."),
        ]),
    kind("baud_estimator", "Baud estimator", "Inspect",
        "Guesses the symbol rate of an unknown digital signal, once every N samples (0 when it finds none). Feed it the signal's IQ and wire it to a Number probe, then use that baud in the sync blocks.",
        &[Complex], &[Real],
        &[
            pick("method", "Method", &["fac", "nonlinear"]).help("fac looks for where the signal stops looking like itself, best for square pulses; nonlinear looks for a line at the symbol rate in how fast the signal changes, best for shaped (RRC) pulses."),
            num("size", "N (samples)", 65_536.0, 1_024.0, 1_048_576.0).help("Samples per estimate: more is steadier but slower. 65 536 is typical."),
        ]),
    kind("power", "x², x⁴, x⁸", "Inspect",
        "Raises each sample to the 2nd, 4th or 8th power (keeping its size), which wipes out PSK's data and leaves a plain carrier line at 2, 4 or 8 times its offset. Wire it to a Spectrum probe to find the exact frequency of a BPSK, QPSK or 8PSK signal.",
        &[Complex], &[Complex],
        &[pick("power", "Power", &["x²", "x⁴", "x⁸"]).help("x² for BPSK, x⁴ for QPSK, x⁸ for 8PSK; the line appears at that multiple of the carrier's offset.")]),
    kind("cyclo", "Cyclostationary", "Inspect",
        "Multiplies the signal by a delayed, mirrored copy of itself; the result's spectrum has lines at the symbol rate and its multiples, wherever the carrier is. Wire it to a Spectrum probe to read off the baud of an unknown signal.",
        &[Complex], &[Complex],
        &[num("lag", "Lag (samples)", 1.0, 1.0, 64.0).help("The delay, in samples. 1 works for most signals; try 2 or more at many samples a symbol.")]),
    kind("drift", "Drift inspector", "Inspect",
        "Measures the carrier's offset from 0 Hz, in Hz, once every N samples, from the line that x, x², x⁴ or x⁸ makes (0 when there is no line). Wire it to a Scope or Number probe to watch a satellite's Doppler or a drifting transmitter.",
        &[Complex], &[Real],
        &[
            pick("power", "Power", &["x", "x²", "x⁴", "x⁸"]).help("x for a plain carrier, x² for BPSK, x⁴ for QPSK, x⁸ for 8PSK."),
            num("size", "N (samples)", 65_536.0, 1_024.0, 1_048_576.0).help("Samples per measurement: more gives finer steps but fewer updates. 65 536 is typical."),
        ]),
    kind("power_meter", "Power inspector", "Inspect",
        "Measures the mean power, in dBFS, once every N samples. Wire it to a Scope or Number probe to watch fades, bursts and the noise floor over time.",
        &[Complex], &[Real],
        &[num("size", "N (samples)", 4_096.0, 16.0, 1_048_576.0).help("Samples averaged for each reading. 4096 is typical; more for a steadier value.")]),
    kind("complex_to", "Complex to real", "Math",
        "Takes one number out of each complex sample: its size, angle, I part, Q part or power. Use it to feed real-only blocks and probes, such as the magnitude of an on/off signal (ISM, ADS-B).",
        &[Complex], &[Real],
        &[pick("part", "Part", &["magnitude", "phase", "real", "imaginary", "power"]).help("magnitude: the size (envelope); phase: the angle, in radians; real: I; imaginary: Q; power: the size squared.")]),
    kind("math", "Math", "Math",
        "Simple arithmetic on each real sample: times a value, plus a value, or the absolute value. Use it to scale a level, flip its sign or move it up or down before a slicer, Threshold or probe.",
        &[Real], &[Real],
        &[
            pick("op", "Operation", &["multiply", "add", "absolute"]).help("multiply: each sample times the value; add: each sample plus the value; absolute: drops the sign (the value is not used)."),
            num("value", "Value", 1.0, -1e6, 1e6).help("The number to multiply by or add: 1 changes nothing when multiplying, -1 flips the sign."),
        ]),
    kind("script", "Script (samples)", "Math",
        "Your own processing as a short Rhai function: x is this run's samples (a list of numbers), rate their rate and state a map kept between runs; the last value is the output list. Use it to try an idea without a new block. Sandboxed: no files or network, and stopped at the time limit.",
        &[Real], &[Real],
        &[
            text("code", "Script", "x.map(|v| v * 0.5)").help("The Rhai script; its last value must be a list of numbers. x.map(|v| v * v) squares each sample."),
            num("time_ms", "Time limit per run (ms)", 50.0, 1.0, 10_000.0).help(SCRIPT_TIME),
        ]),
    kind("moving_average", "Moving average", "Math",
        "The mean of the last N samples, which smooths a noisy real signal. Use it on a level or a demodulator's output before a threshold, a slicer or a probe; for data, about one symbol long.",
        &[Real], &[Real],
        &[num("length", "Length", 8.0, 1.0, 4_096.0).help("How many samples to average: more smooths more but blurs fast changes. 8 is a start.")]),
    kind("add", "Add", "Math",
        "Adds two complex signals sample by sample, such as a test signal and noise to see how a decoder copes. Both inputs must run at the same rate.",
        &[Complex, Complex], &[Complex], &[]),
    kind("multiply", "Multiply", "Math",
        "Multiplies two complex signals sample by sample; with a tone as the second input it is a mixer that shifts the first. Both inputs must run at the same rate.",
        &[Complex, Complex], &[Complex], &[]),
    kind("conjugate", "Conjugate", "Math",
        "Flips the sign of Q in each sample, which mirrors the spectrum: what was above the centre is now below. Use it when a signal is upside down, such as LSB to be read as USB.",
        &[Complex], &[Complex], &[]),
    kind("float_to_complex", "Real to complex", "Math",
        "Joins two real signals into one complex signal: the first input becomes I, the second Q. Use it after handling I and Q apart, or to feed real samples to complex-only blocks.",
        &[Real, Real], &[Complex], &[]),
    kind("integrate", "Integrate", "Math",
        "Adds up each group of N samples and gives one sum per group, so the rate drops N times. Use it to collect a symbol's energy, or as a simple averager before a probe.",
        &[Complex], &[Complex],
        &[num("length", "N", 8.0, 1.0, 65_536.0).help("How many samples go into each sum; the rate is divided by this. 8 is a start.")]),
    kind("threshold", "Threshold", "Math",
        "Turns a real signal into on and off: 1 once it rises above high, 0 once it falls below low, holding in between so noise near one level does not chatter. Use it on a smoothed magnitude of an on/off signal, before ISM OOK.",
        &[Real], &[Real],
        &[
            num("low", "Low", 0.25, -1e6, 1e6).help("Below this the output turns to 0. Keep it under high."),
            num("high", "High", 0.75, -1e6, 1e6).help("Above this the output turns to 1. The gap down to low stops chatter."),
        ]),
    kind("fft", "FFT", "Math",
        "Turns each group of N samples into its N-point spectrum, 0 Hz in the middle. Use it when you want to process frequencies yourself; to just look, the Spectrum probe already does this.",
        &[Complex], &[Complex],
        &[
            num("size", "Size", 1_024.0, 2.0, 65_536.0).help("Samples per spectrum, which is also the number of frequency bins. 1024 is typical; more gives finer detail."),
            pick("window", "Window", &["hann", "none"]).help("hann tapers each group's ends so a strong signal does not smear across the spectrum; none uses the samples as they are."),
        ]),
    kind("goertzel", "Goertzel", "Math",
        "Measures the strength of one frequency over each group of N samples, much cheaper than a whole FFT; a sine of amplitude A gives A². Use it to detect a tone (DTMF, a pilot, a beacon) in audio; one value per N samples.",
        &[Real], &[Real],
        &[
            num("freq_hz", "Frequency (Hz)", 1_000.0, 0.0, 1_250_000.0).help("The frequency to measure, in Hz. 1000 for a 1 kHz tone."),
            num("length", "N", 480.0, 2.0, 1_000_000.0).help("Samples per measurement: more is more selective but slower. 480 is 10 ms at 48 kHz."),
        ]),
    kind("delay", "Delay", "Stream",
        "Holds the signal back by N samples. Use it to line up two paths that took different times before they meet at Add, Multiply or another two-input block.",
        &[Complex], &[Complex],
        &[num("samples", "Samples", 1.0, 0.0, 1_000_000.0).help("How many samples to delay. At 48 kHz, 48 is one millisecond.")]),
    kind("skip_head", "Skip head", "Stream",
        "Drops the first N samples and passes the rest. Use it to skip a start-up transient or to line up a recording.",
        &[Complex], &[Complex],
        &[num("samples", "Samples", 1_000.0, 0.0, 1e12).help(SAMPLES)]),
    kind("head", "Head", "Stream",
        "Passes the first N samples, then nothing. Use it to take a fixed piece of a signal, such as one second into a File sink.",
        &[Complex], &[Complex],
        &[num("samples", "Samples", 48_000.0, 0.0, 1e12).help(SAMPLES)]),
    kind("keep_1_in_n", "Keep 1 in N", "Stream",
        "Keeps one sample in N and drops the rest, with no filter, so the rate drops N times. Use it when the samples you keep are already the right ones; otherwise use Decimate, which filters first.",
        &[Complex], &[Complex],
        &[num("n", "N", 2.0, 1.0, 100_000.0).help("Keep one sample in this many; the rate is divided by it.")]),
    kind("interleave", "Interleave", "Stream",
        "Takes one sample from each input in turn (first, second, first …) into one stream at twice the rate. Use it to put soft bits I and Q back into one stream for Viterbi.",
        &[Real, Real], &[Real], &[]),
    kind("deinterleave", "Deinterleave", "Stream",
        "Sends samples to the two outputs in turn, each at half the rate, such as soft bits I, Q, I, Q … to I and Q. The opposite of Interleave.",
        &[Real], &[Real, Real], &[]),
    kind("selector", "Selector", "Stream",
        "Passes one of its two inputs and ignores the other. Use it with a variable to switch between two versions of a signal while the graph runs, such as filtered or not.",
        &[Complex, Complex], &[Complex],
        &[pick("input", "Input", &["first", "second"]).help("Which input to pass: the first (top) or the second.")]),
    kind("valve", "Valve", "Stream",
        "Passes the signal while open and nothing while closed. Use it with a variable to switch part of a graph on or off while it runs.",
        &[Complex], &[Complex],
        &[pick("state", "State", &["open", "closed"]).help("open passes the signal; closed stops it.")]),
    kind("sample_and_hold", "Sample and hold", "Stream",
        "Takes the first input's value wherever the second input (bits) is 1 and holds it until the next 1. Use it to read a level at the ticks of a clock, such as Peak detector's.",
        &[Real, Bytes], &[Real], &[]),
    kind("peak_detector", "Peak detector", "Stream",
        "Marks peaks: 1 at a sample higher than its neighbours and above the threshold, 0 elsewhere, one sample late. Use it to find pulses or correlation peaks; its bits can drive Sample and hold.",
        &[Real], &[Bytes],
        &[num("threshold", "Threshold", 0.5, -1e6, 1e6).help("Peaks below this are ignored. Set it between the noise and the pulses; 0.5 is a start.")]),
    kind("clock_recovery", "Clock recovery", "Bits",
        "Finds the bit clock from where a real signal crosses zero and gives one sample per bit, from its middle. Put it after FM demod or AFSK tones and before Binary slicer.",
        &[Real], &[Real],
        &[num("baud", "Baud", 1_200.0, 1.0, 100_000.0).help("Bits a second of the signal. 1200 for APRS, 9600 for fast packet radio.")]),
    kind("slicer", "Binary slicer", "Bits",
        "Turns soft values into bits: 1 above zero, 0 below. Put it after Clock recovery or Symbol sync; NRZI, HDLC, Pack bits or a decoder follows.",
        &[Real], &[Bytes], &[]),
    kind("psk_slicer", "PSK slicer", "Bits",
        "Turns each PSK symbol into its bits by the point it is nearest: BPSK gives 1 bit, QPSK 2 (I then Q, 1 above zero), 8PSK 3 (Gray coded). Put it after a Costas loop.",
        &[Complex], &[Bytes],
        &[pick("order", "Type", &["bpsk", "qpsk", "8psk"]).help(PSK_TYPE)]),
    kind("constellation_decoder", "Constellation decoder", "Bits",
        "Turns each symbol into its bits by the nearest point: hard bits on the first output, soft bits (above 0 is 1, for Viterbi) on the second. It reads BPSK, QPSK, 8PSK and 16QAM at unit power, as after an AGC and a Costas loop.",
        &[Complex], &[Bytes, Real],
        &[pick("type", "Type", &["bpsk", "qpsk", "8psk", "16qam"]).help("The constellation: bpsk, qpsk and 8psk as the PSK slicer reads them; 16qam has 16 points, Gray coded per axis, I bits first.")]),
    kind("repack", "Repack bits", "Bits",
        "Regroups bits: takes the low k bits of each item and packs them l bits per output item. Use it to turn single bits into 2-bit symbols (k 1, l 2) or back.",
        &[Bytes], &[Bytes],
        &[
            num("k", "Bits in (k)", 1.0, 1.0, 8.0).help("How many bits each input item carries, 1 to 8."),
            num("l", "Bits out (l)", 2.0, 1.0, 8.0).help("How many bits each output item carries, 1 to 8."),
            pick("order", "Bit order", &["msb first", "lsb first"]).help(BIT_ORDER),
        ]),
    kind("symbol_map", "Symbol map", "Bits",
        "Replaces each value with the one at that place in a table. Use it to undo a transmitter's symbol mapping; 0, 1, 3, 2 turns positions into Gray code.",
        &[Bytes], &[Bytes],
        &[text("table", "Table", "0, 1, 3, 2").help("The new values, whole numbers 0 to 255 with commas between them: value 0 becomes the first, 1 the second, and so on.")]),
    kind("chunks_to_symbols", "Chunks to symbols", "Bits",
        "Turns each value into the complex point at that place in a table: a reference constellation to compare with, or symbols to feed a test. Nothing is transmitted.",
        &[Bytes], &[Complex],
        &[text("table", "Table", "-1, 1").help("The points, complex numbers with commas between them: -1, 1 is BPSK; 0.7+0.7j, -0.7+0.7j … for QPSK.")]),
    kind("nrzi", "NRZI decode", "Bits",
        "Undoes NRZI coding, where a 1 is sent as no change and a 0 as a change. Packet radio (AX.25) uses it: put it after Binary slicer and before HDLC deframe.",
        &[Bytes], &[Bytes], &[]),
    kind("hdlc", "HDLC deframe", "Bits",
        "Finds HDLC frames in a stream of bits: the 01111110 flags, the stuffed bits removed and the CRC-16 checked; good frames come out whole. Used by AX.25 packet radio and AIS: put it after NRZI decode, then APRS, AIS or Text out.",
        &[Bytes], &[Packets], &[]),
    kind("access_code", "Access code", "Bits",
        "Finds a known sync word in the bits (up to N wrong) and cuts the bytes after it into a frame. Use it for links that start each frame with a fixed pattern, as many satellites do. The second output passes the bits on, with a \"sync\" tag after each match.",
        &[Bytes], &[Packets, Bytes],
        &[
            text("code", "Code", "0x1ACFFC1D").help("The sync word, in hex (0x1ACFFC1D is the CCSDS one) or as bits (0110…)."),
            num("errors", "Bits wrong", 0.0, 0.0, 16.0).help("How many bits may be wrong and still match. 0 to 3 is typical; more finds false matches in noise."),
            num("length", "Frame bytes", 64.0, 1.0, 65_536.0).help("How many bytes after the sync word make one frame: the protocol's frame size."),
        ]),
    kind("descrambler", "Descrambler", "Bits",
        "Undoes a self-synchronising scrambler, which keeps the transmitted bits varied: each bit is XORed with the earlier bits the mask picks. G3RUH 9600 baud packet radio needs it, after the slicer and before NRZI decode and HDLC.",
        &[Bytes], &[Bytes],
        &[num("mask", "Mask", 135_168.0, 1.0, 9.007_199_254_740_991e15).help("Which earlier bits are mixed in, as a number with those bit places set. 135168 is G3RUH (x^17 + x^12 + 1).")]),
    kind("diff_decode", "Differential decode", "Bits",
        "Undoes differential coding, where the data is whether the bit changes: a change is 1, no change 0. Use it when the transmitter coded that way to survive a flipped carrier phase, common with BPSK; it goes after the slicer.",
        &[Bytes], &[Bytes], &[]),
    kind("pack", "Pack bits", "Bits",
        "Packs single bits into bytes, 8 at a time, N bytes a frame. Use it to see raw bits as hex in Text out, or to feed frame blocks such as CRC check.",
        &[Bytes], &[Packets],
        &[
            num("length", "Frame bytes", 1.0, 1.0, 65_536.0).help("How many bytes make one frame. 1 gives one byte at a time."),
            pick("order", "Bit order", &["msb first", "lsb first"]).help(BIT_ORDER),
        ]),
    kind("unpack", "Unpack bits", "Bits",
        "Splits frames back into single bits, 8 a byte. The opposite of Pack bits: use it to send frames into blocks that work on bits.",
        &[Packets], &[Bytes],
        &[pick("order", "Bit order", &["msb first", "lsb first"]).help(BIT_ORDER)]),
    kind("script_bits", "Script (bits)", "Bits",
        "Your own bit processing as a short Rhai function: x is this run's bits (0 and 1) and state a map kept between runs; the last value is the output (anything not zero is 1). Sandboxed, with a time limit per run.",
        &[Bytes], &[Bytes],
        &[
            text("code", "Script", "x.map(|b| 1 - b)").help("The Rhai script; its last value is the output bits. x.map(|b| 1 - b) flips every bit."),
            num("time_ms", "Time limit per run (ms)", 50.0, 1.0, 10_000.0).help(SCRIPT_TIME),
        ]),
    kind("viterbi", "Viterbi", "FEC",
        "Corrects errors in a rate 1/2, K = 7 convolutional code, as many satellites use (CCSDS, Meteor LRPT). Give it soft bits in pairs (above 0 is 1), from PSK demod or a Constellation decoder; the corrected bits go on to an access code or deframer.",
        &[Real], &[Bytes],
        &[
            num("g1", "Taps 1", 79.0, 1.0, 127.0).help("The first generator, as a number with the newest bit lowest. 79 for CCSDS (171 octal)."),
            num("g2", "Taps 2", 109.0, 1.0, 127.0).help("The second generator, newest bit lowest. 109 for CCSDS (133 octal)."),
        ]),
    kind("reed_solomon", "Reed-Solomon", "FEC",
        "Fixes bad bytes in each frame with a Reed-Solomon code (up to 255 bytes, parity at the end; GF(256), polynomial 0x11D, roots from α^0) and drops frames it cannot fix. Put it after the frame is cut out (Access code, Pack bits) and before the decoder or Text out.",
        &[Packets], &[Packets],
        &[num("parity", "Parity bytes", 16.0, 2.0, 64.0).help("How many parity bytes end each frame; it fixes up to half that many bad bytes. 16 or 32 are common.")]),
    kind("crc", "CRC check", "FEC",
        "Checks the CRC at the end of each frame: frames that pass come out without it, the rest are dropped. Use it after a deframer to keep only good frames.",
        &[Packets], &[Packets],
        &[pick("type", "CRC", &["crc16-x25", "crc16-ccitt", "crc16-xmodem", "crc32", "crc32-mpeg2"]).help("The CRC the protocol uses: crc16-x25 (AX.25, HDLC), crc16-ccitt, crc16-xmodem, crc32 (as in Ethernet and zip) or crc32-mpeg2.")]),
    kind("trellis_viterbi", "Trellis decoder (Viterbi)", "FEC",
        "A Viterbi decoder for any code you describe as a trellis: for each state and input, the next state and the symbol sent. It takes soft bits (above 0 is 1) and gives the input bits, held back by the traceback depth. The default is the K = 3 (7, 5) code.",
        &[Real], &[Bytes],
        &[
            num("inputs", "Inputs per step", 2.0, 2.0, 256.0).help(TRELLIS_INPUTS),
            text("next", "Next state", "0, 2, 0, 2, 1, 3, 1, 3").help(TRELLIS_NEXT),
            text("outputs", "Output symbol", "0, 3, 3, 0, 2, 1, 1, 2").help(TRELLIS_OUT),
            num("bits", "Bits per output", 2.0, 1.0, 16.0).help(TRELLIS_BITS),
            num("block", "Traceback depth (steps)", 64.0, 4.0, 100_000.0).help("How many steps it waits before deciding: five times the code's memory or more. 64 is typical."),
        ]),
    kind("trellis_bcjr", "Trellis decoder (BCJR)", "FEC",
        "Decodes any trellis (given as for the Viterbi trellis decoder) a block of steps at a time and gives a soft value per input bit (above 0 is 1) instead of hard bits. Use it when another decoder follows that wants soft bits.",
        &[Real], &[Real],
        &[
            num("inputs", "Inputs per step", 2.0, 2.0, 256.0).help(TRELLIS_INPUTS),
            text("next", "Next state", "0, 2, 0, 2, 1, 3, 1, 3").help(TRELLIS_NEXT),
            text("outputs", "Output symbol", "0, 3, 3, 0, 2, 1, 1, 2").help(TRELLIS_OUT),
            num("bits", "Bits per output", 2.0, 1.0, 16.0).help(TRELLIS_BITS),
            num("block", "Block (steps)", 256.0, 4.0, 100_000.0).help("Steps per block: longer is better at the edges but later. 256 is typical."),
        ]),
    kind("ldpc", "LDPC decoder", "FEC",
        "Corrects errors with an LDPC code you give as its parity checks (min-sum belief propagation). It takes N soft bits per codeword (above 0 is 1) and gives the first K bits once every check holds, nothing when they still fail. The default is the Hamming (7, 4) code.",
        &[Real], &[Bytes],
        &[
            num("n", "Codeword bits (N)", 7.0, 2.0, 65_536.0).help("Bits per codeword. 7 for the default Hamming code."),
            text("checks", "Checks", "0 1 2 4; 0 1 3 5; 0 2 3 6").help("Each check's bit places (0 is the codeword's first bit), spaces between places and semicolons between checks."),
            num("keep", "Bits out (K, 0 = all)", 4.0, 0.0, 65_536.0).help("How many bits come out per codeword, the data bits; 0 gives all N."),
            num("iterations", "Iterations", 50.0, 1.0, 1_000.0).help("How many rounds it tries before giving up. 50 is typical."),
        ]),
    kind("polar", "Polar decoder", "FEC",
        "Decodes the polar code of 5G NR (3GPP TS 38.212), as on its broadcast channel (PBCH): E soft bits in (above 0 is 1), and the K bits out, the CRC included, from the likeliest path that passes the CRC. Successive-cancellation list decoding, N at most 512.",
        &[Real], &[Bytes],
        &[
            num("k", "K (bits, CRC included)", 56.0, 1.0, 164.0).help("Data bits, the CRC included. 56 for the 5G PBCH (32 and a 24-bit CRC)."),
            num("e", "E (coded bits)", 864.0, 32.0, 8_192.0).help("Coded bits per block, as sent. 864 for the 5G PBCH."),
            num("list", "List size", 8.0, 1.0, 32.0).help("How many candidate paths it keeps: more is better but slower. 8 is typical."),
            pick("crc", "CRC", &["crc24c", "none"]).help("crc24c checks the paths with 5G's 24-bit CRC; none takes the likeliest path."),
            pick("interleave", "Input interleaver", &["on", "off"]).help("on for downlink (the PBCH and control channel use it), off for uplink."),
        ]),
    kind("header_payload", "Header/payload demux", "FEC",
        "Splits each frame into a header (first output) and a payload (second) whose length is read from a field in the header. Use it for protocols with a length byte; frames too short are dropped.",
        &[Packets], &[Packets, Packets],
        &[
            num("header", "Header bytes", 4.0, 0.0, 65_536.0).help("How many bytes the header has."),
            num("at", "Length at byte", 0.0, 0.0, 65_535.0).help("Where the length field starts in the header, counting from byte 0."),
            num("width", "Length bytes", 1.0, 1.0, 4.0).help("How many bytes the length field has (big-endian), 1 to 4."),
            num("scale", "Scale", 1.0, 0.0, 65_536.0).help("The length field times this gives the payload's bytes. 1 is typical."),
            num("extra", "Plus", 0.0, -65_536.0, 65_536.0).help("Bytes added to the payload after scaling, such as 2 for a CRC the length does not count."),
        ]),
    kind("header_payload_tags", "Header/payload demux (tags)", "FEC",
        "Splits samples into a header and a payload, steered by stream tags: a trigger tag starts a fixed-length header on the first output, and the payload follows on the second, as long as a length tag says (times the scale), else Payload, else up to the end tag. Use it after Squelch for bursty links.",
        &[Complex], &[Complex, Complex],
        &[
            text("trigger", "Trigger tag", "burst").help("The tag that starts a header. Squelch puts \"burst\" at each burst's start."),
            num("header", "Header (samples)", 32.0, 0.0, 1_048_576.0).help("How many samples the header has."),
            text("length_key", "Length tag", "length").help("The name of the tag that gives the payload's length, on the trigger or inside the header."),
            num("scale", "Samples per length unit", 1.0, 0.0, 65_536.0).help("Samples per unit of the length tag: if it counts bytes and each sample is one bit, 8."),
            num("payload", "Payload (samples, 0 = to the end tag)", 0.0, 0.0, 16_777_216.0).help("The payload's length in samples when no length tag comes; 0 runs to the end tag."),
            text("end", "End tag", "burst_end").help("The tag that ends a payload of unknown length. Squelch puts \"burst_end\" there."),
        ]),
    kind("burst_to_pdu", "Burst to PDU", "Bits",
        "Collects the items from a start tag to an end tag into one frame, or as many as a \"length\" tag says, or Length at most; the start tag goes with it. Use it after Squelch and a slicer, or Wpcr, to turn each burst into a packet; bits may be packed into bytes on the way.",
        &[Bytes], &[Packets],
        &[
            text("start", "Start tag", "burst").help("The tag that starts a frame; Squelch and Wpcr use \"burst\"."),
            text("end", "End tag", "burst_end").help("The tag that ends a frame; Squelch uses \"burst_end\"."),
            num("length", "Length", 4_096.0, 1.0, 65_536.0).help("The longest frame, in items, when no end tag comes. 4096 is typical."),
            pick("order", "Bits", &["as they are", "msb first", "lsb first"]).help("as they are keeps each item as a byte; msb first and lsb first pack bits into bytes in that order."),
        ]),
    kind("wpcr", "Wpcr", "Bits",
        "Whole-packet clock recovery: for each tagged burst (from Squelch) it finds the two levels, slices in the middle and reads the bit rate from the burst itself. Use it on short packets of unknown speed after FM demod or Complex to real; bits come out tagged with the burst's baud and length, for Burst to PDU.",
        &[Real], &[Bytes],
        &[num("max", "Longest burst (samples)", 65_536.0, 16.0, 4_194_304.0).help("The longest burst it reads, in samples; longer ones are cut. 65 536 is typical.")]),
    kind("il2p", "IL2P", "FEC",
        "Reads IL2P packets, a packet radio format with error correction (sync word 0xF15E48, either polarity): it fixes header and payload with Reed-Solomon, descrambles them and gives AX.25 frames. Put it after a slicer; Text out or APRS follows.",
        &[Bytes], &[Packets], &[]),
    kind("decoder", "Decoder", "Decoders",
        "Runs a whole built-in decoder, as Decode does, on this signal: what it finds shows in its usual views, its sound comes out of this block. Use it to put your own filter, shift or AGC in front of a decoder, or to feed several decoders from one receiver. Give it at least the rate it needs.",
        &[Complex], &[Real],
        &[
            text("plugin", "Decoder", "aprs").help("The decoder's id, such as aprs; picking a decoder in the Decoders group fills it in."),
            text("settings", "Settings (JSON)", "").help("The decoder's own settings as JSON; empty for its defaults."),
        ]),
    kind("aprs_frames", "APRS (from frames)", "Decoders",
        "Turns AX.25 frames into APRS packets and shows them in the APRS view. Put it after HDLC deframe or IL2P.",
        &[Packets], &[], &[]),
    kind("ais_frames", "AIS (from frames)", "Decoders",
        "Turns HDLC frames into AIS messages from ships and shows them with the ships. Put it after HDLC deframe.",
        &[Packets], &[],
        &[pick("channel", "Channel", &["A", "B"]).help("Which AIS channel this is: A (161.975 MHz) or B (162.025 MHz).")]),
    kind("pocsag_bits", "POCSAG (from bits)", "Decoders",
        "Turns bits at the pager's baud, either polarity, into POCSAG pager messages. Put it after FM demod, Clock recovery and Binary slicer.",
        &[Bytes], &[],
        &[pick("baud", "Baud", &["512", "1200", "2400"]).help("The pager network's bit rate: 512, 1200 or 2400. 1200 is the most common.")]),
    kind("rtty_levels", "RTTY (from levels)", "Decoders",
        "Turns a mark-minus-space level averaged over one bit (above 0 is mark) into RTTY text: start bit, 5 ITA2 bits, stop bits. Put it after AFSK tones set to the RTTY tones.",
        &[Real], &[],
        &[
            num("baud", "Baud", 45.45, 10.0, 300.0).help("Bits a second. 45.45 for amateur RTTY, 50 for most weather and news services."),
            pick("polarity", "Polarity", &["normal", "inverted"]).help("inverted swaps mark and space; try it when the text comes out as nonsense."),
        ]),
    kind("ffsk_bits", "FFSK (from soft bits)", "Decoders",
        "Turns soft bits at 1200 baud (above 0 is the 1200 Hz tone, as AFSK tones and Clock recovery give them) into MDC1200, FleetSync and end-of-train bursts, shown in the tones view.",
        &[Real], &[], &[]),
    kind("adsb_magnitude", "ADS-B (from magnitude)", "Decoders",
        "Turns the magnitude of a 1090 MHz signal at 2 MS/s or more into aircraft: it finds the preambles, reads the pulse bits and checks the CRC. Put Complex to real (magnitude) before it.",
        &[Real], &[], &[]),
    kind("apt_words", "NOAA APT (from envelope)", "Decoders",
        "Turns the envelope of NOAA APT's 2400 Hz tone, at 4160 samples a second, into picture lines: sync, levels, lines. Before it: FM demod, Hilbert, a shift of the tone to 0 Hz, a low-pass, magnitude and a Resample to 4160.",
        &[Real], &[], &[]),
    kind("ism_levels", "ISM OOK (from levels)", "Decoders",
        "Turns on/off levels (above 0.5 is on, as Threshold gives them) into ISM devices such as weather sensors and remotes: it measures the pulse widths, then matches the known protocols. Before it: magnitude, a smoothing filter and Threshold.",
        &[Real], &[],
        &[
            num("min_pulse_us", "Shortest pulse (µs)", 25.0, 1.0, 10_000.0).help("Pulses shorter than this, in microseconds, are ignored as noise. 25 is typical."),
            num("max_gap_us", "Longest gap (µs)", 10_000.0, 100.0, 1_000_000.0).help("A gap longer than this, in microseconds, ends a transmission. 10 000 is typical."),
        ]),
    kind("file_sink", "File sink", "Output",
        "Writes complex IQ to a file at the port's rate: raw (cf32, I and Q as 32-bit floats) or WAV (2 channels, 32-bit float). Use it to keep a filtered or shifted signal for later. Desktop only; it starts a new file each time the graph is built.",
        &[Complex], &[],
        &[
            text("path", "File", "").help(FILE_OUT),
            pick("format", "Format", &["raw", "wav"]).help("raw writes the bare samples (cf32); wav writes a WAV file with I and Q as its two channels."),
        ]),
    kind("file_sink_real", "File sink (real)", "Output",
        "Writes real samples (audio, levels, soft bits) to a file at the port's rate: raw (f32) or WAV (1 channel, 32-bit float). Use it to keep a demodulated signal for later. Desktop only.",
        &[Real], &[],
        &[
            text("path", "File", "").help(FILE_OUT),
            pick("format", "Format", &["raw", "wav"]).help("raw writes the bare samples (f32); wav writes a one-channel WAV file."),
        ]),
    kind("udp_sink", "UDP sink", "Output",
        "Sends samples, bits or frames over the network as UDP datagrams to another program, such as GNU Radio or a script. Desktop only; nothing is sent until the graph runs, and nobody listening is not an error.",
        &[Complex], &[],
        &[text("address", "Address", "127.0.0.1:5000").help(SEND_TO), pick("type", "Type", &["complex", "real", "bytes", "packets"]).help(SEND_TYPE)]),
    kind("sdrangel_sink", "SDRangel remote sink", "Output",
        "Sends complex IQ to SDRangel's Remote input source over UDP, as SDRangel's own Remote sink does: frames of 512-byte datagrams with the rate and frequency, 16-bit samples, and recovery blocks so SDRangel rebuilds a frame despite lost datagrams. Desktop only; nothing is sent until the graph runs.",
        &[Complex], &[],
        &[
            text("address", "Address", "127.0.0.1:9090").help("SDRangel's Remote input data address and port, as host:port (its default port is 9090)."),
            num("fec", "Recovery blocks", 8.0, 0.0, 128.0).help("Recovery blocks per frame of 128: each makes up for one lost datagram, for that much more traffic. 0 sends none."),
            num("freq_hz", "Frequency (Hz)", 0.0, 0.0, 1e11).help("The centre frequency SDRangel shows for the stream, Hz."),
        ]),
    kind("tcp_sink", "TCP sink", "Output",
        "Connects to another program over TCP (it must be listening) and streams samples, bits or frames to it. Desktop only; it connects once the graph runs, and says in Text out if it cannot.",
        &[Complex], &[],
        &[text("address", "Address", "127.0.0.1:5000").help(SEND_TO), pick("type", "Type", &["complex", "real", "bytes", "packets"]).help(SEND_TYPE)]),
    kind("zmq_pub_sink", "ZeroMQ PUB sink", "Output",
        "Publishes samples, bits or frames on a ZeroMQ PUB socket that other programs subscribe to, as GNU Radio's ZMQ PUB sink does: each run's samples are one message, each frame its own. Desktop only; it starts listening once the graph runs, and with nobody subscribed the data is dropped.",
        &[Complex], &[],
        &[text("address", "Address", "tcp://127.0.0.1:5555").help("Where to listen, as a ZeroMQ endpoint: tcp://127.0.0.1:5555 for programs on this computer, tcp://0.0.0.0:5555 for the whole network."), pick("type", "Type", &["complex", "real", "bytes", "packets"]).help(SEND_TYPE)]),
    kind("audio_out", "Audio out", "Output",
        "Plays a real signal on your speakers. Put it at the end of a voice chain (FM or AM demod, De-emphasis, AGC); one per graph.",
        &[Real], &[],
        &[num("volume", "Volume", 1.0, 0.0, 4.0).help("Loudness, where 1.0 plays the signal as it is. 0.5 is comfortable; up to 4 for quiet signals.")]),
    kind("text_out", "Text out", "Output",
        "Lists each frame in the Text out panel on the right: AX.25 as readable text, or any frame as hex or plain text. Put it after HDLC deframe, CRC check, Pack bits or any block that gives frames.",
        &[Packets], &[],
        &[pick("format", "Format", &["ax25", "hex", "text"]).help("ax25 reads AX.25 addresses and text; hex shows the bytes; text shows them as letters.")]),
    kind("scope", "Scope", "Probes",
        "Draws a real signal against time inside its box, like an oscilloscope. Hang it on any real output to see what a block does: audio, levels, soft bits.",
        &[Real], &[], &[]),
    kind("spectrum", "Spectrum", "Probes",
        "Draws power against frequency inside its box, 0 Hz in the middle. Hang it on any complex output to see where the signals are and what a filter removed.",
        &[Complex], &[], &[]),
    kind("constellation", "Constellation", "Probes",
        "Draws each sample as a dot, I across and Q up. After symbol sync and a Costas loop, clean PSK shows as tight clusters: 2 for BPSK, 4 for QPSK.",
        &[Complex], &[], &[]),
    kind("eye", "Eye", "Probes",
        "Draws two-symbol stretches of a real signal on top of each other: the eye diagram. A wide-open eye means clean symbols that are easy to read. Use it after FM demod or a matched filter, set to the signal's baud.",
        &[Real], &[],
        &[num("baud", "Baud", 1_200.0, 1.0, 100_000.0).help("Symbols a second of the signal, so each trace is two symbols long. 1200 for APRS.")]),
    kind("histogram", "Histogram", "Probes",
        "Shows how often each value occurs: clean binary symbols make two tall peaks, noise smears them together. Use it after a demodulator or Symbol sync to judge the signal.",
        &[Real], &[], &[]),
    kind("bit_raster", "Bit raster", "Probes",
        "Draws bits as a picture, a set number a row, 1 lit and 0 dark: repeating frames show as stripes, which helps find the frame length. Use it after a slicer.",
        &[Bytes], &[],
        &[num("width", "Bits per row", 64.0, 8.0, 512.0).help("Bits per row. Change it until the stripes stand straight; then it is the frame length or a part of it.")]),
    kind("symbol_recorder", "Symbol recorder", "Probes",
        "Records a set number of symbols (each byte one, as a slicer or Constellation decoder gives them) and draws them as a raster. Once full, Save symbols writes them as text, one hex digit each; change a parameter to record again.",
        &[Bytes], &[],
        &[
            num("length", "Symbols", 4_096.0, 16.0, 1_048_576.0).help("How many symbols to record. 4096 is typical."),
            num("width", "Symbols per row", 64.0, 8.0, 512.0).help("Symbols per row of the picture."),
        ]),
    kind("number", "Number", "Probes",
        "Shows the mean of the latest samples as a number. Use it for readings such as Baud estimator, Drift inspector or the PLL's frequency.",
        &[Real], &[], &[]),
    kind("time_probe", "Time probe", "Probes",
        "An oscilloscope for up to 4 real signals, held still by a trigger on the first: a level crossed rising or falling, or a stream tag; free runs without one. Use it to compare signals side by side or to catch bursts.",
        &[Real], &[],
        &[
            num("traces", "Traces", 2.0, 1.0, 4.0).help("How many inputs, and traces, it has: 1 to 4."),
            pick("trigger", "Trigger", &["free", "level", "tag"]).help("free draws all the time; level waits for the first trace to cross Level; tag waits for a stream tag named Tag."),
            pick("edge", "Edge", &["rising", "falling"]).help("For a level trigger: rising fires as the signal goes up through the level, falling as it goes down."),
            num("level", "Level", 0.5, -1e6, 1e6).help("The value the first trace must cross to trigger. 0.5 is a start."),
            text("tag", "Tag", "burst").help("The tag to trigger on, such as burst from Squelch."),
            num("length", "Points per trace", 256.0, 16.0, 1_024.0).help("Points in each trace. 256 is typical."),
            num("pre", "Before the trigger (%)", 10.0, 0.0, 90.0).help("How much of the trace shows before the trigger, in percent. 10 is typical."),
        ]),
    kind("tx_signal", "Transmit signal", "Transmit",
        "Makes a signal to send, as the Transmit tab does: a carrier, tones, a sweep or noise, voice from a WAV file (AM, NFM, WFM, USB, LSB), or a message in CW, RTTY, PSK31, FT8, FT4, JS8, WSPR, SSTV, APRS or POCSAG. Wire it straight into Radio sink so the gate checks the signal's own width; on a receiver it only shows on the probes.",
        &[], &[Complex],
        &[
            text("signal", "Signal", "cw:TEST").help("What to send, written as in the Transmit tab: carrier, tone:1000, cw:CQ TEST, aprs:N0CALL>APRS:hello, nfm:voice.wav and so on; add ,id=CALL to end with your callsign in CW."),
            num("rate_hz", "Rate (Hz)", 2_000_000.0, 1_000.0, 20_000_000.0).help("Samples a second it makes. Give it the transmit sample rate (2 000 000 by default) when it feeds Radio sink."),
            num("level", "Level", 0.7, 0.0, 1.0).help("The peak, where 1.0 is full scale. 0.7, as the Transmit tab sends, leaves room."),
        ]),
    kind("am_mod", "AM modulator", "Transmit",
        "Turns audio (real samples within ±1) into AM: a carrier at half the level that the audio swings up and down. Put an audio source or filter before it and Radio sink or a probe after it.",
        &[Real], &[Complex],
        &[
            num("depth", "Depth", 0.9, 0.0, 1.0).help("How far full-scale audio swings the carrier, from 0 to 1. 0.9, as the Transmit tab sends, keeps the carrier from ever reaching zero."),
            num("level", "Level", 0.7, 0.0, 1.0).help("The peak, where 1.0 is full scale. 0.7 leaves room."),
        ]),
    kind("fm_mod", "FM modulator", "Transmit",
        "Turns audio or levels (real samples within ±1) into FM: full scale moves the carrier by the deviation. Voice needs a low-pass first; bits from a slicer make FSK. Radio sink or a probe follows.",
        &[Real], &[Complex],
        &[
            num("deviation_hz", "Deviation (Hz)", 2_500.0, 1.0, 100_000.0).help("How far full scale moves the carrier, in Hz. 2500 for narrow FM voice, 3000 for APRS, 75 000 for broadcast FM."),
            num("level", "Level", 0.7, 0.0, 1.0).help("The carrier's level, where 1.0 is full scale. 0.7 leaves room."),
        ]),
    kind("radio_sink", "Radio sink (HackRF transmit)", "Transmit",
        "Where a graph's signal leaves for the HackRF, at the transmit sample rate. Run on a receiver it never transmits; Send graph… opens it in the Transmit tab, which sends it only through the gate (protected bands, band plan and licence, power, duty cycle), after Enable transmit and a click on Send, with the timeout, Stop and the log.",
        &[Complex], &[], &[]),
    kind("pad_in", "Pad in", "Sub-graph",
        "An input of this graph when it is saved and used as a block in another; inputs are numbered in the order of the list. Wire it like a source.",
        &[], &[],
        &[pick("type", "Type", &["complex", "real", "bytes", "packets"]).help(PAD_TYPE)]),
    kind("pad_out", "Pad out", "Sub-graph",
        "An output of this graph when it is saved and used as a block in another. Wire the signal you want to hand out into it.",
        &[], &[],
        &[pick("type", "Type", &["complex", "real", "bytes", "packets"]).help(PAD_TYPE)]),
    kind("hier", "Sub-graph", "",
        "A saved graph used as one block: its Pad in and Pad out blocks are the ports, its variables the parameters. Add one with Graph as block… in the palette.",
        &[], &[], &[]),
    kind("placeholder", "GNU Radio block", "",
        "Stands in for a GNU Radio block that has no match here, left by a .grc import. The graph cannot run until you replace it with a similar block or delete it.",
        &[], &[],
        &[text("grc_id", "GNU Radio id", "").help("The GNU Radio block it stands for, to help you find a matching block here.")]),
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
        "tx_signal" | "am_mod" | "fm_mod" | "radio_sink" => return crate::transmit::make(spec, rate),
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
