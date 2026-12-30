# FreeDV digital voice (shortwave)

FreeDV is digital voice for radio amateurs on shortwave. RustSDR plays its speech, shows how well it is received, and can write down what is said.

## What it is

FreeDV is an open, free digital voice system. Instead of the hiss and fading of ordinary SSB voice, a FreeDV signal carries speech as data, so a weak station sounds clear until the signal drops out altogether. Its current modes are called **RADE** (Radio Autoencoder): a neural network turns speech into a compact signal about 1.5 kHz wide and back again. **RADE V1** is the mode of FreeDV 2 and the one most stations use. **RADE V2**, new in FreeDV 3, is narrower and copes better with a drifting radio. Older FreeDV modes (700D, 700E, 1600) are no longer part of FreeDV and are not decoded.

On the waterfall a FreeDV signal is a flat block about 1.5 kHz wide, unlike the uneven shape of SSB speech. It is sent on USB, like data modes, on every band.

## Where and when to hear it

FreeDV stations gather on a few frequencies. RustSDR offers FreeDV's own list (dial frequencies, USB):

- **40 m · 7.174 MHz:** the busiest spot in Europe, in the evenings and at weekends.
- **20 m · 14.236 MHz:** the main FreeDV frequency worldwide, in daytime.
- **80 m · 3.640 MHz:** evenings and nights, nearby countries.
- **17 m · 18.118 MHz**, **15 m · 21.313 MHz** and **10 m · 28.330 MHz:** daytime long distance when the bands are open.

Activity comes and goes; weekends are best. The [FreeDV Reporter](https://qso.freedv.org/) website shows who is on the air right now and where.

## What you need

- **Reception below 30 MHz.** A plain RTL-SDR needs its direct-sampling mode (Settings › Device) or an upconverter. The RTL-SDR Blog V4 has one built in. A HackRF, an Airspy HF+ or an SDRplay covers shortwave directly.
- **A shortwave antenna.** A long wire outdoors, 10 m or more, or an active loop. The dongle's small antenna does not work here.
- **The desktop app.** The browser version cannot load the decoder.
- **The FreeDV decoder, installed once** (below). It needs an internet connection the first time, CMake and a C compiler.

## Installing the decoder

RustSDR uses the FreeDV project's own decoder, a library called librade from the project's [rade_c](https://github.com/freedv/rade_c) code (BSD licence). RustSDR does not include it. Instead, it builds it on your computer when you ask:

1. Get the build tools, if you do not have them yet:
   - **macOS:** run `xcode-select --install` for the compiler, and install CMake (`brew install cmake` with Homebrew, or from cmake.org).
   - **Linux (Debian, Ubuntu, Raspberry Pi OS):** `sudo apt install cmake build-essential`.
   - **Linux (Fedora):** `sudo dnf install cmake gcc`.
2. In RustSDR, open **Decode › FreeDV digital voice** and press **Start**. The page says the decoder is not installed. Press **Install FreeDV decoder**.

   Or, on the command line: `rustsdr freedv install`.
3. Wait a minute or two. RustSDR downloads the source of rade_c release 2.0.0 from GitHub (about 46 MB) and checks it against a fixed checksum, so a changed or damaged download is refused. CMake then downloads the Opus code that rade_c uses and checks it the same way. Then RustSDR builds the library and keeps only that one file (about 25 MB) in its settings folder, in `freedv/`. The source and the build files are deleted.

A receiver that is already running picks the decoder up within a few seconds. `rustsdr freedv status` tells you whether it is installed and where.

**Windows:** building it inside RustSDR is not supported yet, because the FreeDV project builds its Windows library with MinGW-w64 rather than Visual Studio. Build `rade.dll` as the rade_c README describes and put it in RustSDR's settings folder as `%APPDATA%\rustsdr\freedv\rade.dll`.

**A decoder built elsewhere:** set the environment variable `RUSTSDR_RADE_LIB` to the library's path, and RustSDR uses that one instead.

**Removing it:** delete the `freedv` folder in RustSDR's settings folder (`~/Library/Application Support/rustsdr/` on macOS, `~/.config/rustsdr/` on Linux).

## Listening

1. Open **Decode › FreeDV digital voice**, pick a band (14.236 MHz in daytime, 7.174 MHz in the evening) and press **Start**. RustSDR tunes there in USB.
2. Look at the waterfall for a flat block about 1.5 kHz wide just above the dial frequency. The page says "Listening for FreeDV…" until a signal is found.
3. Once it locks, the page says **Receiving FreeDV** with the signal-to-noise ratio and how far the signal is off tune, and the speech plays. Between transmissions it is silent: FreeDV sends nothing while nobody talks.

When a FreeDV 2 station (RADE V1) ends a transmission, it sends its callsign in a short end-of-over frame, as the FreeDV Reporter shows it. RustSDR reads it, shows it as the last callsign and lists it under **Stations heard** on the page. RADE V2 sends no callsign this way.

The decoder follows a signal that is a few tens of Hz off by itself. For RADE V2 it also says when you should tune up or down a little (about 60 Hz). If you hear nothing on a signal that looks like FreeDV, try the other **Mode** (RADE V1 or V2).

To listen beside another receiver, add the decoder on its own VFO as with the other decoders: it decodes the signal above that receiver's frequency.

## Mondrian

**Mondrian** is another neural digital voice for HF, made outside the FreeDV project (github.com/ibelinp/mondrian-vocoder, MIT licence). Pick **Mondrian** next to RADE V1 and V2 on the page. Its signal is 2.3 kHz wide, 47 carriers from 350 to 2650 Hz above the dial in USB, and the receiver finds it by itself up to about 200 Hz off tune, in about a fifth of a second.

RustSDR's Mondrian receiver is its own port of the Mondrian library and needs no download for this part. While it hears a station the page says **Receiving Mondrian 1** with the SNR (in 3 kHz) and how far off tune it is. "Mondrian 1" is the signal number: stations with the same number understand each other. Every station sends its callsign and locator, repeated every 4.8 s, and the page shows them once read and lists the **stations heard**, newest first. The end of each transmission is marked, so the receiver stops at once; the page counts the transmissions heard.

Below the status, four small displays show what the receiver sees:

- **Constellation:** the last frame's 188 equalized carriers. The voice carriers are the speech network's own values, so they form a round cloud rather than a grid; the station ID's carriers sit at +1 and −1 on the horizontal axis.
- **SNR per carrier:** each carrier's SNR, 350 Hz on the left to 2650 Hz on the right. A dip is a notch from multipath or an interfering signal; the speech network treats those carriers as missing.
- **Impulse response:** the channel as the latest pilot saw it, over about 8 ms. One spike is a single path; more spikes are echoes from different layers of the ionosphere.
- **Search:** what the last search for a signal saw, the pilot correlation over 240 ms as a ratio to its mean. A spike above the dashed line locks the receiver. It changes only while nothing is locked.

**The voice** needs the speech network's weights, which RustSDR does not include. The page offers two downloads from the mondrian-vocoder project on GitHub: **Mondrian voice** (15 MB, the best sound) and **Mondrian Lite voice** (3.2 MB, a quarter of the computing, a little rougher on good signals). Both receive every Mondrian 1 station. Each download is checked against the checksum the project publishes, so a changed or damaged file is refused, and is kept in RustSDR's settings folder in `freedv/`; the full one is used when both are there. On the command line: `rustsdr freedv mondrian` or `rustsdr freedv mondrian-lite`. The weights were trained on public speech collections under CC BY 4.0. The page then says which weights it plays the voice with. `RUSTSDR_MONDRIAN_WEIGHTS` points to a weights file kept elsewhere (only the published ones are accepted). The browser build cannot load the weights, so there it shows the station ID without the voice. To remove the voice, delete `mondrian.bin` or `mondrian_lite.bin` in that folder.

**On the map:** [hamdv.rfcake.com](https://hamdv.rfcake.com) is a public live map of who is on Mondrian and who hears them. In **Settings › Network › Report what you hear**, type your callsign and locator and tick **Show my station and the Mondrian stations I hear on hamdv.rfcake.com**. It is off until you tick it. The map is public: anyone can see your callsign, locator, dial frequency and what you hear. While the decoder runs in Mondrian mode, RustSDR keeps a connection to the map (the FreeDV Reporter's protocol at the map's own address, mode `MONDRIAN1`), shows your station as a listener, and about once a second while it hears a signal reports its SNR and, once read from that signal, the station's callsign. Only callsigns the receiver decoded are sent, and only Mondrian goes there; nothing goes to the FreeDV Reporter.

The demo radio has a Mondrian station on 14.236 MHz (W1MDR, FN31): it sends 10 s overs with made-up voice values, so its station ID is real and its voice is not.

## Writing down what is said

Press **💬** on the FreeDV page (next to Mode) to transcribe the speech, as with any receiver. Each transmission becomes one line in the **Transcript** window, with the time and frequency, and is saved to the day's transcript file. The speech model runs on your computer; nothing is sent anywhere. The first time, RustSDR asks you to download a speech model in **Settings › Transcription** (the "base" model is a good start).

FreeDV speech is clean once it is decoded, so it transcribes well. Callsigns spelled in the phonetic alphabet come out as words ("Oscar Zulu …").

## From the command line and from assistants

- `rustsdr listen --device rtlsdr --freq 14.236M --decode freedv` plays FreeDV through the speakers and prints its status twice a second as JSON lines. `--decode 'freedv:{"mode":"v2"}'` picks RADE V2, `'freedv:{"mode":"mondrian"}'` Mondrian (each station ID read is one `freedv_station` line, as is each RADE V1 end-of-over callsign), and `--out speech.wav` writes the speech to a file instead.
- `rustsdr freedv install` and `rustsdr freedv status` install the decoder and say where it is.
- AI assistants connected over MCP can add the decoder with `add_channel` (plugin `freedv`), read its status from the channel's events, and transcribe it with `set_transcription`, the same as a receiver; `freedv_install` builds the decoder.

## Nothing decodes?

- Check that someone is on the air: FreeDV Reporter shows active stations, and a FreeDV signal is a flat block about 1.5 kHz wide on the waterfall.
- Put the dial on the frequency the station gives, in USB. The signal must lie above the dial, not on it.
- Try the other mode: a RADE V2 station is not heard in V1 and the other way round.
- On an RTL-SDR, turn on direct sampling (or set the upconverter offset).
- Correct the radio's frequency error (ppm, Settings › Device) if the signal is more than about 50 Hz off; RADE V2 in particular does not follow a large offset.
- If the page says the decoder could not start, read its message: "only one FreeDV receiver can run at a time" means another FreeDV receiver already has the decoder (it allows one).
- If the install fails, the page shows the last lines of the build. Usually CMake or the compiler is missing, or the download was blocked.

## Legal and privacy

Amateur radio is meant to be heard by anyone: in most countries listening to it is allowed, and FreeDV is not encrypted. Transcripts stay on your computer. Nothing is reported anywhere unless you switch on the hamdv.rfcake.com map, which is public. This is not legal advice.

## How it works

RustSDR gives the decoder the slice from the dial frequency to 3.9 kHz above it, as complex samples at 8 kHz. The decoder finds the OFDM signal, follows its timing and frequency, and turns it into the features of a speech vocoder (FARGAN), which make 16 kHz speech. When a station stops sending, a short end-of-over frame marks the end of the transmission; RustSDR counts those. The decoder's callsign text in that frame is not read yet.

Mondrian sends 120 ms frames of one pilot symbol and four data symbols. The pilots are Zadoff-Chu chirps whose direction alternates from frame to frame, so a tuning error and a timing error move their correlation peaks in opposite directions and the receiver can tell them apart. It measures the channel at each pilot, smooths it across the carriers, interpolates between pilots and equalizes each carrier. Three carriers of every data symbol carry the station ID at 25 bit/s: the callsign packed as in FT8 (28 bits) and a 4-character locator (15 bits), with an 11-bit CRC and a rate-1/2 convolutional code; the receiver adds up every repeat until the CRC holds. The other 44 carriers are the voice: the speech network's own numbers, sent as they are, with no bitstream. RustSDR hands them to the network with each carrier's SNR, so a faded carrier counts as missing rather than wrong, and the network makes 16 kHz speech. The network runs on your computer (RustSDR's port of the Mondrian library's C code); between transmissions, and when the pilots fade away, the sound is muted rather than turned into voice-like noise.

## Links

- [FreeDV](https://freedv.org/): the project, with the FreeDV program for your own station.
- [freedv/rade_c](https://github.com/freedv/rade_c): the decoder RustSDR builds, with its API notes.
- [FreeDV Reporter](https://qso.freedv.org/): who is on the air now.
- [ibelinp/mondrian-vocoder](https://github.com/ibelinp/mondrian-vocoder): Mondrian, its signal (`docs/waveform.md`) and its C library.
- [hamdv.rfcake.com](https://hamdv.rfcake.com): who is on Mondrian now.
- [Signal Identification Wiki: FreeDV](https://www.sigidwiki.com/wiki/FreeDV)
