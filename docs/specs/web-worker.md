# Design: DSP in a Web Worker (browser build)

## Status
Not built. This page is the plan; the browser still steps the engine in the page's frame loop
(`EngineHandle` in `crates/sdr-app/src/engine.rs`, the `wasm32` side).

## Why
In the browser the session, the decoders and every radio job run on the UI thread, between frames.
A slow decoder step or a long frame (a big waterfall, a dialog) makes the other wait: audio drops,
a WebUSB radio's buffers overflow, and wide rates (a HackRF at 10 MS/s or more) do not keep up.

## Shape
- A second build of the same crate runs in a dedicated Web Worker (Trunk builds a worker binary with
  `data-type="worker"`). It owns the `Engine` and the `Loans` and loops like the desktop's `dsp` thread:
  take messages, poll loans, step the job, step the engine, post events, wait about 5 ms
  (`setTimeout`, or a `MessageChannel` ping when a step overran).
- No wasm threads and no `SharedArrayBuffer`: they need COOP/COEP headers on every host that serves the
  page (KNOWLEDGE.md § Threading). Plain `postMessage` with transferable buffers instead.
- The page keeps an `EngineHandle` with the same methods as today; on wasm it posts instead of calling.
  The app code above it does not change.

## Messages
| Page to worker | Worker to page |
|---|---|
| `Command` (already `Serialize`/`Deserialize`) | `Vec<Event>` per step |
| Master volume | Spectrum rows as a transferable `Float32Array` (not JSON) |
| Subscriptions: channel audio, raw IQ, channel IQ, recorder, player, history | The subscribed data as transferable arrays |
| Start a radio job: a `JobSpec` enum (which tool, its plan) and a stop | The job's messages (notes, rows found, done) |

Audio goes straight from the worker to the `AudioWorklet` over a `MessagePort` handed to the worker
once, so it never waits for a page frame.

## What has to change first
- The closures the handle takes today (`set_tap`, `set_iq_tap`, `set_channel_iq_tap`, `set_recorder`,
  `set_channels_recorder`, `set_player`, `set_history`) cannot cross `postMessage`. Each becomes a
  subscription whose samples come back as messages; the page side calls the same closure on arrival.
  About 30 call sites use them.
- `run_job` takes a `Box<dyn RadioJob>`. Every job is now a `RadioJob` (no tool borrows the radio from
  a thread any more), so each tool needs a serialisable `JobSpec` and serialisable messages; the job
  itself is built inside the worker from the spec. Detector closures (the band scan's `Detect`) become
  a named detector in the spec.
- WebUSB: `requestDevice` needs a user gesture on the page, so the page keeps the chooser; the worker
  then opens the same radio with `navigator.usb.getDevices()` (WebUSB is exposed to dedicated workers
  in Chromium; to be checked on each supported browser before relying on it).

## Order of work
1. Worker binary and message loop for `Command`, `Event` and spectra only, behind a build flag; the
   inline engine stays the default.
2. Audio over a `MessagePort` to the worklet.
3. Subscriptions for taps, recorders, player and history.
4. `JobSpec` for the radio jobs.
5. WebUSB in the worker; then the worker becomes the default and the inline engine goes.

## Open questions
- How much a step costs to copy across: events are small, but a wide spectrum every 20 ms and raw IQ
  taps are not; measure before choosing JSON, `postcard` or raw buffers per message.
- Whether Firefox and Safari, which have no WebUSB, still gain enough (demo radio, files) to keep the
  worker on there.
