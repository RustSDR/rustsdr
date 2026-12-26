# JS8 chat

JS8 is a slow but very robust text chat mode that radio amateurs use on shortwave, and RustSDR shows the messages it hears.

## What it is

JS8 lets radio amateurs type messages to each other over thousands of kilometres. It borrows the signal design of FT8, so it can be read even when you cannot hear it in the noise. Unlike FT8, it carries free text: conversations, notes for others and "heartbeat" messages that say "I am here", sent to one station, a group or everyone (`@ALLCALL`). Long messages span several 15-second periods.

## Where and when to hear it

JS8 sits a few kHz above FT8 on each band. Listen in USB on the dial frequency:

- **40 m, 7.078 MHz:** the busiest band. Day and night, all over Europe. Evenings are best from Denmark.
- **20 m, 14.078 MHz:** daytime, with stations far outside Europe.
- **80 m, 3.578 MHz:** evenings and nights, mostly nearby countries.
- **30 m, 10.130 MHz:** day and night.
- **17 m, 15 m and 10 m** (18.104, 21.078, 28.078 MHz): daytime, and only when the sun is active.
- **60 m, 5.353 MHz** and **160 m, 1.8435 MHz:** evenings and winter nights, nearby countries (60 m only where your licence allows it).

Expect a few stations at a time, not the dozens you see on FT8.

## What you need

- **A radio that receives shortwave.** An RTL-SDR needs direct sampling (the Q input on dongles that have one, such as the RTL-SDR Blog V3) for bands up to about 14 MHz, or an upconverter for all of them. A HackRF also covers shortwave.
- **An HF antenna.** A wire of 10–20 m, outdoors and as high as you can, works far better than anything indoors.
- **A correct clock.** Your computer's clock must be right to within about one second. Turn on automatic time setting.

## What you will see in RustSDR

As soon as a whole transmission can be in, and again every 1.5 s until the period ends, the decoder looks at the period so far (as JS8Call does), so most messages appear a second or two before the 15-second period is over; each appears once. Every message decoded appears in the list: time, signal-to-noise ratio, audio offset, sender, recipient and text. Grid squares (rough locations) are shown when a station sends one. Licensed amateurs who have set up transmitting (Settings › Transmit) get a compose box above the list; click a station to reply to it. A message goes out only when you click **Send** or one of the ready-made message buttons; pressing Enter does not send. Without CAT control (VOX), you first tick *My rig's dial is on …* once per session, and again when the dial changes. AI assistants (MCP) can only put a message in the box; you still click Send.

Above the list: a **UTC clock**; **All speeds** decodes Normal, Fast, JS8 40, Slow and JS8 60 at once (JS8 60, JS8Call's experimental 4-second speed, can also be picked on its own); the decoder's clock drift (the mean time offset of what it decodes) with **Correct now**, a manual offset and **Automatic** correction; and **Save periods as WAV** (Recordings/JS8). The **Input** meter shows the audio level the decoder gets, in dB as JS8Call's meter; **TX attenuation** sets how far below full scale your transmit audio goes (the same setting as the level in Settings › Transmit). **QSY to centre** moves the dial so your offset sits at the centre you set (1500 Hz by default, a thin line on the waterfall); with CAT the rig's dial moves with it, otherwise the rig follows when you send. **Call activity** lists who was heard on this band (SNR, offset, how long ago, grid, distance and bearing from your locator), with JS8Call's icons: ⚑ a message from it waits in your inbox, ★ it sent you something (it hears you), ☎ it called CQ in the last 5 minutes, x blocked. Hover a callsign to see whom it hears and who heard it. Click a callsign to reply, right-click to copy it or hide it. The activity of every band is kept across restarts (`js8_activity.json` in the settings folder), up to the 2000 stations heard most recently per band. **Log QSO** writes the contact to `js8call_log.adi` (ADIF) in the settings folder; **Download country list** fetches AD1C's cty.dat (only when you click) to show the country of a callsign. In the compose box, **CQ**, **HB**, **Reply** and **HW CPY?** use your texts from Settings › Transmit › JS8 station (macros like `<MYGRID4>` are filled in), **Save** keeps a text as a button, and a warning names characters JS8 cannot send. The station, group or relay path and the command you type show as coloured pills. Words that are not in JS8's dictionary are named (they go out in pieces and take longer), and buttons under the box complete the word you are typing from the dictionary. When a station's free text stops without its last frame, the list shows a missing-frame mark (`……`) at its offset after one and a half periods; the end-of-transmission mark (`♦`) and that mark are set in Settings › Transmit › JS8 station.

As in JS8Call, the audio offset cannot go below 500 Hz, transmitting waits while a directed message to you is still arriving, and decoding pauses while your rig is keyed and for 2 s after (Slow: 4 s), so your own signal is not decoded.

Settings › Transmit › **Radio control**: Hamlib rigctld (CAT), a **PTT command** of yours (run with `on` and `off`; `%1` in it is replaced), or VOX. With **Start rigctld for me**, RustSDR starts rigctld itself with your rig's model number, CAT port, speed, data bits, stop bits and handshake, and keys PTT by CAT or by the DTR or RTS line of a serial port (model 1, Hamlib's dummy rig, means a PTT line only, no CAT). **Split** (Rig or Fake It, as in JS8Call) keeps your transmit audio at 1500–2000 Hz and moves the transmit dial instead. **Test PTT** keys the rig for one second without audio, after the same checks as Send. Under the inbox, **Undirected text only near …** hides text not addressed to anyone unless it is within ±10 Hz of your offset, and the **Decode** range drops everything outside the audio offsets you set (0–3200 Hz, the whole passband, by default).

## JS8Call API

Programs written for JS8Call can read what RustSDR hears: turn on Settings › Network › *Serve the JS8Call API on port 2242* (off by default). It speaks JS8Call's API, one JSON object `{"type", "value", "params"}` per line, over TCP on 127.0.0.1:2242 and by UDP to 127.0.0.1:2242, this computer only.

- Sent on its own: `RX.ACTIVITY`, `RX.DIRECTED`, `RX.SPOT`, `STATION.CALLSIGN`, `RIG.FREQ`, and `PING` every 15 s.
- Answered (with the request's `_ID`): `STATION.GET_CALLSIGN`, `STATION.GET_GRID`, `STATION.GET_INFO`, `STATION.GET_STATUS`, `RIG.GET_FREQ`, `RX.GET_TEXT`, `RX.GET_CALL_ACTIVITY`, `RX.GET_BAND_ACTIVITY`, `RX.GET_CALL_SELECTED`, `TX.GET_TEXT`, `MODE.GET_SPEED`, `INBOX.GET_MESSAGES` (optionally for one `CALLSIGN`).
- Changed on request: `STATION.SET_GRID`, `STATION.SET_INFO`, `STATION.SET_STATUS`, `MODE.SET_SPEED`, `RIG.SET_FREQ` (moves only the receiver and your audio offset), `INBOX.STORE_MESSAGE` (held for that station, answered with `INBOX.MESSAGE` and its `ID`).
- `TX.SEND_MESSAGE` and `TX.SET_TEXT` only put the text in the transmit box, when transmitting is set up; nothing goes out until you click Send.

Settings › Network also sends to other logging programs, each off by default: **WSJT-X UDP messages** (every decode with the dial frequency and mode, a heartbeat every 15 s and each logged QSO, to 127.0.0.1:2237; FT8, FT4 and WSPR decodes go there too), the **N1MM Logger+** ADIF broadcast of each logged QSO (127.0.0.1:2333), and each logged QSO to **N3FJP**'s logging API (TCP, 127.0.0.1:1100). Under *Report what you hear*, **PSK Reporter** gets the stations you hear, **JS8NET** gets what you hear as JS8Call sends it (spot.js8call.com, once a minute), and **APRS-IS** gets the position of a station that sends its locator to `@APRSIS`, filed under your callsign.

## Inbox

With your callsign set (Settings › Transmit), the **📥 Inbox** above the list collects what is meant for you:

- **Messages** sent to you (`MSG`), also when they came over relays (shown as `K2DEF via W9XYZ`) or were fetched from a station that stored them.
- **Waiting:** a station says it holds a message for you, with the command to fetch it (`W9XYZ QUERY MSG 42`).
- **Overheard deposits** and **relays in transit** to you, and **acks** of your own messages.
- **Held for others:** messages someone asked your station to store.

Settings › Transmit › **JS8 station** holds what JS8Call would answer with: joined groups (their messages land in the inbox too), INFO and STATUS texts, your CQ, HB and reply texts, allow and block lists, ignoring @ALLCALL, heartbeat acknowledgements (how often per station, a block list, not during a QSO), relaying, an idle watchdog, and an RX block list that hides stations altogether. A toast tells you when something new for you arrives; each inbox entry can be deleted.

Under it, **What JS8Call would answer** shows, for each request to you (`SNR?`, `GRID?`, `HEARING?`, `MSG`, `QUERY MSGS`, heartbeats…), the exact reply JS8Call sends by itself with its default settings, or why it would stay silent. Copy the text, or click **Send** if transmitting is set up. RustSDR never answers by itself. The inbox stays on this computer (`js8_inbox.json` in the settings folder).

## Scan

*🔍 Scan bands* on the card hops round the bands in its list, 32 s on each, until you stop it, and lists what was decoded on each band in the latest round; click one to start the decoder there. Only the dial changes: nothing is sent. The radio is busy meanwhile.

## Nothing decodes?

- Check the computer clock. A few seconds off and nothing decodes.
- Make sure the mode is USB and the radio is on the dial frequency, not on a signal.
- On an RTL-SDR, check that direct sampling or the converter setting is on.
- Lower the gain. Strong broadcast stations near 7 MHz can overload a dongle with no filter in front.
- Try another band or time. 20 m is often empty at night; 80 m is quiet at midday.

## Legal and privacy

Amateur radio is open by nature: anyone may listen, and messages must not be encrypted. Transmitting needs an amateur radio licence, in Denmark as in every other country. RustSDR only transmits if you have set up a transceiver and confirmed your licence, and only when you click Send. This is not legal advice.

## Links

- [JS8Call](https://js8call.com/): the program that defined JS8, with its guide.
- [IARU Region 1 band plans](https://www.iaru-r1.org/on-the-air/band-plans/): where each mode belongs on the amateur bands in Europe.
- [Signal Identification Wiki: JS8](https://www.sigidwiki.com/wiki/JS8)
