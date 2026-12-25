//! Plain-language titles and advice for error messages, shared by the desktop app and the web receiver.

/// (title, what to do) for an error message.
pub fn explain(raw: &str) -> (&'static str, &'static str) {
    let e = raw.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
    if has(&[
        "tuners are supported",
        "tuner not supported",
        "unknown tuner",
    ]) {
        (
            "This radio's tuner is not supported yet",
            "RustSDR recognised the USB stick but not the tuner chip inside it. Press Diagnose to make a report you can send to the developers (or give to an AI assistant) so a driver can be added.",
        )
    } else if has(&["same samples over and over"]) {
        (
            "The radio is stuck",
            "It keeps sending the same block of samples instead of radio, so the spectrum shows only noise. Unplug the stick, wait 5 seconds, plug it back in and press Retry.",
        )
    } else if has(&["stopped sending samples"]) {
        (
            "The radio stopped sending",
            "Disconnect the radio's USB cable, wait 5 seconds and connect it again (directly to the computer, not through a hub), then press Retry. If it keeps happening, lower the sample rate in the Radio tab.",
        )
    } else if has(&["busy: used by"]) {
        (
            "That radio on the Pi is in use",
            "Another computer is using this radio through rustsdr-node. Close it there, or open another radio on the same Pi.",
        )
    } else if has(&["rustsdr-node"]) {
        (
            "Could not reach the Raspberry Pi",
            "Check that rustsdr-node runs on it (sudo systemctl status rustsdr-node), that this computer can reach it (same network, or both on Tailscale) and the address and port (7373). Then press Retry.",
        )
    } else if has(&[
        "cannot claim",
        "exclusive access",
        "busy",
        "resource busy",
        "0xe00002c5",
    ]) {
        (
            "Another program is using this radio",
            "Close other programs that use it (SDR++, gqrx, SDRangel, rtl_tcp, dump1090, a running `rustsdr serve` / `rustsdr listen`, or another RustSDR window), or switch to the tab where it is already open. Then press Retry.",
        )
    } else if has(&["access denied", "permission", "eacces", "not permitted"]) {
        (
            "No permission to use this USB device",
            "Linux: install the udev rules for your radio (e.g. the rtl-sdr or hackrf package) and replug it. Windows: install the WinUSB driver for the radio with Zadig. Then press Retry.",
        )
    } else if has(&[
        "not found",
        "no such device",
        "no device",
        "disconnected",
        "unplugged",
    ]) && !has(&["file", "path"])
    {
        (
            "The radio is not connected",
            "Plug the radio in (directly, not through an unpowered hub), wait a few seconds and press Retry or Rescan.",
        )
    } else if has(&[
        "stall",
        "timeout",
        "timed out",
        "pipe",
        "transfer",
        "overflow",
        "0xe00002e8",
        "0xe00002ed",
    ]) {
        (
            "USB communication with the radio failed",
            "Unplug the radio and plug it back in, preferably into a port on the computer itself rather than a hub, then press Retry. If it keeps happening, lower the sample rate.",
        )
    } else if has(&["frequency", "out of range", "cannot tune"]) {
        (
            "This radio cannot tune there",
            "Pick a frequency inside the radio's range: RTL-SDR about 26 MHz – 1.7 GHz (lower with direct sampling; a stick with an FC2580 tuner 146–308 and 438–924 MHz), Mini SDR 0.15 – 30, 64 – 960 and 1450 – 1680 MHz, HackRF 1 MHz – 6 GHz.",
        )
    } else if has(&["the radio delivers only"]) {
        (
            "The radio is losing samples",
            "Lower the view width (sample rate) in the Radio tab. If it stays at 0 %, the radio sends nothing: unplug it, plug it in again and press Retry.",
        )
    } else if has(&["sample rate", "samplerate"]) {
        (
            "That sample rate is not supported",
            "Choose one of the rates offered in the Receiver section.",
        )
    } else if has(&["sound", "audio", "output device", "cpal"]) {
        (
            "No sound output",
            "Pick another output in the 🎧 menu at the top right, or plug your headphones back in. Receiving continues without sound.",
        )
    } else if has(&["no such file", "file", "path", "recording", "wav"]) {
        (
            "Could not open that recording",
            "Check the file name and that it is an IQ recording (.cu8, .cs8, .cs16, .cf32 or .wav). Add ?rate=…&freq=… to the path if the format cannot tell the sample rate.",
        )
    } else if has(&["outside this recording"]) {
        (
            "That frequency is not in this recording",
            "A recording only contains the band it was made with. Pick a frequency inside the spectrum shown.",
        )
    } else if has(&["settings"]) {
        (
            "Settings could not be saved",
            "Check that your user can write to the folder named in the message. Your current settings still work until you quit.",
        )
    } else {
        (
            "Something went wrong",
            "Try again. If it keeps happening, press Copy error and include the text when reporting the problem.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::explain;

    #[test]
    fn common_errors_get_advice() {
        let (title, todo) = explain("device error: the device stopped sending samples");
        assert_eq!(title, "The radio stopped sending");
        assert!(todo.starts_with("Disconnect the radio's USB cable"));
        assert_eq!(explain("device error: cannot claim the device (is another program using it?): could not open interface for exclusive access (error 0xe00002c5)").0, "Another program is using this radio");
        assert_eq!(
            explain("usb: transfer stall (0xe00002e8)").0,
            "USB communication with the radio failed"
        );
        assert_eq!(
            explain("No sound output: no default device").0,
            "No sound output"
        );
        assert_eq!(explain("weird").0, "Something went wrong");
        assert_eq!(explain("The radio delivers only 0 % of its 2.00 MS/s: samples are lost. Lower the view width (sample rate)").0, "The radio is losing samples");
        assert_eq!(explain("device error: the Mini SDR stopped sending samples (0 USB reads came back, 0 bytes). Unplug it").0, "The radio stopped sending");
        assert_eq!(explain("device error: the RTL-SDR keeps sending the same samples over and over instead of radio: unplug it").0, "The radio is stuck");
        assert_eq!(explain("device error: E4000 tuner detected; only R820T/R820T2/R828D, FC2580 and FC0013 tuners are supported").0, "This radio's tuner is not supported yet");
    }
}
