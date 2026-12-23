# DTMF & selective call

Tone signalling is a way to send digits over a voice radio channel, and RustSDR shows the key strings, selective calls and radio IDs it hears.

## What it is

**DTMF** (dual-tone multi-frequency) is the "touch tone" from telephones: each key is a pair of tones. On the radio, people use it to open and control repeaters, switch links on and off, or dial a phone number through a radio.

**Selective calling (selcall)** sends a short sequence of single tones, usually five, one after another. Each radio listens for its own code and only opens its speaker when it hears it. Fire brigades, taxi fleets, companies and groups of walkie-talkie users have used it to call one radio or a group without everyone hearing everything. Several tone sets exist, with slightly different tones and timing: CCIR, ZVEI, EEA, EIA and variants.

**Two-tone sequential paging** wakes fire and EMS pagers, mostly in North America: one steady tone (A, about 1 s), then a second (B, about 3 s). Each pager listens for its own pair. Motorola Quick Call II and Plectron are the common tone sets.

**SELCAL** is selective calling for aircraft on HF and VHF voice channels. The ground station sends two pairs of tones, each pair sounding together for about one second with a short pause between. The four letters (for example `JM-AS`) belong to one aircraft, and its crew hears a chime only when their own code comes. Ocean control centres such as Shanwick and Gander call airliners this way.

**MDC1200** (Motorola) and **FleetSync** (Kenwood) are short data bursts, a fast warble of two tones (1200 and 1800 Hz) at the start or end of a call. They send the ID of the radio that is talking, and also emergency alarms, status numbers, call alerts and radio checks. Dispatchers use them to see who is calling.

**End-of-train (EOT)** devices hang on the last wagon of freight trains in North America, India, Australia and New Zealand, where there is no guard's van. From time to time, and when something changes, the box sends the locomotive the brake-pipe pressure at the rear, whether the rear is moving, and the state of its marker light and battery, in the same kind of 1200 baud burst.

## Where and when to hear it

Tone signalling appears on many FM channels:

- **PMR446, 446.00625 MHz (channel 1):** licence-free walkie-talkies. Some groups call each other with tones.
- **2 m, 145.500 MHz:** the amateur FM calling channel. DTMF is common on repeater inputs and outputs nearby.

- **Aviation HF, 8.891, 5.598 and 13.306 MHz (USB):** Shanwick and Gander calling airliners over the North Atlantic with SELCAL. These presets tune USB and tell the decoder to listen to USB audio.

- **End-of-train, 457.9375 MHz** (North America and India), **450.2625 MHz** (New Zealand) and **477.7 MHz** (Australia): near a freight line you hear a burst each time a train passes, and now and then from trains standing nearby.

You will also find tones on business radio channels and amateur repeaters. MDC1200 and FleetSync are used on business, security, transport and public-safety FM channels (VHF 136–174 MHz and UHF 400–470 MHz). Activity depends a lot on where you are and the time of day.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An antenna for the band.** For 446 MHz a quarter-wave whip is about 17 cm; for 2 m about 50 cm.
- For HF SELCAL, a radio that tunes HF (an RTL-SDR in direct sampling mode, an upconverter, or a HackRF) and a long wire.
- PMR446 radios have low power. You will mostly hear users within a few kilometres.

## What you will see in RustSDR

DTMF key strings appear once the keys stop for a second, for example `*123#`. Selective calls appear with the tone standard it found (CCIR, ZVEI1/2/3, EEA, EIA and others) and the code, usually five digits. Each line also shows how far from the channel centre the signal was.

MDC1200 lines show the unit ID (four hex digits) and what the burst means: PTT ID at the start or end of a call, emergency, status with its number, call alert with the calling unit, radio check. Unknown bursts show their op and argument bytes. FleetSync lines show the version (I or II), the sender and receiver as fleet-unit (for example `107-1772`, "All" for everyone), and the type: ANI (the talking radio's ID, at key-up and key-down), status with its number, message or acknowledgement. Bursts are checked before they are shown. FleetSync at 2400 baud and FleetSync text messages are not decoded.

End-of-train lines show the unit number of the box, the brake pressure in psi, whether the rear of the train is moving, the marker light and the battery. Bursts that fail their check are not shown. The decoder is ported from SDRangel's; it has not been checked on a real recording yet.

SELCAL calls appear as `SELCAL    JM-AS`: both pairs must last 0.6-1.4 s, use valid letters and no letter twice, and follow each other within 0.5 s.

Two-tone pages show both tones with what they match, for example `A 1063.2 Hz (group 3, tone 9), B 1153.4 Hz (group 6, tone 1)`, and the pager code when both tones fit a table: the three-character Motorola Quick Call II code (from its general encoding plan) or the two Plectron tone codes. A tone must last at least 0.35 s (A) and 0.2 s (B), with at most 0.25 s between them; a single long tone (a Quick Call II group call) is not shown.

🔀 Open as flowgraph on the card shows the FFSK part (MDC1200, FleetSync, end-of-train) as blocks:
FM, the tone discriminator, the clock and the FFSK block, with an eye probe.


## Scan

There is no scan for tone signalling. The 📶 Band monitor can show which channels on a band are in use; start the decoder on one of them.

## Nothing decodes?

- Make sure the channel is in NFM and centred on the signal.
- Check that the squelch is not cutting off the start of the transmission.
- Very short or quiet tones can be missed. A stronger signal helps.
- Selective call standards are close to each other. If the code looks wrong, the sender may use a variant RustSDR does not know.
- Lower the gain if nearby transmitters overload the dongle.

## Legal and privacy

Tone codes on amateur and PMR446 channels are open. Codes on business, taxi or emergency channels are part of private communications. In Denmark and the rest of the EU you should not share or use them, and never send them yourself to trigger someone else's radios. This is not legal advice.

## Links

- [Wikipedia: DTMF signaling](https://en.wikipedia.org/wiki/DTMF_signaling)
- [Wikipedia: Selective calling](https://en.wikipedia.org/wiki/Selective_calling)
- [Wikipedia: PMR446](https://en.wikipedia.org/wiki/PMR446)
- [Signal Identification Wiki: Dual Tone Multi Frequency (DTMF)](https://www.sigidwiki.com/wiki/Dual_Tone_Multi_Frequency_%28DTMF%29)
- [Signal Identification Wiki: CCIR Selcall](https://www.sigidwiki.com/wiki/CCIR_Selcall)
- [Signal Identification Wiki: ZVEI Selcall](https://www.sigidwiki.com/wiki/ZVEI_Selcall)
- [Signal Identification Wiki: MDC-1200](https://www.sigidwiki.com/wiki/MDC-1200)
- [Signal Identification Wiki: FleetSync](https://www.sigidwiki.com/wiki/FleetSync)
- [Wikipedia: End-of-train device](https://en.wikipedia.org/wiki/End-of-train_device)
- [SDRangel End-of-Train demodulator](https://github.com/f4exb/sdrangel/tree/master/plugins/channelrx/demodendoftrain): the decoder RustSDR's is ported from.
