# Design: Flowgraph

A GNU Radio-style flowgraph inside RustSDR: blocks on a canvas, wired by typed ports, run on a
receiver's IQ. Receive-only.

## Implementation status
- **Implemented in:** `plugins/channels/flow` (engine, blocks, examples), `crates/sdr-dsp/src/packet.rs`
  (AFSK tones, zero-crossing clock, NRZI, HDLC, shared with `plugins/channels/aprs`),
  `crates/sdr-dsp/src/{psk,fsk}.rs` (the Meteor PSK and 2-FSK demodulators, shared with `wxsat` and
  `packets`), `crates/sdr-dsp/src/{sync,filter}.rs` (Costas, Symbol sync, FLL band-edge, complex AGC,
  IQ balance, Hilbert, FFT filter), `crates/sdr-app/src/ui/flow.rs` (the tab).
- **Done:** build steps 1, 2 and 3 below, with the Scope, Spectrum, Constellation, Eye, Histogram
  and Bit raster probes.
- **Tests:** `sdr-ch-flow` `conformance`, `runs_in_topological_order`, `rejects_bad_graphs`,
  `two_block_chain`, `afsk1200_example_decodes_the_aprs_test_frame`, `nfm_example_plays_audio`,
  `settings_round_trip_and_live_parameters`, `qpsk_example_locks_on_a_synthetic_signal`,
  `demod_and_filter_blocks_run_in_a_graph`; `sdr-dsp` `packet::tests`, `sync::tests`,
  `filter::tests`, `fsk::tests`; `sdr-app --test ui_render`
  `flowgraph_runs_the_nfm_example_on_the_demo`.
- **Deviations:** the Number probe of the first version became an Eye probe. No v1 block has two
  inputs, so the engine does not yet line up inputs of different lengths. One Audio out per graph.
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
4. **SigDigger estimators and inspectors:** FAC and nonlinear baud estimators and the x²/x⁴/x⁸ and
   cyclostationary spectrum sources (suscan), also in the analyser so Identify says "QPSK at 2400 Bd";
   "Inspect in flowgraph" opens PSK/FSK/ASK inspector graphs pre-filled, with a CMA equaliser
   (sigutils) and a symbol recorder.
5. **Bits and FEC blocks:** access-code correlator, descrambler (G3RUH and LFSR), pack/unpack,
   differential decoding, Viterbi, Reed-Solomon, CRC-16/32, IL2P, burst clock recovery (Wpcr) and
   "Burst to PDU": enough to build a packet decoder for an unknown telemetry signal.
6. **.grc import:** a YAML reader, a GNU Radio id mapping table, an expression evaluator for
   parameters and a report of what was skipped (placeholders block Run).
7. **Files and time window:** a SigMF reader in `plugins/devices/file`; "Run on marked signal" over
   IQ marked in the waterfall, as fast as possible.
8. **Long tail, in value order:** frequency-translating FFT filter and polyphase channelizer,
   channel-impairment blocks for testing decoders, drift and power inspectors, generic OFDM,
   wavelets, socket/ZeroMQ outputs (desktop only), and a per-instance sample-rate hook in
   `sdr-plugin-api`.
9. **Later, only when transmit is opened (TRANSMISSION.md):** modulators, encoders and radio sinks,
   every one behind `sdr_core::tx::check`. None is in the palette now.

Ported code goes into THIRD_PARTY.md, and each ported block gets a unit test against a synthetic
signal.
