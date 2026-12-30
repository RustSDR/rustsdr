# FT8 / FT4 (weak-signal contacts)

FT8 and FT4 are the most used digital modes on shortwave: short, automatic contacts between radio amateurs, and RustSDR shows who called whom.

## What it is

FT8 was designed by Joe Taylor (K1JT) and Steve Franke (K9AN) and appeared in 2017. Within a few years it became the most used mode on the amateur bands. Each transmission lasts under 13 seconds inside a fixed 15-second period, and stations take turns. A contact is a short, fixed exchange: call signs, a grid square (a rough location) and a signal report. Because the messages are short and strongly protected, they decode at signal levels you cannot hear. FT4 is a faster cousin with 7.5-second periods, popular in contests.

## Where and when to hear it

Listen in USB on the dial frequency:

- **40 m, 7.074 MHz:** the busiest band, day and night, all of Europe.
- **20 m, 14.074 MHz:** daytime, often worldwide.
- **80 m, 3.573 MHz:** evenings and nights, nearby countries.
- **30 m, 10.136 MHz:** day and night.
- **17 m, 15 m, 10 m** (18.100, 21.074, 28.074 MHz): daytime, when the sun is active.
- **6 m, 50.313 MHz:** mostly summer, when sporadic-E openings link stations 1000–2000 km apart.
- **FT4:** 7.0475 and 14.080 MHz, busiest during contest weekends.

On a busy evening you can see dozens of stations in one period.

## What you need

- **Shortwave reception.** An RTL-SDR needs direct sampling (up to about 14 MHz) or an upconverter. A HackRF covers shortwave too. For 6 m any RTL-SDR works as it is.
- **An antenna.** A wire of 10–20 m outdoors is a good start. Even a poor antenna hears FT8 on 40 m in the evening.
- **A correct clock.** The computer's clock must be right to within about one second.

## What you will see in RustSDR

At the end of each period, the decoded messages appear: signal-to-noise ratio, time offset, audio frequency, and the message itself, such as `CQ OZ1ABC JO55`. RustSDR picks out the calling and called station, the grid square and the signal report. Licensed amateurs who have set up transmitting (Settings › Transmit) get a compose box above the list; click a station to reply to it. A message goes out only when you click **Send** or one of the ready-made message buttons; pressing Enter does not send. Without CAT control (VOX), you first tick *My rig's dial is on …* once per session, and again when the dial changes. AI assistants (MCP) can only put a message in the box; you still click Send.

Weak signals get two more tries after the usual decoding, as in WSJT-X: a deeper search of the likeliest messages (ordered-statistics decoding), and a-priori decoding, which assumes parts of the message it expects: a CQ (marked `a1`), a call to you (`a2`, with your callsign set under Settings › Transmit) and, near your transmit frequency, the reply of the station you clicked (`a3`). The first gains about half a decibel, a-priori decoding about 1 dB more; a-priori decodes must pass stricter checks than plain ones, so noise does not turn into false messages.

Settings › Network › *Report what you hear* (off by default) uploads the stations you decode to PSK Reporter under your callsign and locator, as WSJT-X does. Settings › Network › *WSJT-X UDP messages* (off by default) sends every decode, with the dial frequency and mode, to programs on this computer that listen to WSJT-X, such as GridTracker and JTAlert. Nothing is sent by radio.

## FST4 and FST4W (slow modes for LF and MF)

The same card also decodes FST4 and FST4W, two newer WSJT-X modes for the long-wave and medium-wave amateur bands, where signals are very weak and stations patient. FST4 carries the same messages as FT8, but each transmission takes most of a slot of 15 s, 30 s, 1, 2, 5, 15 or 30 minutes; the longer the slot, the weaker the signal it decodes (a 2-minute FST4 signal is still found around −26 dB, against FT8's −21 dB). FST4W is a beacon like WSPR: call sign, grid square and power, every 2, 5, 15 or 30 minutes.

- **FST4:** 136 kHz and 474.2 kHz, mostly with 1-minute slots (the band buttons pick FST4-60).
- **FST4W:** 136 kHz, 474.2 kHz and 1.8368 MHz, mostly 2-minute slots (FST4W-120), between 1400 and 1600 Hz above the dial.

Pick the slot length the stations use: a decoder set to FST4-60 does not hear FST4-120. An RTL-SDR needs direct sampling for these low frequencies, and a long wire or a loop antenna. WSJT-X digs a few dB deeper than RustSDR on the weakest FST4 signals; a 30-minute slot needs a few hundred MB of memory while it is decoded.

## JT65

JT65 is the one-minute mode FT8 replaced on most bands: 64 tones plus a sync tone, contacts made over several minutes, and the same kind of short messages (call signs, grid square, report). It is still heard on 14.076 and 7.076 MHz (JT65A), and JT65B and C are used on VHF and for moonbounce. Pick the JT65 band buttons, or JT65B/JT65C as the mode. RustSDR decodes down to about −22 dB; WSJT-X's soft-decision decoder goes about 2 dB further, which RustSDR does not have. The two-tone shorthand messages (RO, RRR, 73 sent as two alternating tones) are not shown.

## JT9

JT9 carries the same messages as JT65 in only 16 Hz: 8 data tones and a sync tone, one minute per transmission. It is heard on 14.078 MHz and on the LF and MF bands. Pick the JT9 band button or JT9 as the mode. RustSDR decodes down to about −25 dB. The slow JT9 variants (2 to 30 minutes) are not decoded.

## MSK144

MSK144 is for meteor scatter on 6 and 2 m: the station sends its message over and over for 15 s, and you hear it only when a meteor trail reflects it for a moment, from a tenth of a second to a few seconds. RustSDR looks through each period for such pings around 1500 Hz (±100 Hz), and a one-second ping decodes down to about −6 dB. The DT column shows when in the period the ping came, as WSJT-X does. Pick an MSK144 band button (50.380 MHz in Region 1, 50.260 MHz in Regions 2 and 3, 144.360 MHz). The short messages WSJT-X sends between two stations in a contact (MSK40, `<call call> report`) are not decoded.

## Scan

*🔍 Scan bands* on the card hops round the FT8 and FT4 bands in its list, 32 s on each (the FST4, JT65 and JT9 slots are longer than that, and MSK144 waits for meteors), until you stop it, and lists what was decoded on each band in the latest round; click one to start the decoder there. Only the dial changes: nothing is sent. The radio is busy meanwhile.

## Nothing decodes?

- Check the computer clock first. Most "no decodes" problems are a clock that is a few seconds off.
- Make sure the mode is USB and you are on the dial frequency, so the tones fall 0–3 kHz above it.
- On an RTL-SDR, turn on direct sampling or set the converter offset.
- Lower the gain if the waterfall is full of copies of strong stations.
- Pick FT4 frequencies for FT4 and FT8 frequencies for FT8: the band buttons set the right one.
- Try another band or time of day. Higher bands close at night.

## Legal and privacy

Amateur radio is public and unencrypted, so listening is fine. Transmitting needs an amateur radio licence. RustSDR only transmits when you have set up a transceiver and confirmed your licence, and only when you click Send. This is not legal advice.

## Links

- [The FT4 and FT8 Communication Protocols (QEX article)](https://wsjt.sourceforge.io/FT4_FT8_QEX.pdf): the published description of both modes.
- [WSJT project](https://wsjt.sourceforge.io/): the home of FT8, FT4, FST4, FST4W, JT65, JT9 and MSK144.
- [Wikipedia: FT8](https://en.wikipedia.org/wiki/FT8)
- [Signal Identification Wiki: FT8](https://www.sigidwiki.com/wiki/FT8)
- [IARU Region 1 band plans](https://www.iaru-r1.org/on-the-air/band-plans/)
