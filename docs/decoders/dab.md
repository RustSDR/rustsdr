# DAB+ digital radio

DAB and DAB+ carry many radio stations together in one digital signal, and RustSDR plays them and shows what each station sends.

## What it is

Digital Audio Broadcasting was developed in Europe from the late 1980s. Instead of one station per frequency, as on FM, a DAB transmitter sends an **ensemble** (also called a multiplex): one signal about 1.5 MHz wide that carries a dozen or more stations. Each station also sends a short text, such as the song or show playing. The first version, DAB, uses MPEG Layer II audio. **DAB+** uses the more efficient HE-AAC audio, so more stations fit in the same space. Most new services in Europe use DAB+. Denmark was one of the early countries to adopt DAB and now broadcasts DAB+ nationally.

## Where and when to hear it

DAB uses **Band III, 174–240 MHz**, divided into blocks named **5A to 13F**. Each ensemble uses one block. Which blocks are used depends on where you are: national ensembles use the same block over large areas, and local and regional ensembles use others. Transmitters run day and night.

Denmark has national DAB+ ensembles that cover most of the country. RustSDR's demo radio has a test ensemble on block 5A.

## What you need

- **Any RTL-SDR.** The decoder works at 2.048 MS/s, which every RTL-SDR can do. A HackRF works too.
- **An antenna for Band III.** DAB is usually sent with vertical polarisation. A vertical quarter-wave whip for about 200 MHz is around 37 cm. The dongle's small antenna works near a transmitter; an outdoor antenna helps elsewhere.

## What you will see in RustSDR

Once RustSDR locks onto an ensemble, it shows the ensemble name and its station list, with each station's name, type (DAB or DAB+) and bit rate. Pick a station to play it in stereo. The "now playing" text the station sends appears under it. When the station marks the artist and title in that text (DL Plus), they show in bold. If the ensemble has a programme guide (SPI), the programme on now and the next one show with their times in UTC. You also see the pictures many stations send with the sound (album art, logos, news), with the picture's name. The pictures come with the sound or in a data channel of their own; a picture timed for later shows at that time, by the ensemble's clock. Right-click a picture to block it (stations send adverts as art): the same picture never shows again, and **Settings → Sound → Blocked station pictures** lists the blocked ones by content hash to unblock. The status line shows signal quality and how much of the station list has been received.

Under **Ensemble data** you see more of what the ensemble sends:

- **Transmitters heard.** Many DAB transmitters add an ID to the short silence at the start of each frame (TII). RustSDR lists each ID it hears as main/sub (for example 3/5), with its level in dB below the strongest. RustSDR has no list of transmitter sites, so it shows only the IDs. For each ID it also measures how many microseconds after the first transmitter its signal arrives, every 1.5 seconds (`dab_tii` events with `eid`, `main`, `sub`, `level_db`, `delay_us` and `delay_ok`, which is false when the delay is unsure). The 🎯 Position tab uses the delays between transmitters of one network, and the levels, to work out where you are; see [Your own position](../guide.md#your-own-position--position).
- **Announcements.** Which kinds of announcement each station takes part in (traffic, news, weather and so on), and any announcement on air now.
- **Data.** The data services a station has, such as the slideshow or the programme guide.
- **Service following.** Where the same stations are on other ensembles or on FM, with their frequencies.

Journaline text news (a menu and the messages it links to), from the station's X-PAD or a Journaline data service in packet mode, is decoded into `dab_journaline` events; the app has no page for it yet.

Tick **🔬 Probes inside** on the card to see the DQPSK symbols before deinterleaving: four tight
dots on the diagonals mean a clean signal.


## Scan

**Available now:** *Scan ensembles* sweeps the Band III blocks 5A–13F and lists every DAB ensemble it hears, with its stations and signal quality. The radio is busy for 20–90 seconds while it scans. It needs a radio (or the demo radio), not a recording.

## Recordings

You can play back a DAB capture instead of a live radio. A welle.io or rtl_sdr raw file opens with its format and rate added to the name, for example `capture.raw?fmt=u8&rate=2048000` (welle.io's `s8` and `s16le` work too).

## Nothing decodes?

- Pick the right block. "Searching for a DAB signal…" means there is no ensemble on that block here.
- Look at the spectrum: an ensemble is a flat block about 1.5 MHz wide.
- Lower the gain. Overload breaks the signal even when it looks strong.
- Correct the frequency error (ppm) if lock comes and goes.
- If the station list appears but there is no sound, the signal is too weak for the audio: improve the antenna.
- A narrow interferer over part of the block counts for less: RustSDR weighs each carrier by how noisy it is, so a station can still play next to one. This does not help a block that is weak all across.
- The "now playing" text and the pictures need a cleaner signal than the sound. They come in small pieces spread over several audio frames, so one damaged frame loses the whole text until the station sends it again. If the sound breaks up, the text will rarely show.
- Hold the antenna vertical and try another position in the room.

## Legal and privacy

DAB is broadcast radio for the public. Listening is allowed. This is not legal advice.

## Links

- [ETSI EN 300 401](https://www.etsi.org/deliver/etsi_en/300400_300499/300401/02.01.01_60/en_300401v020101p.pdf): the DAB system standard.
- [ETSI TS 102 563](https://www.etsi.org/deliver/etsi_ts/102500_102599/102563/02.01.01_60/ts_102563v020101p.pdf): DAB+ audio.
- [Wikipedia: Digital Audio Broadcasting](https://en.wikipedia.org/wiki/Digital_Audio_Broadcasting)
- [Wikipedia: Band III](https://en.wikipedia.org/wiki/Band_III): the block frequencies.
- [Signal Identification Wiki: Digital Audio Broadcasting (DAB)](https://www.sigidwiki.com/wiki/Digital_Audio_Broadcasting_%28DAB%29)
