# Pagers (POCSAG / FLEX)

Pager networks send short messages to small receivers worn by firefighters, hospital staff and others, and RustSDR shows the messages it hears.

## What it is

A pager is a small receive-only device that beeps and shows a short message. Mobile phones replaced pagers for most people, but they are still used where a message must reach many people at once and the network must be very reliable: fire brigades, rescue services, hospitals and some industry. Each pager has an address, called a capcode. A transmitter sends the address and the message; only the pager with that address shows it.

There are two common formats. **POCSAG** dates from the early 1980s and runs at 512, 1200 or 2400 baud. **FLEX** is a later, faster format (1600 to 6400 bit/s). Radio amateurs also run their own pager network, **DAPNET**, which uses POCSAG. **GSC** (Golay Sequential Code) is an older, slower format at 600 baud that some services in Europe and North America kept running.

## Where and when to hear it

- **DAPNET, 439.9875 MHz:** the amateur pager network, 1200 baud. It has transmitters in many European countries; whether one covers you depends on where you live.
- **Germany, 466.075 MHz:** the e*Message commercial pager network, heard in Germany and near the border.

Other pager networks use frequencies that vary by country and service. The 📶 Band monitor can help you find bursts of data on a band. Pager traffic comes in bursts; busy networks send something every few seconds.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An antenna for the band.** For 440–470 MHz, a quarter-wave whip is about 16 cm. Pager networks use strong transmitters, so a simple antenna is often enough.

## What you will see in RustSDR

Each message shows the protocol, the pager address (capcode), the type (numeric, text or tone-only alert) and the message. POCSAG at all three speeds, FLEX at all four (1600, 3200 and 6400 bit/s, 2- and 4-level) and GSC at 600 baud are recognised automatically, in either polarity.

- **Damaged text.** In POCSAG, when a word is too damaged to correct, the message stops there and ends with ` [...]`. In FLEX each word holds three whole characters, so a damaged word shows as `???` and the rest of the message is kept.
- **Checksums.** FLEX messages carry their own checksums. A message that fails them although every word looked fine is a wrong decode, and is not shown.
- **Long FLEX messages** can be split over several frames. RustSDR joins the pieces into one message. If a piece is missing, ` [...]` marks the gap; a message whose start was missed begins with `[...]`.
- **Long FLEX addresses** (capcodes above about 2 million, common in the USA) are shown like short ones.
- **Numeric or text in POCSAG.** The function number usually says which it is, but some networks use it differently. When the message clearly reads as digits but not as text, or the other way round, RustSDR goes by the content.
- **GSC addresses** have seven digits; the last one is set by the message type and the function number, so one pager shows up with different last digits for tone, text and voice pages. GSC text is upper case only. Voice pages show when they start; the speech that follows is ordinary FM audio. Batch transmissions (several pagers after one preamble) are split into one message each.
- **FLEX group pages** go to a temporary address (2029568 to 2029583). RustSDR shows that address, not the list of pagers in the group.

FLEX, POCSAG and GSC were checked on real recordings: Dutch P2000 FLEX at 1600 bit/s, US FLEX at 3200 and 6400 bit/s (a long address and pages split over two frames), POCSAG at 512, 1200 and 2400 baud, and GSC on a Swiss financial-news batch transmission and a set of test pages.

## Scan

*🔍 Scan bands* on the card listens 12 s on each band in its list (bands close together at once) and lists those where something was decoded; click one to start the decoder there. The radio is busy until it is done. To find other busy frequencies, use the 📶 Band monitor, then start the decoder there.

## Nothing decodes?

- Check that you are on a pager frequency that is used where you are. Look for regular data bursts in the waterfall.
- Correct the frequency error (ppm) if the bursts sit off-centre.
- Lower the gain. Pager transmitters are strong and can overload a dongle close by.
- If you see bursts but no messages, the network may use a format RustSDR does not decode, or encryption.
- On DAPNET, wait: some transmitters are quiet for long stretches between messages.

## Legal and privacy

Pager messages are private communications. Fire and hospital pages can contain names, addresses and medical details. In Denmark and the rest of the EU, you may not disclose, record for others or use what you receive from a service that is not meant for the public. Only DAPNET is amateur radio and open by design. RustSDR shows messages on screen only; treat them with care. This is not legal advice.

## Links

- [ITU-R M.584](https://www.itu.int/rec/R-REC-M.584): the POCSAG code.
- [DAPNET](https://hampager.de/): the amateur pager network.
- [Wikipedia: POCSAG](https://en.wikipedia.org/wiki/POCSAG)
- [Wikipedia: Motorola FLEX](https://en.wikipedia.org/wiki/Motorola_FLEX)
- [Signal Identification Wiki: POCSAG](https://www.sigidwiki.com/wiki/POCSAG)
- [Signal Identification Wiki: FLEX](https://www.sigidwiki.com/wiki/FLEX)
- [Signal Identification Wiki: GSC](https://www.sigidwiki.com/wiki/Golay_Sequential_Code_(GSC))
- [multimon-ng](https://github.com/EliasOenal/multimon-ng): the GSC decoder RustSDR's is ported from.
