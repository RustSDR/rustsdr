# DSC (marine distress calls)

Digital Selective Calling is how ships call each other and coast stations by number, including distress alerts, and RustSDR shows those calls.

## What it is

DSC is part of the global maritime safety system (GMDSS). Instead of calling by voice and hoping someone listens, a ship's radio sends a short digital call to a number. That number is the MMSI, a 9-digit identity that every ship radio and coast station has. A call can be routine, or a safety, urgency or distress call. A distress alert can be sent with one button, and it includes the ship's position when the radio has GPS. After the DSC call, the talking happens by voice on another channel.

## Where and when to hear it

- **VHF channel 70, 156.525 MHz:** calls between ships and coast stations, within about 30–50 km. In Denmark, the coastal radio network watches channel 70 along the coast. Leisure boats call each other too, especially in summer.
- **MF 2187.5 kHz:** the medium-wave distress and safety frequency, heard hundreds of kilometres away, further at night.

Traffic is irregular. You may see routine calls and tests a few times an hour near a busy harbour. Real distress alerts are rare. Danish ship MMSIs begin with 219 or 220.

## What you need

- **For channel 70:** any RTL-SDR or HackRF and a marine VHF or 2 m antenna (a quarter-wave whip at 156 MHz is about 48 cm). Height and a view of the sea help.
- **For 2187.5 kHz:** reception below 30 MHz: an RTL-SDR with direct sampling or an upconverter, and a long-wire antenna outdoors.
- No special sample rate is needed.

## What you will see in RustSDR

Each call shows its format and category (routine, safety, urgency, distress), the caller's MMSI, who it was for, the nature of distress if given, and whether the error check passed. Distress alerts with a position appear on the map.

## Scan

No scan is needed for channel 70. *🔍 Scan bands* on the card hops round the bands in its list, 60 s on each, until you stop it, and lists what was decoded on each band in the latest round; click one to start the decoder there. Only the dial changes: nothing is sent. The radio is busy meanwhile. It visits channel 70 and 2187.5 kHz.

## Nothing decodes?

- Wait. DSC calls are short and come at random, sometimes minutes or hours apart.
- On channel 70, look for short bursts in the waterfall. Nothing at all for hours usually means the antenna cannot see the coast.
- Correct the frequency error (ppm) if bursts sit off-centre.
- For 2187.5 kHz, turn on direct sampling (or the converter) on an RTL-SDR, and use the button: it tunes 1.7 kHz below in USB.
- Lower the gain if nearby transmitters overload the dongle.

## Legal and privacy

DSC calls are radio communications between ships and coast stations. In Denmark and the rest of the EU you may generally receive them, but you should not publish or use the content of calls that are not meant for you. If you see a distress alert, the rescue services and nearby ships will almost certainly have received it too. This is not legal advice.

## Links

- [ITU-R M.493](https://www.itu.int/rec/R-REC-M.493): the DSC standard.
- [Wikipedia: Digital selective calling](https://en.wikipedia.org/wiki/Digital_selective_calling)
- [Wikipedia: Global Maritime Distress and Safety System](https://en.wikipedia.org/wiki/Global_Maritime_Distress_and_Safety_System)
- [Signal Identification Wiki: GMDSS Digital Selective Calling](https://www.sigidwiki.com/wiki/GMDSS_Digital_Selective_Calling)
