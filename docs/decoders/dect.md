# DECT cordless phones (base stations)

DECT is the standard for cordless home and office phones, and RustSDR lists the base stations nearby and how busy they are, without ever touching the calls.

## What it is

Digital Enhanced Cordless Telecommunications is an ETSI standard from the early 1990s. A DECT phone has a base station, plugged into the wall, and one or more handsets. In Europe DECT uses **1880–1900 MHz**, split into **10 carriers** 1.728 MHz apart. Each carrier is shared in time: a 10 ms frame has **24 time slots**, the first 12 from base to handset and the last 12 back. A call uses one slot each way. Even when nobody is calling, each base sends a short **beacon** every 10 ms so that its handsets can find it. The beacon tells the base's identity and what it can do. **GAP** is the part of the standard that lets a handset of one make work with a base of another. DECT can encrypt calls, and the base announces whether it supports that.

## Where and when to hear it

DECT phones are in many homes and offices in Denmark and the rest of Europe, and their bases send their beacon day and night. A base in your own home or a neighbour's is easy to hear. Range is about 50 m indoors and a few hundred metres outdoors.

- **Whole band · HackRF 20 MS/s:** visits all 10 carriers in turn, 1 second each. At lower sample rates only the carriers that fit are visited (at 4 MS/s: carriers 4 and 5).
- **Carrier 0 · 1897.344 MHz** down to **Carrier 9 · 1881.792 MHz:** one carrier at a time.

Outside Europe DECT uses other frequencies, for example 1920–1930 MHz in North America. RustSDR only has the European carriers.

## What you need

- **A HackRF or a similar radio.** 1880–1900 MHz is above the range of an RTL-SDR's tuner. A HackRF reaches it and can sample 20 MS/s, enough to see the whole band. A Mini SDR (MSi2500) tunes up to about 2 GHz but is weak above about 1.7 GHz and samples at most 15 MS/s; it has not been tried.
- **At least 4 MS/s** for one carrier. RustSDR raises the sample rate itself when the radio allows it.
- **A small antenna for about 1.9 GHz.** A quarter-wave whip is about 4 cm. A mobile-phone band antenna works too.

## What you will see in RustSDR

A table of base stations, newest first. For each one:

- **Base:** a short code, not the real identity. RustSDR turns the identity into a code with a key that is new every time the decoder starts, so the same base gets a different code next time. Hover to see its access-rights class (for example "A (residential)" for a home phone).
- **GAP:** yes or no, once the base has announced it (every 1–3 seconds). Hover to see everything else the base announces.
- **Carrier · slots:** which carriers and time slots it uses. Slots 12–23 are the handsets' replies.
- **Handsets:** how many handsets are in a call right now. Idle handsets do not transmit.
- **Encryption:** "on" when a call was seen switching encryption on, "not supported" when the base says it cannot encrypt, and "–" when it is not known. A call that was already running when you started listening stays unknown.
- **Signal:** burst power in dB below full scale. It is not calibrated.
- **Last:** seconds since it was last heard.

Below the table, **Carriers and slots** shows each carrier as a line of 24 slots, `#` for busy and `·` for free: slots 0–11 (base to handset) on the left, 12–23 (handset to base) on the right.

RustSDR reads only the part of the signal that every base broadcasts openly. It never decodes or plays speech, never shows dialled numbers or handset identities, and decrypts nothing.

The decoder is built from the ETSI standard and tested on made-up signals. It has not yet been checked against a real base station.

## Scan

**Available now:** the "Whole band" setting is the scan. With a HackRF at 20 MS/s it visits all 10 carriers in turn, 1 second each, and keeps the table and slot map up to date.

## Nothing decodes?

- Use a HackRF or similar. An RTL-SDR cannot reach 1.88 GHz.
- Pick "Whole band", or try the single carriers one by one: a base may sit on a carrier the current setting does not cover.
- Check the sample rate: at 4 MS/s the whole-band setting only sees carriers 4 and 5.
- Look at the waterfall for short, regular bursts about 1.7 MHz wide.
- Get closer. Try your own DECT phone first, if you have one.
- Lower the gain if a strong mobile-phone mast nearby overloads the radio.
- Wait a few seconds: GAP and the other capabilities arrive every 1–3 seconds.

## Legal and privacy

Phone calls are private. In Denmark and the rest of the EU, listening to or recording other people's calls is illegal, and that is why RustSDR never decodes speech. It only shows that a base exists, how busy it is and whether calls are encrypted. Base identities are hidden behind codes that change every session. Receive only: RustSDR never transmits on DECT. This is not legal advice.

## Links

- [ETSI EN 300 175-2](https://www.etsi.org/deliver/etsi_en/300100_300199/30017502/02.09.01_60/en_30017502v020901p.pdf): the DECT physical layer (carriers, slots, bursts).
- [DECT Forum](https://www.dect.org/): the industry group behind DECT.
- [Wikipedia: Digital Enhanced Cordless Telecommunications](https://en.wikipedia.org/wiki/Digital_Enhanced_Cordless_Telecommunications)
- [Signal Identification Wiki: DECT](https://www.sigidwiki.com/wiki/Digital_Enhanced_Cordless_Telecommunications_%28DECT%29)
