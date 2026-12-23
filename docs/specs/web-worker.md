# Design: DSP in a Web Worker (browser build)

## Status
Steps 1 to 3 are built, behind `?worker` in the page's address; without it the browser still steps the
engine in the page's frame loop. `EngineHandle` (`crates/sdr-app/src/engine.rs`) picks one at start;
the page side and the worker loop are in `engine/web.rs`, the messages in `engine/wire.rs`, and the
worker binary is `src/bin/sdr-worker.rs` (Trunk: `data-type="worker" data-loader-shim` in `index.html`).
Steps 4 and 5 are not built: in the worker, a radio job is dropped with a message, and *Connect a USB
radio…* says to open the page without `?worker`.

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
| `File { name, bytes }`, `FileGone`: files the user opened, sent before a device list or open | |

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
- `run_job` takes a `Box<dyn RadioJob>`. Every job is now a `RadioJob` (no tool borrows the radio from
  a thread any more), so each tool needs a serialisable `JobSpec` and serialisable messages; the job
  itself is built inside the worker from the spec. Detector closures (the band scan's `Detect`) become
  a named detector in the spec.
- WebUSB: `requestDevice` needs a user gesture on the page, so the page keeps the chooser; the worker
  then opens the same radio with `navigator.usb.getDevices()` (WebUSB is exposed to dedicated workers
  in Chromium; to be checked on each supported browser before relying on it).

## Order of work
1. Done: worker binary and message loop for `Command`, `Event` and spectra, behind `?worker`; the
   inline engine stays the default.
2. Done: audio, through the page to the `cpal` ring (see Messages).
3. Done: subscriptions for IQ taps, recorders, player, history; files the user opened.
4. `JobSpec` for the radio jobs.
5. WebUSB in the worker; then the worker becomes the default and the inline engine goes.

## Open questions
- How much a step costs to copy across: events are small, but a wide spectrum every 20 ms and raw IQ
  taps are not; measure before choosing JSON, `postcard` or raw buffers per message.
- Whether Firefox and Safari, which have no WebUSB, still gain enough (demo radio, files) to keep the
  worker on there.
