# How RustSDR's screens are laid out

Rules for every screen, so the app reads the same everywhere. A new screen or a change to one follows them; a screen that breaks one is a bug.

## 1. Start from what the person wants to do

- Name places and actions by the goal, in plain words: "See aircraft overhead", "Measure an antenna", not "ADS-B" or "VNA". Put the technical name second, in the description or hover.
- Where a screen offers several ways in, list them as journeys: "I want to…" cards that each open what is needed and go straight there (the start page is the model).
- A journey that needs a radio opens one by itself: the first free radio, else the demo radio, and says which.

## 2. Every screen answers three questions at a glance

1. **What is this?** A title and at most one short line under it.
2. **What can I do here?** One primary action, drawn as the strongest button (accent colour). Other actions are plain buttons or links.
3. **What is happening now?** Status sits next to what it describes (a decoder's lock under its Start button, not in a corner), in words first and numbers second: "Receiving · 18 dB SNR".

## 3. Group by task, most used first

- Sections are named by what they are for ("What you hear", "Tuning"), with `theme::section` or `theme::section_help`.
- Order: the controls people use every time, then the ones they use sometimes. Never alphabetical, never in code order.
- Related controls sit together on one line or in one card; unrelated ones are separated by a section.

## 4. Show the main controls; keep the rest a click away

- The app has a **Simple** and an **Advanced** mode (the switch at the bottom of the rail; `theme::advanced()`).
- Settings used now and then go inside `theme::more(ui, "… settings", |ui| …)`: closed in Simple mode, open in Advanced mode. Expert-only views (probes, raw frames, logs) do the same.
- In Simple mode the rail keeps the tools under **More tools**; in Advanced mode they are always in view.
- Nothing is removed by Simple mode: everything is at most one click away.

## 5. Short text; explanations on hover

- No paragraphs on a screen. A section has at most one line of text; the explanation goes in the hover of its ℹ (`theme::section_help`) or of the control.
- Card and list descriptions: one sentence, about 12 words.
- Always give units ("2.4 MS/s", "−62 dBFS", "12 km"), and say numbers in words when it helps ("strong", "too weak to decode").

## 6. Empty, waiting and error states lead somewhere

- An empty list says why it is empty and offers the next step as a button: "No ships heard yet. Ships within 20–40 km of the coast appear here." plus "Try the demo radio".
- Waiting says what it waits for: "Listening for FreeDV on 7.174 MHz…".
- An error says what happened, why, and what to do, with the button that does it (Retry, Install, Open settings).

## 7. The same thing looks the same everywhere

- Cards: `theme::card()`. Clickable cards: `theme::clickable`. Search: `theme::search_field`.
- Start/Stop: Start is the accent button, Stop is red, in the same place on every decoder.
- Colours: red only for Stop, errors and transmit; amber for warnings; green for "working"; the accent for the one primary action.
- Icons come from the bundled fonts (`tests/glyphs.rs` checks), one icon per idea across the app.

## Checking a screen

Render it (`RUSTSDR_SHOTS=<folder> cargo test -p sdr-app --test ui_render <test>`) in both modes and ask: could someone who has never used an SDR say, within five seconds, what this screen is for and what to press first?
