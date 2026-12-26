# Monitor

The 📶 Band monitor (a page of the 🛡 Survey tab) watches a range of frequencies and writes down every signal that appears, when, where and for how long. It also shows each channel's strength and alerts when a transmitter gets closer (see the TETRA page), and it can listen with this computer's Bluetooth or Wi-Fi instead of the radio.

## What it is

Many radio users only transmit now and then: a walkie-talkie, a sensor, a repeater, a drone. You can miss them by looking at the waterfall at the wrong moment. The Monitor logs each signal once. A range that fits in what your radio sees at once is watched live, and the spectrum keeps running. A wider range is swept again and again: the sweep needs the radio to itself, so the spectrum and waterfall show the swept band one sweep at a time, receivers pause until you press Stop, and the radio comes back tuned to the middle of the band. It notes a signal when it rises more than 10 dB above the noise floor, and closes the entry after 3 seconds of silence. The result is a list of signals with start time, frequency, width, peak strength and duration, plus a strip that shows which frequencies were busy over time.

The *Drone links* mode adds a label to each new signal from a 25-millisecond sample: a frequency-hopping or LoRa control link, an OFDM video or data link, analog FPV video, Wi-Fi, or unknown, with a confidence. Labels are hints, not proof.

## Where and when to hear it

Any range your radio covers. Some useful ones in Denmark and Europe:

- **433.05–434.79 MHz** and **863–870 MHz:** short-range devices (sensors, remotes, meters, LoRa).
- **446.0–446.2 MHz:** PMR446 walkie-talkies.
- **430–440 MHz** and **144–146 MHz:** amateur radio repeaters and simplex channels.
- **118–137 MHz:** airband voice and data.
- **Drone bands:** 433, 868 and 915 MHz, 1.2 GHz, 2.4 GHz and 5.8 GHz (presets in *Drone links* mode).

Leave it running for an hour or a day to see patterns. Opening the tab never starts anything: press Start. Start stops any running decoder and any other monitor (such as the Sweep tab's *Tune radio* meter), so only one runs at a time. The Monitor keeps running when you switch to another radio's tab.

## What you need

- **A radio, not a recording,** because the monitor must retune it.
- **An RTL-SDR** covers about 24 MHz to 1.7 GHz. **A HackRF** is needed for 2.4 and 5.8 GHz, ideally at 20 MS/s for drone links.
- **An antenna** for the range you watch.

## What you will see in RustSDR

Three tabs show what it hears. **Live**: each channel's strength as a bar, the strongest signal's level over the last two minutes and a strip that shows which frequencies were busy over time. **Log**: the signals heard, on a timeline and in a list, with times in UTC; it keeps the newest 5000 signals and has three views:

- **By frequency** (the default): one row per channel, with how often and how long it was heard, its strongest level and when it was last heard. Sort by most heard, strongest or most recent. A harmonic, a mixing product of two stronger signals, a mirror image or the radio's own spur is folded under the signal it comes from: the row ends with, say, "▶ 1 harmonic", and a click on that shows them.
- **Newest first:** every signal as it was logged.
- **Rings:** each channel as a dot. The stronger it is, the nearer the centre (rings at 0, 15, 30 and 45+ dB above the noise); its angle is its frequency, clockwise from the top. A dot pulses with ⬆ when its channel got 6 dB or more stronger within the last minute. Hover for the details.

Click a signal, row or dot to tune the selected receiver there; right-click a row to watch it. While a band is swept, clicks in the spectrum and waterfall do nothing. The same tool is on the command line as `rustsdr activity`, which can write CSV.

Filters, shared with the room report, narrow the log: *Strongest at least*, *Continuous and bursty*, *Continuous only* or *Bursty only*, and *Only new*. *Hide as known* leaves out a signal you know (a local repeater, your own router) from then on, and *📌 Pin to the top* keeps one first. *By frequency* can also sort by *busiest* (most airtime).

On a swept band, *IQ snippets of new signals* records a short piece of IQ at each new signal, in memory only, to play or save as a sound or IQ WAV. The *Conversation hunter* stops at each new burst, lets the selected receiver listen while its squelch is open, then sweeps on; *Skip* and *Lock out* steer it, and constant carriers are ignored.

The **Watch list** tab keeps named ranges and channels (right-click a signal to watch it): how busy each was per second, minute and hour, a heatmap of the swept range, a *Week grid* of busy % by weekday and hour, and a note when one is busier than usual. *Alert* shows a notice when a watched item has been active for the time you set; a *Desktop notification* (macOS and Linux) and a *Webhook* URL you type in are optional, and only the item's name, range and level are sent. *Keep history on disk* (off by default) keeps frequencies and levels only: a row a second for 7 days, a row a minute for 90 days, then a row an hour. The Monitor remembers its band, range and channel width between runs.

**Listen with** *This computer's Bluetooth* or *Wi-Fi* (a monitor-mode dongle on Linux, nearby networks on a Mac) instead of the radio: each device or Wi-Fi channel shows its level, as "BT #N" or "Wi-Fi #N" numbered for this session, and addresses are never shown or kept. A level that rises 10 dB within a minute to −80 dBm or more alerts: a transmitter is getting closer. Not in the browser build.

## Scan

**Available now:** the Monitor is itself a scan of any range you choose.

## Nothing decodes?

- Make the range narrower. A range that fits in what the radio sees at once is watched live; a wider one is swept, more slowly, and short signals can fall between sweeps.
- Lower the gain if the list fills with signals that are really overload products. *By frequency* folds the ones it recognises (harmonics, mixing products, images, the radio's own spurs) under their source.
- Raise the gain if nothing shows up and the noise floor looks flat.
- Wait longer. Many users transmit only a few times an hour.
- For 2.4 and 5.8 GHz use a HackRF; an RTL-SDR does not reach them.
- Check the antenna suits the range: a 1090 MHz antenna is poor at 433 MHz.

## Legal and privacy

The Monitor only measures where and when signals appear; it does not decode content. It is receive only: it never transmits, jams or takes over anything. Receiving is generally allowed in Denmark and the rest of the EU. This is not legal advice.

## Links

- [CEPT ERC Recommendation 70-03](https://docdb.cept.org/document/845): European short-range device bands.
- [ECO Frequency Information System (EFIS)](https://efis.cept.org/): who uses which frequencies in each European country, Denmark included.
- [IARU Region 1 band plans](https://www.iaru-r1.org/on-the-air/band-plans/)
