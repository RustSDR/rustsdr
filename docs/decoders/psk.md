# PSK31 (keyboard chat)

PSK31 is a narrow text mode for live typed chat between radio amateurs, and RustSDR decodes every PSK signal in the passband at once.

## What it is

PSK31 was designed by radio amateurs for keyboard-to-keyboard contacts on shortwave. The carrier keeps its frequency and flips its phase by 180° to send bits, 31.25 times a second. The signal is only about 60 Hz wide, so many stations fit side by side in one 3 kHz receiver. Letters use a code where common letters are short (varicode), so lower-case text is fastest. There is no error correction: noise gives a wrong or missing letter. PSK63 and PSK125 are the same mode at two and four times the speed. QPSK31 and QPSK63 turn the phase in quarter steps and add error correction: each letter bit goes through a convolutional code, so a few wrong steps still give the right letter.

## Where and when to hear it

Listen in USB. Signals sit from a few hundred hertz to about 3 kHz above the dial frequency.

- **20 m, 14.070 MHz:** the busiest PSK area, daytime worldwide.
- **40 m, 7.040 MHz:** evenings across Europe.
- **80 m, 3.580 MHz:** evenings and nights.
- **15 m, 21.070 MHz** and **10 m, 28.120 MHz:** daytime when the bands are open.

## What you need

- **Shortwave reception.** An RTL-SDR needs direct sampling (up to about 14 MHz) or an upconverter. A HackRF also covers shortwave.
- **An HF antenna.** A wire of 10–20 m outdoors.
- No special sample rate is needed.

## What you will see in RustSDR

One line per signal, sorted by audio frequency: the frequency in hertz, the mode (BPSK31, BPSK63, BPSK125, QPSK31 or QPSK63) and the newest text. RustSDR finds each signal in the waterfall, follows it if it drifts, and works out its speed and whether it is BPSK or QPSK by itself (QPSK from the quarter steps in its first letters). A new line appears a second or two after a station starts. A line goes away about 8 seconds after its signal stops. Noise and weak signals are squelched, so a line can miss letters rather than show junk.

You do not need to click on a signal: all of them are decoded together.

## Scan

There is no scan for PSK yet.

## Nothing decodes?

- Make sure the radio is on USB at the dial frequency above, not on the signals themselves.
- On an RTL-SDR, check that direct sampling or the converter setting is on.
- Lower the gain if strong stations show up all over the waterfall.
- PSK traffic comes and goes. Try 20 m on a weekend afternoon.
- QPSK is found from the reversals a station sends before it starts typing. A QPSK signal that was already sending when you tuned in is only found at its next start.
- The QPSK speed and mode are fixed for a signal once found: if the same station switches between BPSK and QPSK within a few seconds, the line stays in the first mode. LSB (reversed) QPSK, PSKR and the other fldigi modes are not decoded.

## Legal and privacy

Amateur radio is meant for anyone to listen to. This is not legal advice.

## Links

- [Wikipedia: PSK31](https://en.wikipedia.org/wiki/PSK31)
- [fldigi](https://www.w1hkj.org/): the program most PSK stations use.
- [Signal Identification Wiki: Phase Shift Keying](https://www.sigidwiki.com/wiki/Phase_Shift_Keying_(PSK))
