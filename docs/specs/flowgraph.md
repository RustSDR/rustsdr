# Design: Flowgraph

A GNU Radio-style flowgraph inside RustSDR: blocks on a canvas, wired by typed ports, run on a
receiver's IQ. Receive-only.

## Implementation status
- **Implemented in:** `plugins/channels/flow` (engine, blocks, examples), `crates/sdr-dsp/src/packet.rs`
  (AFSK tones, zero-crossing clock, NRZI, HDLC, shared with `plugins/channels/aprs`),
  `crates/sdr-dsp/src/{psk,fsk}.rs` (the Meteor PSK and 2-FSK demodulators, shared with `wxsat` and
  `packets`), `crates/sdr-dsp/src/{sync,filter}.rs` (Costas, Symbol sync, FLL band-edge, complex AGC,
  IQ balance, Hilbert, FFT filter), `crates/sdr-dsp/src/{crc,viterbi,rs}.rs` (the codes behind the
  FEC blocks), `crates/sdr-dsp/src/{design,constellation,baud}.rs` (filter design,
  constellations, symbol rate estimators), `plugins/channels/flow/src/digital.rs` (their blocks),
  `plugins/devices/file` (the reader behind File source), `crates/sdr-app/src/ui/flow.rs`
  (the tab).
- **Done:** build steps 1, 2 and 3 below, with the Scope, Spectrum, Constellation, Eye, Histogram,
  Bit raster and Number probes; most of step 5 and the SigMF part of step 7; the GNU Radio filters,
  stream tools and sources listed under "GNU Radio parity" below; the analog and digital blocks,
  the filter designer and the SigDigger estimators (part of step 4) under "GNU Radio parity:
  analog, digital and the filter designer".
- **Tests:** `sdr-ch-flow` `conformance`, `runs_in_topological_order`, `rejects_bad_graphs`,
  `two_block_chain`, `afsk1200_example_decodes_the_aprs_test_frame`, `nfm_example_plays_audio`,
  `settings_round_trip_and_live_parameters`, `qpsk_example_locks_on_a_synthetic_signal`,
  `demod_and_filter_blocks_run_in_a_graph`, `access_code_descrambler_differential_and_packing`,
  `viterbi_corrects_a_known_stream`, `reed_solomon_and_crc_check`, `filters_pass_and_stop_where_set`,
  `stream_tools_give_the_expected_samples`, `signal_noise_and_file_sources`,
  `two_inputs_and_the_number_probe`, `pll_locks_on_an_offset_carrier`,
  `ctcss_squelch_opens_on_its_tone`, `constellation_decoder_round_trip`,
  `cpm_demod_gmsk_and_four_level`, `header_payload_demux_splits_frames`,
  `filter_designer_meets_the_spec`, `baud_estimator_and_x4`, `new_blocks_rates`; `sdr-dsp`
  `design::tests`, `constellation::tests`, `baud::tests`,
  `sync::tests::pfb_clock_sync_finds_the_symbol_centres`,
  `filter::tests::feed_forward_agc_never_overshoots`, `crc::tests`, `packet::tests`, `sync::tests`,
  `filter::tests`, `fsk::tests`; `sdr-app --test ui_render`
  `flowgraph_runs_the_nfm_example_on_the_demo`.
- **Deviations:** the Number probe of the first version became an Eye probe; a Number probe came
  back later. The engine does not line up inputs: a block with two inputs keeps what one input has
  ahead until the other catches up, and the build refuses two inputs at different rates. One Audio
  out per graph. No Null sink: an output may stay unconnected.
- **`shortcut:` limits in the code:** every flowgraph gets IQ at up to 2.5 MS/s (`max_sample_rate`),
  whatever rate its Receiver IQ asks for.

## Choice: our own small engine, not the rustradio crate

Depending on rustradio was checked and rejected:
- **wasm32:** it builds only with its "very experimental" `wasm` feature, which allocates two 4 MB
  buffers per edge.
- **Size and dependencies:** about 40 crates RustSDR does not need; +0.5 MB native, +0.8 MB wasm for
  a Bell 202 receive chain.
- **Fit:** rustradio blocks own typed streams wired when the graph is built and `Graph::run` blocks
  until end of file. RustSDR is push-based: the host calls `RxChannel::process(&[Complex32])` once
  per IQ block. Wrapping it means a second scheduler and a second set of primitives that duplicate
  `sdr-dsp`, and still adapters per block for a UI that builds blocks from names.

So the engine is our own (a few hundred lines), and each block is a thin wrapper over an `sdr-dsp`
type. Code inside a decoder that a block needs moves into `sdr-dsp` and is shared, never copied.
rustradio's MIT code is a good source to port blocks from where RustSDR has none.

## Where it lives

- **`plugins/channels/flow`** (`sdr-ch-flow`, channel id `flow`) is an ordinary `RxChannelPlugin`.
  The host gives it IQ centred on a receiver and takes audio and events back. The graph is the
  plugin's settings, so REST, MCP (`AddChannel` with settings), saving and the web worker carry it
  like any decoder's settings, and it builds for wasm with no extra work.
- **The Flowgraph tab** (`crates/sdr-app/src/ui/flow.rs`, 🔀 Flowgraph in the rail) edits the graph
  and runs it.

## Graph (the settings JSON)

```json
{ "blocks": [{ "id": "lp", "kind": "low_pass", "params": { "cutoff_hz": 5000 }, "pos": [190, 40] }],
  "edges": [["iq", 0, "lp", 0]] }
```

- A block has a unique `id`, a `kind`, `params` (numbers, or a choice's name) and a canvas `pos`.
  An unset parameter takes the kind's default.
- An edge is (from block, output port, to block, input port).

## Engine

- **Port types:** complex samples, real samples, bytes (one bit per byte) and packets (frames).
- **Parameters:** numbers, choices, or text (a file path, an access code, IIR taps).
- **Build:** checks that kinds exist, ids are unique, each edge joins ports of the same type, each
  input is wired exactly once and there is at most one Audio out; rejects loops; sorts the blocks
  topologically (among ready blocks the earlier one in the list first); computes each port's rate
  (a block's output rate is a function of its input rate and parameters).
- **Run:** once per IQ block every block runs once, in that order. Each output is a buffer the
  blocks after it read; an output may feed several inputs.
- **Feedback** (clock recovery, AGC, Costas, FLL) lives inside a block, as in GNU Radio.
- **Changes:** with the same blocks and wiring only blocks whose parameters changed are rebuilt (the
  others keep their state); if that changes a rate, or the wiring changed, the whole graph is rebuilt.
- **No stream tags** in this version.

## Special blocks

- **Receiver IQ** is the source: it decimates the channel's IQ by an integer factor to the rate
  asked for. The plugin asks the host for at most 2.5 MS/s.
- **Audio out** resamples to 48 kHz and fills the channel's audio. A running flowgraph mutes the
  receiver's own sound.
- **Text out** turns each frame into a `flow_text` event `{block, text}`: AX.25 as
  `FROM>TO,PATH:info`, hex, or plain text.
- **Probes** send `flow_probe` events `{block, probe, rate, sps, width, range, points}`: at most 15
  a second, at most 1024 points each (counted in samples, so it holds for any rate). A histogram's
  points are 64 counts over ± `range`; a bit raster's are its last bits in whole rows of `width`.

## Blocks in the first version

| Group | Block | Wraps |
|---|---|---|
| Source | Receiver IQ | `sdr_dsp::Decimator` |
| Filters | Frequency shift, Low-pass, Decimate, Resample, DC block, De-emphasis | `Nco`, `Fir`, `Decimator`, `Resampler`, `audio::{DcBlock, Deemphasis}` |
| Demod | AM, FM, AGC, Squelch, AFSK tones | `audio::{CarrierAgc, FmDiscriminator, Agc}`, `packet::ToneDiscriminator` |
| Math | Complex to real (magnitude, phase, real, imaginary, power), Math (×, +, abs), Moving average | — |
| Bits | Clock recovery (zero crossing), Binary slicer, NRZI decode, HDLC deframe | `packet::{ZeroCrossingClock, Nrzi, HdlcDeframer}` |
| Output | Audio out, Text out | `Resampler`; `sdr_ch_aprs::parse_frame` |
| Probes | Scope, Spectrum, Constellation, Eye | `Spectrum` |

The AFSK tones, clock, NRZI and HDLC code came out of the APRS decoder into `sdr_dsp::packet`; the
APRS decoder now runs on the same code, so the AFSK1200 example decodes exactly what it decodes.

## Blocks added in step 3

| Group | Block | Wraps |
|---|---|---|
| Filters | FFT low-pass, RRC filter, IQ balance, Hilbert | `filter::{FftFilter, IqBalance, Hilbert}`, `Fir` + `rrc_taps` |
| Demod | Complex AGC, PSK demod (QPSK/OQPSK), FSK demod | `filter::ComplexAgc`, `psk::Psk`, `fsk::Fsk` |
| Sync | FLL band-edge, Symbol sync (Gardner, Mueller-Müller), Costas loop (BPSK, QPSK, 8PSK) | `sync::{FllBandEdge, SymbolSync, Costas}` |
| Bits | PSK slicer (1, 2 or 3 bits a symbol; 8PSK Gray-coded) | — |
| Probes | Histogram, Bit raster | — |

- The PSK demodulator of the Meteor LRPT decoder and the 2-FSK receiver of the BLE, wM-Bus and
  Zigbee decoders moved into `sdr_dsp::psk` and `sdr_dsp::fsk`; the decoders run on the moved code.
- Costas, FLL band-edge and the timing error formulas are ported from GNU Radio; complex AGC, IQ
  balance, Hilbert and the FFT filter from rustradio (see THIRD_PARTY.md). The FFT filter uses
  overlap-save and gives the same output as the direct FIR.
- The FLL's error grows with the signal's power, so it goes after a complex AGC. The Costas loop
  locks BPSK on the I axis, QPSK on the diagonals and 8PSK at odd multiples of 22.5°.
- **"QPSK by hand"** example: Receiver IQ ➡ Complex AGC ➡ FLL ➡ RRC ➡ Symbol sync ➡ Costas ➡
  PSK slicer ➡ Bit raster, with Spectrum, Constellation and Histogram probes. It locks on a weak
  RRC-shaped QPSK signal 700 Hz off with noise and gives back the sent bits (up to the Costas loop's
  quarter-turn ambiguity).

## Bits and FEC blocks (step 5)

| Group | Block | Wraps |
|---|---|---|
| Bits | Access code (hex or bit string, up to N bits wrong, then a frame of N bytes), Descrambler (self-synchronising, any mask; G3RUH by default), Differential decode, Pack bits, Unpack bits | — |
| FEC | Viterbi (K = 7, rate 1/2, soft bits, any taps; CCSDS by default), Reed-Solomon (GF(256) 0x11D, roots from α^0, up to 255 bytes, drops what it cannot correct), CRC check (CRC-16 X.25, CCITT-FALSE and XMODEM, CRC-32 and CRC-32/MPEG-2; keeps frames that match, without the CRC) | `viterbi::Viterbi`, `rs::rs_decode`, `crc::{crc16, crc16_lsb, crc32, crc32_lsb}` |

- Without stream tags, Access code turns a match straight into a frame of fixed length; Burst to
  PDU, Wpcr and IL2P wait for tags.
- Each block has a unit test with known output: the access code with one bit wrong found and with
  two not, the G3RUH impulse response (bits 0, 12 and 17), Viterbi through 12 flipped coded bits,
  Reed-Solomon with 8 bad bytes of 16 parity and failing at 9, each CRC on the catalogue check
  value of "123456789".

## GNU Radio parity: filters, stream tools, sources

| Group | Block | Wraps |
|---|---|---|
| Source | Signal source (tone, constant, square, triangle, sawtooth), Noise source (Gaussian, uniform), File source (SigMF, WAV, raw; looped) | `sdr_dev_file::FileDevices` |
| Filters | High-pass, Band-pass, Band-reject, Frequency-translating FIR, Interpolating FIR, IIR filter (taps as text), Single-pole IIR | `lowpass_taps`, `bandpass_taps`, `Fir`, `Nco` |
| Math | Add, Multiply, Conjugate, Real to complex, Integrate, Threshold, FFT, Goertzel | `rustfft`, `tone::goertzel` |
| Stream | Delay, Skip head, Head, Keep 1 in N, Interleave, Deinterleave, Selector, Valve, Sample and hold, Peak detector | — |
| Probes | Number | — |

- Sources have no input: they make samples at their own rate, as many per IQ block as the
  receiver's IQ takes in real time, so a graph tried without a signal still runs at the right pace
  (it is attached to a receiver like any graph). Nothing is transmitted.
- File source opens the recording through the file device, so it reads what Open recording reads:
  SigMF (`.sigmf-meta` with its `.sigmf-data`), WAV and raw IQ. Its rate is the recording's. It is
  desktop only (the browser build has no paths).
- High-pass and band-reject are all-pass minus the low-pass or band-pass taps; band-pass may be one
  side only. Complex to magnitude² and argument were already in Complex to real (power, phase).
- Each block has a unit test with known output: filter gains at chosen frequencies, IIR impulse and
  step responses, the samples out of each stream tool, the FFT bin of a tone, the Goertzel power of
  a sine, the sources' level and rate, and a SigMF file read back and looped.

## GNU Radio parity: analog, digital and the filter designer

| Group | Block | Wraps |
|---|---|---|
| Filters | Filter designer (low-, high-, band-pass, band-reject; equiripple, Kaiser, Hamming, Hann, Blackman) | `design::{design, measure, response_db}`, `Fir`, `FftFilter` |
| Demod | PLL carrier tracking (signal at 0 Hz, and the carrier's frequency), Feed-forward AGC, CPM demod (GMSK, MSK, M-level CPFSK), CTCSS squelch | `audio::{CarrierPll, FmDiscriminator, DcBlock, Boxcar}`, `filter::FeedForwardAgc`, `sync::SymbolSync`, `tone::CtcssDetector` |
| Sync | Polyphase clock sync | `sync::PfbClockSync` |
| Inspect | Baud estimator (FAC, nonlinear), x² x⁴ x⁸ | `baud::BaudEstimator` |
| Bits | Constellation decoder (BPSK, QPSK, 8PSK, 16QAM; hard and soft bits), Repack bits, Symbol map, Chunks to symbols | `constellation::Constellation` |
| FEC | Header/payload demux | — |

- **Filter designer:** a spec of edges, transition width, peak-to-peak passband ripple and stopband
  attenuation. Equiripple is the Parks–McClellan (Remez exchange) design written from the textbook
  algorithm: type I filters (odd length), a grid of 16 points per extremal, δ and the amplitude in
  barycentric form, taps by frequency sampling. Taps 0 starts at Herrmann's (equiripple) or
  Kaiser's estimate and lengthens until the measured response meets the spec; the fixed windows
  take their estimate. The block reports its taps, response and measured ripple and attenuation
  once as a `filter` probe, which the tab draws under the block's parameters (so they show once
  the graph runs, at the block's real rate). Above 128 taps it filters by FFT.
- **PLL** is the synchronous-AM `CarrierPll` (second order, damping 0.707). **CTCSS squelch** uses
  the tones plugin's detector (0.4 s blocks), so it opens about half a second after the tone comes.
  **Feed-forward AGC** divides by the largest magnitude in the next N samples, kept by a running
  maximum.
- **Constellation decoder:** point i carries the bits of i, MSB first, at unit power: QPSK I then
  Q on the diagonals, 8PSK Gray at odd multiples of 22.5°, 16QAM Gray per axis. Soft bits are
  max-log (nearest point with the bit 0 minus nearest with it 1, squared distances; > 0 is 1, as
  Viterbi takes them). The PSK slicer now runs on it.
- **CPM demod** is non-coherent: low-pass, discriminator scaled to h · baud / 2, a slow DC removal
  for the carrier offset, a one-symbol average and Gardner timing; it gives one value per symbol
  (±1, ±3 …); a Binary slicer makes GMSK bits.
- **Polyphase clock sync** (after harris and Rice): the RRC matched filter split into sub-filters
  at fractions of a sample, and its derivative alike; the error Re(y*·dy) steers to the peak.
- **Header/payload demux** works on frames (after Access code), not on samples: without stream tags
  a header cannot switch the demodulator.
- **Baud estimator:** FAC averages the FFT autocorrelation over windows, takes out the frequency
  offset's turn per lag and finds its first zero by interpolation; nonlinear finds the strongest
  line of |x[n] − x[n−1]|² averaged over windows (the lowest of equal harmonics, for square
  pulses). One estimate per N samples, 0 when there is none. **x², x⁴, x⁸** keep the magnitude.
- Tests, each with a measured result: the PLL on a carrier 300 Hz off reads 300 ± 0.5 Hz and
  leaves the carrier within 0.25 rad; QPSK at Es/N0 10 dB and 16QAM at 16 dB give the textbook
  symbol error rates within 15 and 10 %; the equiripple low-pass (0.1/0.15, 0.5 dB, 60 dB) meets
  its spec within 8 taps of the estimate, shorter than Kaiser, with equal stopband peaks; Kaiser
  meets high-, band-pass and band-reject specs too; both baud estimators come within 1 % on
  RRC-shaped QPSK 300 Hz off with noise and on square-pulse BPSK, and give none on a carrier; x⁴
  of QPSK 500 Hz off peaks at 2 kHz; the polyphase sync recovers QPSK with the clock 2.5 % off at
  an error vector under 0.12; the feed-forward AGC never passes the reference over a 54 dB jump;
  GMSK (BT 0.3) 1 kHz off decodes with no errors and 4-level CPFSK with under 0.5 %; 16QAM bits
  through repack, chunks to symbols, noise and the constellation decoder come back exactly.

## Receive-only

- The palette has no modulators and no radio sinks; the engine has no transmit path.
- A flowgraph counts as the receiver's decoder: starting one stops another decoder on that radio,
  and the radio is put back when it stops.

## The tab

- Left: the palette in groups. Middle: the canvas (egui painter), with blocks as boxes, ports as
  dots coloured by type and edges as curves. Right: the selected block's parameters and the Text
  out lines.
- Drag a block to move it; drag from an output dot to an input dot to connect (a new edge replaces
  the old one into that input); click an input dot to disconnect; Delete or 🗑 removes a block.
- Probes draw inside their own box.
- Examples ⏷ (NFM receiver to audio; AFSK1200 packet to text; QPSK by hand), Open and Save (JSON),
  New.
- ▶ Run on receiver attaches the graph to the selected receiver; dragging the receiver retunes it.
  While it runs, every change is sent to the plugin.

## Build plan

Each step is usable on its own.
1. **Engine and plugin**, usable through REST and MCP. Done.
2. **The Flowgraph tab** with examples, Run, Save/Open and the probes. Done.
3. **Sync and demod blocks:** move the PSK demodulator (Costas + Gardner) of `wxsat` and the FSK
   demodulator of `packets` into `sdr-dsp`; add Costas, Symbol sync and FLL band-edge (from GNU
   Radio), complex AGC, IQ balance, Hilbert and FFT filter (from rustradio), and the Histogram and
   Bit-raster probes. With these a user can demodulate an unknown PSK or FSK signal by hand. Done.
4. **SigDigger estimators and inspectors:** FAC and nonlinear baud estimators and the x²/x⁴/x⁸
   blocks (done); the cyclostationary spectrum source, and all of them in the analyser so Identify
   says "QPSK at 2400 Bd";
   "Inspect in flowgraph" opens PSK/FSK/ASK inspector graphs pre-filled, with a CMA equaliser
   (sigutils) and a symbol recorder.
5. **Bits and FEC blocks** (done but IL2P, Wpcr and Burst to PDU): access-code correlator, descrambler (G3RUH and LFSR), pack/unpack,
   differential decoding, Viterbi, Reed-Solomon, CRC-16/32, IL2P, burst clock recovery (Wpcr) and
   "Burst to PDU": enough to build a packet decoder for an unknown telemetry signal.
6. **.grc import:** a YAML reader, a GNU Radio id mapping table, an expression evaluator for
   parameters and a report of what was skipped (placeholders block Run).
7. **Files and time window:** a SigMF reader in `plugins/devices/file` (done: File source); "Run on marked signal" over
   IQ marked in the waterfall, as fast as possible.
8. **Long tail, in value order:** frequency-translating FFT filter and polyphase channelizer,
   channel-impairment blocks for testing decoders, drift and power inspectors, generic OFDM,
   wavelets, socket/ZeroMQ outputs (desktop only), and a per-instance sample-rate hook in
   `sdr-plugin-api`.
9. **Later, only when transmit is opened (TRANSMISSION.md):** modulators, encoders and radio sinks,
   every one behind `sdr_core::tx::check`. None is in the palette now.

Ported code goes into THIRD_PARTY.md, and each ported block gets a unit test against a synthetic
signal.
