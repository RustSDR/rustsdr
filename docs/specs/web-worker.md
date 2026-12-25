# Design: DSP in a Web Worker (browser build)

## Status
Built, and the default: the browser runs the engine in a worker unless the page is opened with
`?noworker` (or the worker does not start), when it steps the engine in the page's frame loop as
before. `EngineHandle` (`crates/sdr-app/src/engine.rs`) picks one at start; the page side and the
worker loop are in `engine/web.rs`, the messages in `engine/wire.rs`, and the worker binary is
`src/bin/sdr-worker.rs` (Trunk: `data-type="worker" data-loader-shim` in `index.html`, a classic
worker that loads the module with `importScripts`).

## Why
In the browser the session, the decoders and every radio job run on the UI thread, between frames.
A slow decoder step or a long frame (a big waterfall, a dialog) makes the other wait: audio drops,
a WebUSB radio's buffers overflow, and wide rates (a HackRF at 10 MS/s or more) do not keep up.

## Shape
- A second build of the same crate runs in a dedicated Web Worker (Trunk builds a worker binary with
  `data-type="worker"`). It owns the `Engine` and the `Loans` and loops like the desktop's `dsp` thread:
  take messages, poll loans, step the job, step the engine, post events, wait about 5 ms
  (built with `setInterval(5)`, which never stacks: a step that overruns delays the next).
- No wasm threads and no `SharedArrayBuffer`: they need COOP/COEP headers on every host that serves the
  page (KNOWLEDGE.md § Threading). Plain `postMessage` with transferable buffers instead.
- The page keeps an `EngineHandle` with the same methods as today; on wasm it posts instead of calling.
  The app code above it does not change.

## Messages
Built as two enums, `ToWorker` and `FromWorker` (`engine/wire.rs`). A batch crosses `postMessage` as a
JS array: a JSON head, then one `Uint8Array` per sample array (spectrum rows, sound, IQ as interleaved
I/Q, file bytes), transferred, not copied. The head keeps `[]` in each array's place and decoding puts
the block back, so `Command` and `Event` keep their serde derives and nothing else needs a format.
The worker posts at most one batch per 5 ms step.

| Page to worker | Worker to page |
|---|---|
| `Cmd(Command)` | `Events(Vec<Event>)` per step, spectrum rows as blocks |
| `Master(gain)` | `Speakers(mix)`: the speaker mix, master volume applied |
| `Speakers`: the page has a sound output | `Iq { to, hz, rate, iq }` for an IQ tap, a channel's IQ, or the history |
| `Sub(kind, on)`: IQ tap by name, channel IQ, recorder, per-receiver recorder, history | `Recorder(mix)`, `Channels(...)` |
| `Play { samples, end }`, `PlayStop`: the page pulls the player ahead and sends its sound | |
| `File { name, bytes }`, `FileGone`: files the user opened, sent before a device list or open | `Job { id, msgs, done }`: a tool's messages, JSON |
| `Job(id, JobSpec)`, `StopJob(id)`, `Live(id, ranges)`: radio jobs | `Usb(Result<DeviceInfo, String>)`: the USB radio is listed, or why not |
| `Usb { vid, pid, serial }`: open the radio the page was granted | `Mixed { id, iq, rate, meas }`: a marked box, mixed down and measured |
| `Mix { id, iq, off_hz, rate, bw }`: mix a marked box | |
| `Flow { id, graph, iq, rate }`: run a flowgraph over marked IQ | `Flowed { id, run }`: its events, or why it cannot run |

Sound goes worker, page, the `cpal` ring: `cpal`'s WebAudio output lives on the page, so a
`MessagePort` straight to an `AudioWorklet` would mean replacing it; the page's `onmessage` runs
between frames, so the sound does not wait for a frame. The page keeps at most about a second of
unread batches; after that it drops spectra (counted in the status bar), as the desktop does.

## What has to change first
- Done (step 3): the closures the handle takes today (`set_tap`, `set_iq_tap`, `set_channel_iq_tap`, `set_recorder`,
  `set_channels_recorder`, `set_player`, `set_history`) cannot cross `postMessage`. Each becomes a
  subscription whose samples come back as messages; the page side calls the same closure on arrival.
  About 30 call sites use them. The page keeps each closure and calls it as its data arrives; the
  call sites did not change. `set_tap` (channel audio) is desktop-only and has no message.
- Done (step 4): every tool that borrows the radio has a `Spec` (`engine.rs`): data the worker builds
  the same job from, and the tool's message type, which derives serde. `EngineHandle::start(spec)`
  returns the tab's stop flag and receiver either way; the desktop builds the job on the spot as
  before. `JobSpec` lists them: the room sweep, the monitor (with its watch list, which the page
  keeps up to date with `Live`), the FM calibration, the Antenna analyser's scalar sweep
  (`ScalarSpec`) and the shared scan engine's `ScanSpec` (DAB,
  DVB-T, cells, FPV, the digital voice survey, the decoders' band scans with each band's settings,
  the FM station list); each scan module has a plan function the spec calls, so the detector
  closures are built inside the worker. The page sends `StopJob` when a tab sets its stop flag.
  A message the page cannot read stops its job and tells the tab. The assistants' jobs and rtl_tcp
  sharing are desktop only, so they keep handing the engine a `RadioJob`.
- Done (step 5): WebUSB. `requestDevice` needs a user gesture on the page, so the page keeps the
  chooser; the worker then finds the same radio with `navigator.usb.getDevices()`
  (`sdr_usb::granted`, by vendor, product and serial number) and starts its driver there.
- Marking: the mix and measurement of a marked box (`engine::mix`), and a flowgraph run over marked IQ
  (`engine::run_flow`), run on a thread on the desktop and in the worker in the browser (the box's IQ goes
  there as a block).

## Order of work
1. Done: worker binary and message loop for `Command`, `Event` and spectra, behind `?worker`; the
   inline engine stays the default.
2. Done: audio, through the page to the `cpal` ring (see Messages).
3. Done: subscriptions for IQ taps, recorders, player, history; files the user opened.
4. Done: `JobSpec` for the radio jobs.
5. Done: WebUSB in the worker; the worker is the default. The inline engine stays behind `?noworker`
   for browsers that cannot run the worker.

## Open questions
- How much a step costs to copy across: events are small, but a wide spectrum every 20 ms and raw IQ
  taps are not; measure before choosing JSON, `postcard` or raw buffers per message.
- Whether Firefox and Safari, which have no WebUSB, still gain enough (demo radio, files) to keep the
  worker on there.
- A marked box is mixed on the worker's thread, so the radio pauses for up to ~0.3 s for the longest
  box; a second worker for such one-off work would avoid it.
