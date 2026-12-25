# VOR & ILS (aviation navaids)

The radio beacons aircraft steer by. RustSDR shows which radial of a VOR you are on, how far off an ILS approach course you are, and each station's Morse ident.

## What it is

A **VOR** (VHF omnidirectional range) is a ground beacon that tells an aircraft its direction from the station. It sends an AM carrier with two 30 Hz tones. One, the reference, rides on a 9960 Hz subcarrier and has the same phase in every direction. The other, the variable tone, is shifted by the direction it is sent in. The phase difference between them is the **radial**: your direction from the station in degrees, against magnetic north. Radial 090 means you are east of the station.

An **ILS** (instrument landing system) guides aircraft down to a runway. The **localizer** sits beyond the far end of the runway and marks the centre line; the **glideslope** beside the runway marks the descent path. Both send a 90 Hz and a 150 Hz tone. On the centre line or glide path the two are equally strong. Off it, one is stronger: the difference in depth of modulation (**DDM**) says how far off you are and which way. Seen from an approaching aircraft, the 90 Hz tone is stronger left of the course and above the glide path.

VORs and localizers send a Morse ident on a 1020 Hz tone every 10–30 seconds: three letters for a VOR, usually four starting with I for an ILS.

## Where and when to hear it

- **VOR:** 108.00–117.95 MHz. Between 108 and 112 MHz VORs use the even tenths (108.20, 108.45 …).
- **ILS localizer:** odd tenths from 108.10 to 111.95 MHz (108.10, 108.15, 108.30 …).
- **ILS glideslope:** 329.15–335.00 MHz, paired with the localizer's frequency.

VORs send around the clock. From the ground you hear one within about 30–60 km with a clear view; from a hill or roof much further. A localizer is heard best near the airport, in line with the runway. A glideslope is weak away from the approach path. Find your nearest stations in an aviation chart or your country's AIP.

## What you need

- **Any RTL-SDR, HackRF or Airspy.** The decoder needs 40 kHz of bandwidth.
- **An antenna for 108–118 MHz.** A VHF airband or FM broadcast antenna works; VORs are horizontally polarised, so a horizontal dipole (about 1.3 m long) helps.
- **No FM band overload.** FM broadcast stations sit just below 108 MHz; lower the gain or use an FM band-stop filter if they are strong.

## What you will see in RustSDR

One line, updated every second:

- **VOR:** the ident, the radial FROM the station (averaged over 5 seconds) and a quality figure: 100 % when the last 5 readings agree, lower when they scatter (weak signal, reflections).
- **Localizer / glideslope:** the ident (localizer only), the DDM with its sign, and which way to fly: *fly right / fly left* for a localizer, *fly down / fly up* for a glideslope. Full needle deflection is about 0.155 DDM (localizer) or 0.175 DDM (glideslope).

Which kind of ILS signal it is follows from the depth of the tones (40 % in total for a localizer, 80 % for a glideslope). The ident appears after the decoder has heard it once (two letters: twice).

Each VOR reading also goes out as an event with `freq_hz`, `ident`, `radial_deg` (magnetic, FROM the station) and `quality`. The 🎯 Position tab takes the bearings of two or more VORs (readings with a quality under 0.5 are left out) to work out where you are; see [Your own position](../guide.md#your-own-position--position).

The demo radio has a VOR on 114.5 MHz (radial 123°, ident RSD) and a localizer on 110.3 MHz (ident IRS).

## Scan

No scan: pick the station's frequency in the band list or tune it by hand.

## Nothing decodes?

- Check that you see the carrier in the waterfall, with faint lines about 10 kHz either side (the VOR subcarrier).
- Tune the carrier to the centre of the channel; the decoder looks ±20 kHz around it.
- A radial that wanders or a low quality figure means reflections or a weak signal: move the antenna or go higher.
- The radial is magnetic. Compared with a map bearing it differs by the local magnetic variation, and by a few degrees on any VOR (its own alignment).
- A recording of AM-demodulated audio can read low: a receiver that removes DC from its AM audio shifts the 30 Hz tone forward (about 20° for a filter near 13 Hz). Record IQ instead.
- Nothing shows for a plain carrier or speech: only VOR and ILS signals give a reading.

## Legal and privacy

Receiving VOR and ILS signals is allowed in Denmark and the rest of the EU. Never transmit on these frequencies. This decoder is for learning how the navaids work; it is not certified and must never be used to navigate an aircraft. This is not legal advice.

## Links

- [Wikipedia: VHF omnidirectional range](https://en.wikipedia.org/wiki/VHF_omnidirectional_range)
- [Wikipedia: Instrument landing system](https://en.wikipedia.org/wiki/Instrument_landing_system)
- [SDRangel VOR demodulator](https://github.com/f4exb/sdrangel/tree/master/plugins/channelrx/demodvor) and [ILS demodulator](https://github.com/f4exb/sdrangel/tree/master/plugins/channelrx/demodils): the open-source decoders this one is ported from.
- [sigidwiki: VOR](https://www.sigidwiki.com/wiki/VHF_Omnidirectional_Range_(VOR)): what a VOR sounds and looks like.
