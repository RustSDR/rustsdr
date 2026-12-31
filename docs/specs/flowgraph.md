# Design: Flowgraph

A GNU Radio-style flowgraph inside RustSDR: blocks on a canvas, wired by typed ports, run on a
receiver's IQ. Run on a receiver it never transmits; a graph ending in Radio sink is sent only by
the Transmit tab, through the HackRF's transmit gate.

## Implementation status
- **Implemented in:** `plugins/channels/flow` (engine, blocks, examples), `crates/sdr-dsp/src/packet.rs`
  (AFSK tones, zero-crossing clock, NRZI, HDLC, shared with `plugins/channels/aprs`),
  `crates/sdr-dsp/src/{psk,fsk}.rs` (the Meteor PSK and 2-FSK demodulators, shared with `wxsat` and
  `packets`), `crates/sdr-dsp/src/{sync,filter}.rs` (Costas, Symbol sync, FLL band-edge, complex AGC,
  IQ balance, Hilbert, FFT filter), `crates/sdr-dsp/src/{crc,viterbi,rs}.rs` (the codes behind the
  FEC blocks), `crates/sdr-dsp/src/{design,constellation,baud}.rs` (filter design,
  constellations, symbol rate estimators), `plugins/channels/flow/src/digital.rs` (their blocks),
  `plugins/channels/flow/src/{decoders,codes,sinks}.rs` (decoder blocks, trellis/LDPC/polar
  decoders, file sinks and the time probe), `plugins/channels/flow/src/{script,equaliser,channelize,cpm}.rs`
  (script blocks, CMA equaliser, symbol recorder and the inspector graphs, channel filters, the
  coherent CPM demodulator), `plugins/channels/flow/src/{impair,ofdm,wavelet,net}.rs` (impairments,
  the OFDM receiver, wavelet denoising, socket sinks), `crates/sdr-plugin-api/src/probe.rs` (probes
  inside decoders), `crates/sdr-plugin-api/src/lib.rs` (`sample_rate_for`, `decimation`),
  `plugins/channels/flow/examples/open/` (the decoders opened as flowgraphs),
  `plugins/devices/file` (the reader behind File source), `crates/sdr-app/src/ui/flow.rs`
  (the tab), `plugins/channels/flow/src/transmit.rs` (the transmit blocks and `TxGraph`, sent by
  `crates/sdr-app/src/ui/sdr_tx.rs` through `crates/sdr-session/src/transmit.rs`).
- **Done:** build steps 1, 2, 3, 5 and 6 below, with the Scope, Spectrum, Constellation, Eye,
  Histogram, Bit raster and Number probes; the SigMF part of step 7; the GNU Radio filters, stream
  tools and sources listed under "GNU Radio parity" below; the analog and digital blocks, the filter
  designer and the SigDigger estimators (part of step 4) under "GNU Radio parity: analog, digital
  and the filter designer"; stream tags, variables with live controls and sub-graphs (the GNU Radio
  engine parity); every decoder as a block, "Open as flowgraph" for the simple decoders, file sinks,
  the time probe, and the trellis (Viterbi, BCJR), LDPC and polar decoders; "Run on marked signal"
  off the UI thread; probes inside DMR, AIS, DVB-T and DAB; FFSK opened as a flowgraph; "Inspect in
  flowgraph" with the CMA equaliser and symbol recorder; script blocks; the coherent CPM
  demodulator, the tag-steered header/payload demux, the FFT channel filter and the polyphase
  channelizer; the long tail of step 8: impairment blocks, the generic OFDM receiver, wavelet
  denoising, UDP, TCP and ZeroMQ PUB sinks, and the per-instance sample-rate hook; the transmit
  blocks behind the transmit gate (build step 9).
- **Tests:** `sdr-ch-flow` `conformance`, `runs_in_topological_order`, `rejects_bad_graphs`,
  `two_block_chain`, `afsk1200_example_decodes_the_aprs_test_frame`, `nfm_example_plays_audio`,
  `settings_round_trip_and_live_parameters`, `qpsk_example_locks_on_a_synthetic_signal`,
  `demod_and_filter_blocks_run_in_a_graph`, `access_code_descrambler_differential_and_packing`,
  `viterbi_corrects_a_known_stream`, `reed_solomon_and_crc_check`, `filters_pass_and_stop_where_set`,
  `stream_tools_give_the_expected_samples`, `signal_noise_and_file_sources`,
  `two_inputs_and_the_number_probe`, `pll_locks_on_an_offset_carrier`,
  `ctcss_squelch_opens_on_its_tone`, `constellation_decoder_round_trip`,
  `cpm_demod_gmsk_and_four_level`, `header_payload_demux_splits_frames`,
  `filter_designer_meets_the_spec`, `baud_estimator_and_x4`, `new_blocks_rates`, `old_saved_graph_loads_unchanged`,
  `tags_travel_with_the_samples`, `variables_retune_only_the_blocks_that_use_them`,
  `sub_graph_runs_like_its_blocks_inline`, `burst_to_pdu_cuts_tagged_bursts`,
  `wpcr_recovers_the_bits_of_a_burst`, `il2p_decodes_a_frame_with_errors`,
  `grc_import_maps_blocks_and_reports_the_rest`, `yaml_reader_reads_grc_shapes`,
  `decoder_block_feeds_two_decoders_from_one_receiver`, `opened_aprs_decodes_as_the_decoder`,
  `opened_ism_front_end_decodes_as_the_decoder`, `opened_receivers_play_as_the_radio`,
  `opened_pocsag_decodes_as_the_decoder`, `opened_rtty_decodes_as_the_decoder`,
  `opened_ais_decodes_as_the_decoder`, `opened_adsb_decodes_as_the_decoder`,
  `opened_apt_decodes_as_the_decoder`, `opened_graphs_check_and_name_real_decoders`,
  `real_aprs_recording_through_opened_graphs`, `real_ism_recording_through_opened_graph`,
  `real_adsb_recording_through_opened_graph`, `real_apt_recording_through_opened_graph` (golden),
  `protocol_blocks_decode_their_input`, `file_sinks_write_raw_and_wav`,
  `time_probe_triggers_on_level_edge_and_tag`, `trellis_decoders_on_the_7_5_code`,
  `ldpc_corrects_a_wrong_bit`, `polar_decodes_the_pbch_code`,
  `expr::tests::arithmetic_and_variables`, `opened_ffsk_decodes_as_the_decoder`,
  `script::tests` (also an endless loop, a large allocation and the sandbox), `equaliser::tests`,
  `channelize::tests`, `cpm::tests`, `header_payload_demux_on_tagged_samples`, `impair::tests`,
  `ofdm::tests`, `wavelet::tests`, `net::native::tests`, `asks_the_host_for_its_receiver_rate`,
  `transmit::tests` (`sink_refuses_a_protected_band_in_every_mode`, `sink_refuses_an_amateur_frequency_without_the_licence`,
  `nothing_goes_out_without_enable_and_the_click`, `sink_passes_the_samples_when_the_gate_allows`,
  `tx_graphs_are_checked`); `sdr-plugin-api` `probe::tests`, `decimation_follows_the_instance_then_the_plugin`;
  `sdr-session` `a_channel_asking_for_its_rate_gets_it_and_a_new_rate_when_its_settings_change`;
  `eye_probe_only_when_on` (AIS, DMR), `cell_probe_shows_the_constellation_only_when_on`
  (DVB-T), `symbol_probe_shows_dqpsk_only_when_on` (DAB); `sdr-app` `wire::tests` (the marked run's
  messages); `sdr-dsp`
  `design::tests`, `constellation::tests`, `baud::tests`,
  `sync::tests::pfb_clock_sync_finds_the_symbol_centres`,
  `filter::tests::feed_forward_agc_never_overshoots`, `crc::tests`, `packet::tests`, `sync::tests`,
  `filter::tests`, `fsk::tests`; `sdr-app --test ui_render`
  `flowgraph_runs_the_nfm_example_on_the_demo`, `flowgraph_opens_a_decoder_as_blocks`.
- **Deviations:** the Number probe of the first version became an Eye probe; a Number probe came
  back later. The engine does not line up inputs: a block with two inputs keeps what one input has
  ahead until the other catches up, and the build refuses two inputs at different rates. One Audio
  out per graph. No Null sink: an output may stay unconnected. Message ports are not a port type of
  their own: a packets port carries PDUs, and the tags on a frame are its metadata. Tags move
  through a block in proportion to its output (filter delay is not counted). A .grc placeholder
  has no ports, so its connections are left out (the report says so). IL2P's CRC trailer is not
  read. The OFDM receiver corrects only the fractional carrier offset (within half a carrier: a
  whole-carrier offset needs a preamble it does not know), uses one constellation on every data
  carrier and takes pilots that carry 1.
- **`shortcut:` limits in the code:** Wavelet denoise transforms each block on its own, periodic
  at its ends, so a step at a block's edge leaks a little into the block. The time probe takes its traces sample for sample and
  drops what one has beyond the others in a run. The YAML reader knows what .grc files use: no anchors,
  tags or quoted text over several lines.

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
{ "blocks": [{ "id": "lp", "kind": "low_pass", "params": { "cutoff_hz": "cut * 2" }, "pos": [190, 40] }],
  "edges": [["iq", 0, "lp", 0]],
  "variables": [{ "name": "cut", "value": 2500, "control": "slider", "min": 500, "max": 5000 }] }
```

- A block has a unique `id`, a `kind`, `params` (numbers, or a choice's name) and a canvas `pos`.
  An unset parameter takes the kind's default.
- An edge is (from block, output port, to block, input port).
- `variables` is left out when there are none, so a graph saved before variables existed loads and
  saves back byte for byte.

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
- **Stream tags:** each port's buffer carries tags (`at`, `key`, `value`), `at` being the item
  (sample, bit or frame) in this run. After a block runs, the engine copies its first input's tags
  onto its outputs at the same place in proportion (halfway in, halfway out), as GNU Radio does; an
  output with nothing this time keeps them (at most 256) for its next item; tags on samples do not
  go onto frames. Blocks that read tags and make their own (Burst to PDU, Wpcr, IL2P) opt out. A
  packets port is the message port: each frame is a PDU and the tags at its index its metadata,
  which Text out shows after the frame.
- **Tag makers:** Squelch tags `burst` (its level in dB) where it opens and `burst_end` where it
  closes; Access code's second output passes the bits with a `sync` tag (bits wrong) on the first
  bit after each match; Wpcr tags each burst's first bit with `burst` (its baud) and `length`; IL2P
  tags each frame with `corrected` (bytes Reed-Solomon fixed). An end tag marks the first item
  after a burst.
- **Variables:** a variable has a name, a value (a number, text, or an expression of other
  variables) and a control: a slider (min, max), a choice (its options) or an entry. A number
  parameter given as text is an expression (plain arithmetic as in Python: `+ - * / // % **`,
  brackets, `pi`); a choice parameter given a variable's name takes its value. Before a graph is
  built it is `resolve`d: variables worked out and put into the parameters. Changing a variable
  rebuilds only the blocks whose worked-out parameters changed, so the rest keep their state.
- **Sub-graphs:** a block of kind `hier` holds a whole graph in its `graph` parameter. Its `pad_in`
  and `pad_out` blocks (with a port type, in the order of the list) are its ports and its variables
  are its parameters: the block's other parameters set them, as expressions of the outer graph's
  variables. `resolve` puts the sub-graph's blocks in place of the block, named `block/inner`, and
  wires them through the pads, so the engine never sees one. Sub-graphs may nest 8 deep. A graph
  with pads cannot run on its own.

## Special blocks

- **Receiver IQ** is the source: it decimates the channel's IQ by an integer factor to the rate
  asked for. The plugin asks the host for the highest rate a Receiver IQ in the graph wants
  (`sample_rate_for`, at least 48 kS/s), so the host's decimator does most of the work; callers
  that plan without the graph (the scanner, the Decoder block) still take at most 2.5 MS/s.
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

- Access code turns a match straight into a frame of fixed length on its first output; its second
  output carries the bits with a `sync` tag, for Burst to PDU.
- Each block has a unit test with known output: the access code with one bit wrong found and with
  two not, the G3RUH impulse response (bits 0, 12 and 17), Viterbi through 12 flipped coded bits,
  Reed-Solomon with 8 bad bytes of 16 parity and failing at 9, each CRC on the catalogue check
  value of "123456789".

## Burst blocks (with tags)

| Group | Block | What it does |
|---|---|---|
| Bits | Burst to PDU | The items from a start tag (`burst` by default) to an end tag (`burst_end`, not included), or a `length` tag's count at the start, or Length, become one frame; bits may be packed MSB or LSB first. The start tag goes with the frame. |
| Bits | Wpcr | Whole-packet clock recovery on each tagged burst of real samples: slice at the middle of the two levels, take the symbol rate from the lowest strong peak in the spectrum of the transitions (harmonics lie above it) and the clock phase from that bin, keep one slice per symbol. For on-off and FSK bursts whose rate is not known. Its output rate is the input's (nominal). |
| FEC | IL2P | Sync word 0xF15E48 (one bit wrong, either polarity), the 13-byte header with 2 RS parity, then payload blocks (247 or, with max FEC, 239 bytes, 2 to 8 or 16 parity, larger blocks first), each RS-corrected and descrambled (x^9 + x^4 + 1 from 0x1F0); header type 1 becomes AX.25 addresses, control and PID, type 0 carries the AX.25 frame. Out as AX.25 frames for Text out. |

- Squelch ➡ Complex to real (magnitude) ➡ Wpcr ➡ Burst to PDU (pack MSB first) ➡ Text out (hex)
  reads an on-off burst at an unknown rate.
- Tests: Burst to PDU over two runs with end and length tags; Wpcr on a noisy burst at 9.7 samples a
  bit gives back all 80 bits and the baud within 1.5 %; IL2P with byte errors in header and payload,
  normal and max FEC, both polarities, and a header with too many errors giving nothing.

## .grc import (step 6)

- `import_grc` reads a GNU Radio Companion file (the YAML of GNU Radio 3.8 and later) with a small
  YAML reader: block maps and lists, flow lists and maps, quoted and plain scalars, block text.
- `variable`, `variable_qtgui_entry` and `parameter` become entry variables, `variable_qtgui_range`
  a slider (start, stop), `variable_qtgui_chooser` a choice (its options).
- A table maps GNU Radio ids (or id and type, as `analog_agc_xx:complex`) to our kinds with their
  parameters: a number (with a scale, as `tau` to µs), a choice by value, text, or a fixed value.
  Number parameters stay expressions of the variables, so a slider in the .grc stays live here; a
  plain number stays a number; one that is not plain arithmetic (`firdes.low_pass(…)`) is left at
  its default and reported. Throttle and copy are wired through, null sinks dropped, `bypassed`
  blocks wired through, `disabled` ones left out and reported.
- A block with no match becomes a placeholder holding its GNU Radio id; its connections are left
  out; the report lists it and the graph cannot run until it is replaced or deleted.
- The tab has 📂 Import .grc…; the report shows on the right. Tested with a hand-written .grc.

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
| Inspect | Baud estimator (FAC, nonlinear), x² x⁴ x⁸, Cyclostationary, Drift inspector, Power inspector | `baud::BaudEstimator`, `cyclo::{power_line, strongest}` |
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
- **Header/payload demux** works on frames (after Access code); **Header/payload demux (tags)**
  works on samples, steered by stream tags (see "Inspect, scripts and channels" below).
- **Baud estimator:** FAC averages the FFT autocorrelation over windows, takes out the frequency
  offset's turn per lag and finds its first zero by interpolation; nonlinear finds the strongest
  line of |x[n] − x[n−1]|² averaged over windows (the lowest of equal harmonics, for square
  pulses). One estimate per N samples, 0 when there is none. **x², x⁴, x⁸** keep the magnitude.
- **Cyclostationary** gives x[n]·x*[n − lag]; its spectrum has lines at the cycle frequencies (the
  symbol rate and its multiples), which a carrier offset does not move. **Drift inspector**: once per
  N samples the line of x, x², x⁴ or x⁸ (averaged over about 8 sub-windows, 12 dB above the bins 4
  to 32 away on its higher side) over the power, 0 Hz when there is none. **Power inspector**: the
  mean power in dBFS once per N samples. The analyser uses the same lines (`sdr_dsp::cyclo`) for
  Identify's PSK order, carrier offset and cycle frequency.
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

## Decoders as blocks

- **Decoder** runs any registered decoder (every channel plugin but the flowgraph) through the
  channel interface. The host hands the flowgraph the decoders when it registers it
  (`sdr_ch_flow::register(reg, decoders)`). The block decimates as the host would for that decoder
  (the largest integer factor that keeps its lowest rate, or the smallest that reaches its
  highest), passes the decoder's events on unchanged, so they show in its usual views, and gives
  its sound (stereo as the mean) on its real output at the decoder's audio rate. Its settings are
  the decoder's JSON settings. A rate below the decoder's lowest stops the build with the block's
  name. The palette lists each decoder by name.
- **Protocol halves** of the simple decoders, each the decoder's own code made public so the
  plain decoder runs on it too: APRS from AX.25 frames (`parse_frame`, telemetry book), AIS from
  HDLC frames (`frame_bits`, `decode`, `to_nmea`), POCSAG from bits (`PocsagBits`: either
  polarity), RTTY from a one-bit-long mark-minus-space level (`RttyLevels`), ADS-B from the
  magnitude at 2 MS/s or more (`Adsb::process_magnitude`), NOAA APT from the subcarrier's envelope
  at 4160 words/s (`Apt::push_words`, `line_event`) and ISM devices from on/off levels
  (`OokLevels`: the pulse trains and protocol rows of the decoder; no strength, so `rssi_db` 0).
- **Open as flowgraph** (`decoder_graphs`, `examples/open/*.json`; the 🔀 button on the decoder
  cards and Examples ⏷): APRS (FM, AFSK tones, clock, NRZI, HDLC), the 433 MHz OOK front end
  (magnitude, a 4 µs smoothing, a threshold with hysteresis set by a `pulse_level` slider, and a
  time probe on both), NFM, AM and USB receivers, POCSAG 1200 (FM, a one-bit matched filter,
  clock, slicer), RTTY 45.45 Bd 170 Hz (FM, a one-bit average), AIS channel A (shift, low-pass,
  decimate, FM, clock, NRZI, HDLC), ADS-B (magnitude) and NOAA APT (FM, Hilbert, shift by 2400 Hz,
  low-pass, magnitude, resample to 4160 Hz). Each has a test that it decodes what the plain
  decoder decodes from the same synthetic signal: the same APRS packet, ISM device, pages, AIS
  message (its NMEA too) and aircraft, the RTTY text, as many APT lines within one, and the same
  1 kHz tone from the receivers.
- **On real recordings** (`testdata/golden.sh`, `real_*_through_opened_graph(s)`, ignored without
  the files): APRS gives as many packets as the APRS decoder on the same IQ (82 and 69, all of
  them); the ISM OOK front end reads the PT2262 code of URH's capture with its pulse level at 0.7;
  ADS-B reads as many messages as the decoder (320) with its one aircraft; APT locks 1520 lines
  where the decoder locks 1497; the NFM, AM and USB receivers play the APRS audio at a sane level,
  clean enough for the APRS demodulator to read every frame back. POCSAG, RTTY, FFSK and AIS have
  no openly licensed recording yet (`testdata/README.md`).
- **Deviations:** the opened graphs use one zero-crossing clock where AIS runs six bit-clock
  phases, a fixed threshold where the ISM front end tracks the noise floor and the burst's peak,
  and no DC removal after AIS's FM; they are for seeing and changing each step, the decoders stay
  the more sensitive.

## Sinks and the time probe

- **File sink** (complex) and **File sink (real)** write every sample as raw 32-bit floats (I and Q
  interleaved) or a 32-bit float WAV (2 or 1 channels) at the port's rate; a new file each time
  the block is built; the WAV header is brought up to date about once a second and when the graph
  stops. A failed write stops the sink and says so once in Text out. Desktop only.
- **Time probe:** 1 to 4 real traces (its inputs follow Traces), the last N points each. Free:
  sent 15 times a second. Level: when the first trace crosses the level on the chosen edge; tag:
  on a sample of the first trace with that tag. The trigger point sits after the "before" share,
  and a trigger is taken at most 15 times a second. `flow_probe` `{probe: "time", trigger, level,
  pre, points: [[…], …]}`; the tab draws the traces in colours with the level and the trigger
  point dashed. The engine reads each block's ports from `ports()`, so a block's port count may
  follow its parameters.

## FEC on a code the user gives

- **Trellis decoder (Viterbi)** and **(BCJR)**: the trellis as a finite-state machine, GNU Radio's
  way: inputs per step (a power of two), and per state and input (state 0's inputs first) the next
  state and the output symbol, sent as `bits` soft values, MSB first. Branch metrics are
  correlations. Viterbi streams: after each run it traces back from the best state and gives out
  all but the newest `depth` steps. BCJR is max-log-MAP on blocks of steps with the start and end
  states unknown, a soft value per input bit out (> 0 is 1). The default is the K = 3 (7, 5) code.
- **LDPC decoder:** normalised min-sum (0.75) on any parity-check matrix given as each check's bit
  positions; N soft bits per codeword; the first K bits out once every check holds, else nothing.
- **Polar decoder:** `sdr_dsp::polar` (the 5G code as on the PBCH: N at most 512, repetition
  only), successive-cancellation list decoding, the CRC-24C (or none) choosing the path; a K and E
  it does not support stop the build (`Polar::try_new`).
- Tests: the (7, 5) code through noise with every 37th coded bit wrong comes back exactly through
  Viterbi and with at most 2 of 400 signs wrong through BCJR; Hamming (7, 4) as checks corrects a
  weak wrong bit; the PBCH code (K 56, E 864) decodes through noise of σ ≈ 0.75 and noise alone
  passes no CRC.

## Inspect, scripts and channels

| Group | Block | What it does |
|---|---|---|
| Sync | CMA equaliser | Godard's constant-modulus algorithm (p = 2): y = wᴴx once per 1 or 2 samples a symbol, w += μ·x·e* with e = y(R² − \|y\|²). Blind, so it works before the carrier is locked; a Costas loop follows. Taps that blow up start again from a centre spike. |
| Probes | Symbol recorder | Records N symbols (bytes), sends the latest 1024 as a raster while it records and all of them as text (one hex digit each) once full; the tab saves them. |
| Math, Bits | Script (samples), Script (bits) | A Rhai function on each run's input (`x`, `rate`, `state`); the last value is the output. |
| Filters | Frequency-translating FFT filter | Shift, overlap-save low-pass (`FftFilter`), keep 1 in N. |
| Filters | Polyphase channelizer | N outputs at rate/N, channel k centred on k·rate/N (the upper half negative): branch p sums h[rN + p]·x[n − rN − p], one inverse FFT over the branches. The prototype is a Blackman low-pass to the channel edge, K taps a branch. Its output count follows its parameter (as the time probe's inputs do). |
| Demod | CPM demod, coherent (trellis) | Viterbi on the CPM trellis: for h = k/p the phase takes 2p values (multiples of π/p); a state is that phase and the last L − 1 symbols; each branch is the waveform of its symbol from there (rectangular, raised-cosine or Gaussian pulse over L symbols), and its metric the correlation with the input. Each survivor tracks the carrier's phase (a tenth of its branch's error per symbol). Needs a whole number of samples a symbol and the symbol clock lined up (an offset parameter); out comes one level per symbol, traceback symbols late. At most 8192 branches. |
| FEC | Header/payload demux (tags) | A trigger tag starts a header of fixed length on output 1; the payload follows on output 2, its length from a length tag (on the trigger or in the header) times the scale, else a fixed length, cut short by an end tag (0: up to the end tag). The trigger tag goes on the header's first sample, `packet_len` on the payload's. |

- **Inspect in flowgraph** (Identify): `inspector(measurements)` builds the graph from what was
  measured: PSK when there is a PSK order (shift by the carrier offset, complex AGC, RRC, symbol
  sync, CMA, Costas, constellation decoder, repack to symbols; constellation and spectrum probes),
  2-FSK when there is a shift (shift to the middle of the two tones, FM, one-symbol average, clock,
  slicer; eye and histogram), else on/off (magnitude, average, DC block, clock, slicer; scope and
  histogram), each ending in a symbol recorder; the rate is 16 times the baud or twice the width.
  The tab runs it at once on the captured IQ.
- **Script blocks** use Rhai, picked because it is MIT/Apache-2.0, pure Rust, builds for wasm32 and
  has no file or network access of its own; modules (`import`) and `eval` are off and `print` goes
  nowhere. Limits per call: a time limit (a parameter, 50 ms by default, checked every 1024
  operations), arrays of 1 M elements, strings of 1 M characters, maps of 16 k entries, 256
  variables, 64 functions and 32 call levels. A failed call says why once in Text out, and the block
  passes nothing until the graph is rebuilt. What a call declares is dropped after it; `state`
  stays. Rhai's string type adds `+` impls on `String`, so in crates that link it `s + &t` must be
  written `s + t.as_str()`.
- **Probes inside decoders** (`sdr_plugin_api::Probe`): a decoder keeps a probe, off until its
  settings say `probes` (or a `{"probes": …}` update, which leaves the other settings alone), and
  builds the probe's input only while it is on. It sends `decoder_probe` events shaped like
  `flow_probe`, which the decoder card draws with the flowgraph's probe painter: DMR and the other
  4FSK modes the eye of the filtered discriminator (4FSK has no IQ constellation), AIS the eye of
  each channel's discriminator, DVB-T the equalised data cells (one in 8) before the demapper, DAB
  the DQPSK symbols (one carrier in 8) before deinterleaving.
- **Run on marked signal** goes through `EngineHandle::run_flow` as `mix` does: a thread on the
  desktop, a `Flow` message to the radio worker in the browser (the IQ lifted into a block); the
  result keeps each probe's last view and the latest 500 other events.

## Impairments, OFDM, wavelets and sockets (step 8)

| Group | Block | What it does |
|---|---|---|
| Impairments | Add noise | Complex Gaussian noise at a set RMS level in dBFS (seeded, as the Noise source). |
| Impairments | Frequency offset | Mixes by an offset that moves by a set number of Hz a second (a linear drift). |
| Impairments | Sample-rate offset | Reads the input `1 + ppm·10⁻⁶` samples apart by 4-point Lagrange interpolation: a fast clock gives fewer samples and every tone and symbol rate higher. The rate stays nominal. |
| Impairments | IQ imbalance | I + j·g·(Q cos φ + I sin φ), then a DC offset: the mirror image sits at the textbook ratio \|1 + g·e^{jφ}\|² / \|1 − g·e^{jφ}\|² below the signal. |
| Impairments | Multipath | A tapped delay line: tap k (complex) is the echo k samples late (`Fir`). |
| Demod | OFDM receiver | FFT size N, cyclic prefix L, carriers and pilots as lists and ranges (`-26..-1, 1..26`), one constellation for the data carriers. Timing and the fractional carrier offset from the cyclic prefix's correlation (`acf::ofdm_cp_ml`) over 8 symbols, measured again every 64 so a clock a little off is followed; the FFT window starts L/4 early (its phase ramp undone); the channel from the pilots (each carries 1), magnitude and phase each interpolated in a straight line between them. Out: each data carrier's equalised symbol, lowest carrier first, and the index of its nearest point. |
| Filters | Wavelet denoise | Periodic DWT of each block (Haar, Daubechies 4-tap db2 or 8-tap db4, up to 10 levels), soft thresholding of the details at the universal threshold σ·√(2 ln N) times a factor, σ the median of the finest details over 0.6745, then the inverse. |
| Output | SDRangel remote sink | Complex IQ to SDRangel's Remote input source over UDP, as SDRangel's Remote sink sends it (`plugins/channels/flow/src/remote.rs`): frames of 128 datagrams of 512 bytes, each an 8-byte header (frame number u16, block number u8, 2 bytes and 16 bits a sample, filler) and 504 bytes; block 0 holds the meta data (centre frequency Hz u64, rate u32, sample bytes and bits, 128 original and N recovery blocks, device and channel index 0, time s and µs, CRC-32 of the rest), blocks 1–127 hold 126 samples each as 16-bit little-endian I, Q. After them N recovery blocks (`fec`, 0–128, default 8) from CM256's Cauchy code over GF(256) with polynomial 0x14D: recovery row k is the sum over original blocks j of ((j ⊕ 128) / ((128 + k) ⊕ j)) × block j, row 0 plain parity, so SDRangel rebuilds a frame from any 128 of its blocks. `freq_hz` is the centre frequency SDRangel shows; the rate is the port's. Sent from the socket sinks' thread and queue; desktop only. Tests: `remote.rs` `field_and_crc_match_cm256_and_zlib`, `fec_recovers_lost_blocks` (16 blocks lost, the meta data among them, all rebuilt; 17 too many), `net.rs` `sdrangel_sink_sends_remote_frames`. |
| Output | UDP sink, TCP sink, ZeroMQ PUB sink | Samples as little-endian 32-bit floats (I, Q), bits one a byte, frames as they are: UDP in datagrams of at most 1472 bytes (each frame its own), TCP as a client stream, ZeroMQ PUB bound to an endpoint (each run's samples one message, each frame its own). A thread of the sink's own resolves, connects or binds once the first samples come (never when the graph is only checked or built) and sends from a queue of 64; what does not fit is dropped and said once in Text out, as is a failure, after which the sink stops. Desktop only: the browser build refuses them. |

- **Sample-rate hook:** `RxChannelPlugin::sample_rate_for(settings)` gives the rate one channel
  wants; `sdr_plugin_api::decimation` plans every channel (session, offline decode, scanner,
  Decoder block): the largest factor that keeps that rate, else the plugin's `max_sample_rate` and
  `min_sample_rate` as before. The session plans again when a channel's settings change and
  makes it anew at the new rate when the factor moves.
- **ZeroMQ** is the `zeromq` crate (zmq.rs, MIT, pure Rust, no C library) on a one-thread tokio
  runtime, desktop only.
- Tests: noise within 0.2 dB of its level; a 1 kHz offset and a 200 Hz/s drift measured; 1000 ppm
  gives 0.1 % fewer samples and a tone 0.1 % higher; the IQ image within 0.2 dB of the textbook
  ratio and the DC exact; an impulse through the taps; a synthetic OFDM signal (64 carriers, 52 in
  use, 4 pilots, QPSK) through an echo, a 0.2-carrier offset and noise 20 dB down read with no
  symbol wrong across a re-timing; the three wavelets orthonormal with perfect reconstruction and
  a noisy sine with a step cleaned by over 8 dB; UDP datagrams and frames, a TCP sink that connects
  only once it runs and says once when nobody listens, and a ZeroMQ subscriber that gets a frame.

## Transmit blocks (behind the transmit gate)

| Block | What it does |
|---|---|
| Transmit signal | `sdr_txmodes::parse` on its text and `sdr_txmodes::Generator` at its rate and level (0.7): every signal the Transmit tab sends, the encoders and modulators reused as they are. Paced like the other sources; silence once a message ends. |
| AM modulator | real ±1 → `level · ½ (1 + depth · x)`, the Transmit tab's AM (depth 0.9). |
| FM modulator | real ±1 → a carrier at `level` whose phase moves `2π · deviation · x / rate` a sample. |
| Radio sink | complex in, nothing out. On a receiver it drops what reaches it and says once in Text out that it did not transmit. At most one per graph. |

- **No block can transmit.** A channel has no radio to write to; the flowgraph plugin never sees a
  `TxDevice`. `TxGraph` runs a graph whose one Radio sink is fed at the transmit rate, paced by
  empty IQ, and gives what reaches the sink (I and Q held to ±1) as a sample source; it refuses
  Receiver IQ (the HackRF cannot receive while it sends) and a sink fed at another rate.
- **Width and length for the gate:** Transmit signal straight into Radio sink gives its signal's
  width (40 dB down, as the Transmit tab measures it) and a message's own length; any other graph
  counts the whole sample rate as its width, as an IQ recording does, and runs for the tab's Length.
- **The one way out:** the Transmit tab's `flow:FILE` signal (filled in by the Flowgraph tab's
  📶 Send graph…, which saves the graph as `transmit-graph.json` in the settings folder) builds a
  `TxGraph` and hands its `fill` to `Engine::transmit`, so `sdr_session::transmit::Transmitter`
  applies everything it applies to any signal: the protected bands in every mode, `sdr_core::tx::check`
  with the licence (SRD or amateur, and the callsign), the gain cap from the power limit, the duty
  cycle, Enable transmit (never saved), the click on Send, the timeout, ON AIR with Stop, the log
  and the dry run. Loading, opening or running a graph never sends; assistants cannot reach Send.
- **Deviations:** the AM and FM modulators work sample by sample with no band-limiting or
  pre-emphasis of their own (the Transmit signal block's voice modes have them); a graph built from
  them counts the whole sample rate, so the gate errs wide. `rustsdr transmit-sdr --signal flow:PATH` sends a saved
  graph through the same gate.

## Receiver graphs never transmit

- On a receiver, Radio sink drops its input; no block writes to a radio.
- The socket sinks send data to other programs over the network, never to a radio.
- A flowgraph counts as the receiver's decoder: starting one stops another decoder on that radio,
  and the radio is put back when it stops.

## The tab

- Left: the palette in groups. Middle: the canvas (egui painter), with blocks as boxes, ports as
  dots coloured by type and edges as curves. Right: the selected block's parameters and the Text
  out lines.
- Drag a block to move it; drag from an output dot to an input dot to connect (a new edge replaces
  the old one into that input); click an input dot to disconnect; Delete or 🗑 removes a block.
- Probes draw inside their own box.
- Right panel: the selected block's parameters (a number parameter's x= turns it into an
  expression of the variables; a choice may name a variable), the Variables with their live
  controls (➕ Variable; name, control, slider ends or options), the .grc import report and the
  Text out lines.
- The Sub-graph group has Pad in, Pad out and 📂 Graph as block…, which adds a saved graph as one
  block; its variables show as the block's parameters.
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
4. **SigDigger estimators and inspectors:** FAC and nonlinear baud estimators, the x²/x⁴/x⁸
   blocks, the cyclostationary block, and all of them in the analyser so Identify says "QPSK at
   2400 Bd" (done); "Inspect in flowgraph" opens PSK/FSK/ASK inspector graphs pre-filled, with a CMA equaliser
   and a symbol recorder (done).
5. **Bits and FEC blocks** (done): access-code correlator, descrambler (G3RUH and LFSR), pack/unpack,
   differential decoding, Viterbi, Reed-Solomon, CRC-16/32, IL2P, burst clock recovery (Wpcr) and
   "Burst to PDU": enough to build a packet decoder for an unknown telemetry signal.
6. **.grc import:** a YAML reader, a GNU Radio id mapping table, an expression evaluator for
   parameters and a report of what was skipped (placeholders block Run). Done.
7. **Files and time window:** a SigMF reader in `plugins/devices/file` (done: File source); "Run on marked signal" over
   IQ marked in the waterfall, as fast as possible (done: the box mixed to 0 Hz at up to 2.5 MS/s
   and run through `Flow` on its own thread, or in the browser's radio worker, as `engine::mix` runs).
8. **Long tail, in value order:** frequency-translating FFT filter and polyphase channelizer,
   channel-impairment blocks for testing decoders, drift and power inspectors, generic OFDM,
   wavelets, socket/ZeroMQ outputs (desktop only), and a per-instance sample-rate hook in
   `sdr-plugin-api`. Done.
9. **Transmit path (TRANSMISSION.md):** modulators, encoders and a radio sink, sent only by the
   Transmit tab through the transmit gate (`crates/sdr-session/src/transmit.rs`). Done (above).

Ported code goes into THIRD_PARTY.md, and each ported block gets a unit test against a synthetic
signal.
