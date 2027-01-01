# Digital voice (DMR, dPMR, NXDN, P25, YSF, D-Star, M17)

Many two-way radios now talk digitally, and RustSDR shows who is talking and plays the speech when it is not encrypted.

## What it is

Digital radios send speech as data, together with who is talking, to whom, and sometimes a position or text message. Several systems exist:

- **DMR:** used by businesses, public transport and radio amateurs. One channel carries two calls at once (two time slots).
- **dPMR:** used by businesses and by licence-free dPMR446 walkie-talkies.
- **NXDN:** a business system, also used by some radio amateurs.
- **P25:** mostly used by public safety services in North America.
- **System Fusion (YSF), D-Star and M17:** amateur radio systems.

RustSDR decodes the call information of all of these and plays their speech. M17 voice (Codec 2) now plays too.

## Where and when to hear it

- **Amateur DMR repeaters on 70 cm:** Denmark has amateur DMR repeaters on 70 cm. 438.6125 MHz is a typical repeater output; check a Danish repeater list for the ones near you. 433.450 MHz is a common DMR simplex frequency.
- **dPMR446 / DMR446:** licence-free digital walkie-talkies on 446.1–446.2 MHz.
- **System Fusion and D-Star repeaters** on 2 m and 70 cm.

Danish police, fire and ambulance services use the national TETRA network (SINE). It is encrypted; see the [TETRA](tetra.md) page. Amateur repeaters are busiest in the evening and at weekends.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An antenna for the band.** A quarter-wave whip for 70 cm is about 17 cm; for 2 m about 50 cm.

## What you will see in RustSDR

Each call shows the system (with its colour code, channel code, RAN or NAC), the radio ID and the talkgroup or called radio, or call signs for amateur modes, the talker alias, any position sent during the call, and the duration or message. Each call also shows its bit error rate (BER): the share of bits the voice error correction had to fix, green below 2 %, amber up to 5 %, red above (5 % and up breaks up). DMR control blocks for call alert, radio check and emergency are named, and P25 Motorola and L3Harris control messages are named. Some Capacity Max sites send their control blocks with a checksum that is not the standard one; RustSDR reads such a block once it repeats, so their channel grants show. Text messages and positions appear as they arrive; DMR radios send positions as Motorola LRRP or ETSI LIP reports, and requests for them are listed too (for example "every 600 s"). System Fusion radios with GPS send their position in the data part of their frames; it shows like the others, and the station appears on the map under its callsign. Text sent in System Fusion data frames is shown as it is, but that format is not public, so treat it as a best guess. For DMR you can choose to play slot 1, slot 2, both, or the slot whose call started first. P25 control channels are decoded too.

Tick **Save each call as WAV** under Play speech (desktop app, off by default) to keep every call as its own WAV file (8 kHz, 16-bit mono) in the `Calls` folder of the recordings folder. Each file is named after the call's start time (UTC), protocol, DMR slot, talkgroup or called radio and caller, for example `…_DMR_slot1_TG262_from2620123.wav`. Followed trunked calls are saved too. Encrypted and locked-out calls are not saved, and nothing is saved while speech is off.

While frames decode, a symbol diagram above the list shows the level of each symbol after a sync, as SDR++ shows for M17: four thin bands at the lines mean a clean signal; smeared or drifting bands mean noise, mistuning or too much or too little deviation.

With a squelch set on the receiver the decoder runs on, the decoder searches for frames only while the channel is over that squelch, so a quiet channel costs little CPU: it keeps the last 0.5 s and searches it first when the squelch opens, so the start of a call is not lost, and goes on 1.5 s after the level falls. With no squelch it searches all the time.

Tick **🔬 Probes inside** on the card to see the eye of the demodulated signal: the four FSK
levels of DMR and the other 4FSK modes (4FSK has no IQ constellation).


## P25 Phase 2

Newer P25 systems put two calls on one channel (Phase 2, two time slots), much like DMR. RustSDR decodes the Phase 2 voice channels: who is talking on each slot, the talkgroup, and the speech, with the same slot choice as DMR. Phase 2 speech is scrambled with the system's identity (WACN, system and NAC). RustSDR learns these from the P25 control channel, so the easiest way to hear Phase 2 is to start on the control channel and turn on **Follow trunked calls**: Phase 2 calls are then followed to the right channel and slot. A Phase 2 channel tuned by hand only plays once its system identity has been heard on it. Encrypted Phase 2 calls are marked with their algorithm and key number and stay silent. Phase 2 control channels and the 4-slot and H-D8PSK channel types are shown but not followed. Synthetic tests only so far: untested on a real Phase 2 system.

## NXDN trunked systems

On an NXDN Type-C control channel (NXDN48 or NXDN96) RustSDR shows the site (system, site code, its control channels, neighbour sites and services) and every call assignment. With **Follow trunked calls** on, it tunes to each call at the call's own rate. NXDN does not send its frequencies, so enter each channel number and its frequency in the channel table once per system; one table serves all sites of the system. Systems that send frequencies directly (DFA) are read too, but that part of NXDN is not public, so treat it as a best guess. Type-D (IDAS) repeaters are recognised: which repeater a group's call is on, and the site number. Here the channel table maps repeater numbers to frequencies. Encrypted calls are marked and stay silent.

## MPT 1327 trunked systems

MPT 1327 is an older trunking standard for analog FM radios, still used by companies, utilities and transport in parts of Europe, Asia and Australia. Its control channel sends a constant warble of 1200 baud data, which RustSDR reads in the same decoder: the system identity (four hex digits), the Aloha invitations, acknowledgements and calls (ahoys), and each go-to-channel (GTC): who calls whom and on which channel number. Radios show as prefix/ident (for example `12/345`); the From › To column shows them as one number (prefix × 8192 + ident). The calls themselves are analog FM speech on the traffic channel: listen to them with NFM. The same message repeated within 10 seconds is shown once.

## EDACS trunked systems

EDACS is a trunking system for analog FM (and ProVoice digital) radios, found mostly on 800 MHz in North America. Its control channel sends 9600 bit/s data on wide sites and 4800 bit/s on narrow ones; RustSDR listens for both at once in the same decoder. It shows the site number, each channel assignment (group call, radio-to-radio call, all call and phone interconnect, with the caller and the logical channel number, LCN), logins, statuses and neighbour sites. Groups on standard sites show as a number and as agency-fleet-subfleet (for example `765 (AFS 05-155)`). Sites with extended addressing do not say so on the air: pick protocol `edacs-ea` for them. ProVoice calls are digital with a proprietary voice codec: their assignments say "ProVoice (not decoded)" and are never followed. Analog calls are followed like MPT 1327 ones once the site's channel table (LCN → frequency) is entered; listen to the speech with NFM. Sites that scramble their control channel with a site key (ESK) are not read. Synthetic tests only so far.

## Scan

**Available now:** under the card, the *scan list* tunes each frequency in turn, stays 2 seconds, and stays longer while a call is heard (3 seconds after it ends). Lines can be locked out or tied to a system and colour code, NAC or RAN, and a DSD+ list can be imported. *Survey* sweeps a band again and again and names the system on each carrier; any row can go onto the scan list. *Repeaters* (after the RadioID.net download in the Directory) lists a country's amateur DMR repeaters; click one to listen. The 📶 Band monitor also shows which channels are in use.

## Nothing decodes?

- Correct the frequency error (ppm). Digital voice fails when the dongle is a few kHz off.
- Use NFM with a 12.5 kHz channel, centred on the signal.
- Lower the gain. Overload makes the signal look right in the waterfall but breaks the data.
- If calls are listed but stay silent, they are encrypted. That is by design.
- TETRA has its own decoder; see the [TETRA](tetra.md) page.
- For DMR, try the other time slot.

## Legal and privacy

Amateur digital voice is open by rule: it must not be encrypted, and anyone may listen. Business and public service radio is private. In Denmark and the rest of the EU, you may not share, record for others or use what you hear on channels that are not meant for the public. RustSDR never decrypts anything: encrypted calls are marked and stay silent. This is not legal advice.

## Links

- [ETSI TS 102 361-1](https://www.etsi.org/deliver/etsi_ts/102300_102399/10236101/): the DMR air interface standard (all versions).
- [ETSI TS 102 490](https://www.etsi.org/deliver/etsi_ts/102400_102499/102490/): dPMR.
- [JARL D-STAR](https://www.jarl.com/d-star/): the D-Star specification.
- [M17 Project](https://m17project.org/)
- [Wikipedia: Digital mobile radio](https://en.wikipedia.org/wiki/Digital_mobile_radio)
- [Signal Identification Wiki: DMR](https://www.sigidwiki.com/wiki/Digital_Mobile_Radio_%28DMR%29), [dPMR](https://www.sigidwiki.com/wiki/Digital_Private_Mobile_Radio_%28dPMR%29), [NXDN](https://www.sigidwiki.com/wiki/Next_Generation_Digital_Narrowband_%28NXDN%29), [P25](https://www.sigidwiki.com/wiki/Project_25_%28P25%29), [System Fusion](https://www.sigidwiki.com/wiki/Yaesu_System_Fusion), [D-STAR](https://www.sigidwiki.com/wiki/D-STAR), [M17](https://www.sigidwiki.com/wiki/M17_RF_Protocol), [MPT1327](https://www.sigidwiki.com/wiki/MPT1327), [EDACS](https://www.sigidwiki.com/wiki/EDACS)
