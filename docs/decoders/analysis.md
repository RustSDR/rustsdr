# What is this signal?

This tool measures an unknown signal and, if you want, asks an AI model what it probably is and which decoder to use.

## What it is

Many signals look alike in a waterfall: a short burst could be a car key, a sensor, a pager or a data link. *What is this signal?* measures what tells them apart. It waits up to 2 minutes for a signal under the selected receiver to rise 10 dB above the noise (a signal already on is taken at once), records about 1.5 seconds of it and shows:

- **Signal-to-noise ratio:** how far the signal stands above the noise.
- **Bandwidth:** the range that holds most of its power.
- **Symbol rate:** how many pulses or tone changes per second; for PSK, from the baud estimator.
- **PSK order and carrier offset:** the lowest of x², x⁴ and x⁸ whose spectrum has a line gives
  BPSK, QPSK or 8PSK, so the first guess reads like "QPSK at 2400 Bd".
- **Cycle frequency:** the strongest line of the cyclostationary spectrum, a digital signal's
  symbol rate wherever its carrier sits.
- **FSK shift:** the distance between tones, for two-tone signals.
- **Duty cycle:** how much of the time it is transmitting.
- **Pulse and gap lengths:** the most common ones, for on-off signals.
- A close-up spectrum and a first guess at the modulation, made on your computer.
- **Likely signal types:** about 30 known services matched by frequency and shape (ADS-B, AIS, pagers, TETRA, LoRa, GSM, DVB-T and more), each naming the decoder to try.

*Save to My signals* keeps the signal with its waterfall picture, a sound clip and the recording, and opens it in Identify's signal database to name.

If you set it up, an AI model then explains what the signal probably is, how sure it is, and offers to switch the receiver to the right mode or start the matching decoder.

## Where and when to hear it

Anywhere. Use it on any signal you can put a receiver on, in any band your radio covers. It works best on signals that transmit for at least the 1.5 seconds it listens; for short bursts, measure again while the signal is on.

## What you need

- **Any radio RustSDR supports**, or a recording.
- **For the AI explanation (optional):** a model of your choice in Settings › AI analysis. Ollama runs a model on your own computer, free and private. Cloud services (Anthropic's Claude or OpenAI) need an API key, which is stored on this computer only.

## What you will see in RustSDR

First the answer: *Most likely*, the closest entry in the signal database (or the likeliest signal type with how sure it is), with buttons to compare it in the database, save it to My signals or analyse again. With AI set up, its explanation follows, with buttons to apply the suggested mode or decoder. The other matches and the measurements with short explanations and the close-up spectrum are a click away under *More* (always open in Advanced mode). Below about 10 dB signal-to-noise, the numbers get unreliable.

After a measurement, **🔀 Inspect in flowgraph** opens a graph built for what was measured (PSK, FSK
or on/off) and runs it on the captured signal, ending in a symbol recorder you can save.


## Scan

No scan. To find signals first, use the 📶 Band monitor, then measure one.

## Nothing decodes?

- Put a receiver exactly on the signal, with a filter wide enough to hold it.
- Make sure it is transmitting while RustSDR listens. If nothing comes on within 2 minutes, press *Listen again*.
- Get a stronger signal: below about 10 dB the numbers are not reliable.
- Lower the gain if the spectrum shows overload; copies of strong signals confuse the measurement.
- If the AI step fails, check the API key, the model name, or that Ollama is running.
- Treat the AI answer as a hint, not proof.

## Legal and privacy

Measuring a signal does not read its content. Only the numbers (frequency, spectrum shape and pulse timings) are sent to the AI model you choose. Audio and recordings never leave your computer. With Ollama, nothing leaves your computer at all. This is not legal advice.

## Links

- [Signal Identification Wiki](https://www.sigidwiki.com/): a large catalogue of signals with pictures and sounds.
- [Wikipedia: Spectrum analyzer](https://en.wikipedia.org/wiki/Spectrum_analyzer)
