//! LoRaWAN frame headers on the public sync word 0x34: the MAC header, and the frame header and
//! port of data frames (LoRaWAN L2 1.0.x, see KNOWLEDGE.md § Provenance). Device addresses and
//! EUIs become per-session labels; payloads stay opaque (length only); the frame counter is left out.

use sdr_plugin_api::Labels;
use serde_json::{Value, json};

/// Decodes a frame into the `mesh` event payload; None if it is not a LoRaWAN R1 join request,
/// join accept or data frame. Devices are labelled in `devices`, join servers in `servers`.
pub fn decode(pkt: &[u8], devices: &mut Labels, servers: &mut Labels) -> Option<Value> {
    let &mhdr = pkt.first()?;
    // RFU bits clear and major version 0 (LoRaWAN R1).
    if mhdr & 0x1F != 0 {
        return None;
    }
    let mtype = mhdr >> 5;
    match mtype {
        // JoinEUI (8), DevEUI (8), DevNonce (2), MIC (4), all little-endian.
        0 if pkt.len() == 23 => Some(json!({
            "network": "lorawan",
            "kind": "join request",
            "from": devices.label(&pkt[9..17]),
            "to": format!("join server #{}", servers.number(&pkt[1..9])),
        })),
        // Encrypted as a whole: nothing to read.
        1 if matches!(pkt.len(), 17 | 33) => Some(json!({ "network": "lorawan", "kind": "join accept", "from": "network", "to": "device" })),
        2..=5 if pkt.len() >= 12 => {
            let fctrl = pkt[5];
            let fopts = (fctrl & 0x0F) as usize;
            // FPort and FRMPayload: what is left after the 7-byte frame header, its options and the 4-byte MIC.
            let body = pkt.len().checked_sub(12 + fopts)?;
            let up = mtype % 2 == 0;
            let device = devices.label(&pkt[1..5]);
            let (from, to) = if up { (device, "network".into()) } else { ("network".into(), device) };
            Some(json!({
                "network": "lorawan",
                "kind": if up { "uplink" } else { "downlink" },
                "from": from,
                "to": to,
                "confirmed": mtype >= 4,
                "adr": fctrl & 0x80 != 0,
                "ack": fctrl & 0x20 != 0,
                "fopts_len": fopts,
                "fport": (body > 0).then(|| pkt[8 + fopts]),
                "payload_len": body.saturating_sub(1),
            }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_uplink() {
        // Confirmed uplink, DevAddr 0x26011F3C, ADR + 2 bytes of FOpts, FCnt 0x0107, FPort 10, 5 bytes payload, MIC.
        let mut pkt = vec![0x80, 0x3C, 0x1F, 0x01, 0x26, 0x82, 0x07, 0x01, 0x02, 0x03, 10];
        pkt.extend([0xAA; 5]);
        pkt.extend([0xEE; 4]);
        let (devices, servers) = (&mut Labels::default(), &mut Labels::default());
        let v = decode(&pkt, devices, servers).unwrap();
        assert_eq!(
            v,
            json!({ "network": "lorawan", "kind": "uplink", "from": "device #1", "to": "network", "confirmed": true,
                    "adr": true, "ack": false, "fopts_len": 2, "fport": 10, "payload_len": 5 })
        );
        // The same address keeps its label; neither the address nor the counter shows.
        assert_eq!(decode(&pkt, devices, servers).unwrap()["from"], "device #1");
        let s = v.to_string().to_lowercase();
        assert!(!s.contains("26011f3c") && !s.contains(&0x2601_1F3Cu32.to_string()), "{s}");

        // Unconfirmed, MAC commands only: no port, no payload.
        let mac = [0x40, 1, 2, 3, 4, 0x00, 0, 0, 0xEE, 0xEE, 0xEE, 0xEE];
        let v = decode(&mac, devices, servers).unwrap();
        assert_eq!((v["from"].as_str(), v["fport"].is_null(), v["payload_len"].as_u64()), (Some("device #2"), true, Some(0)));
        // Too short for its FOpts length, or not major version 0.
        assert_eq!(decode(&[0x40, 1, 2, 3, 4, 0x0F, 0, 0, 0, 0, 0, 0], devices, servers), None);
        assert_eq!(decode(&[0x41, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0], devices, servers), None);
    }

    #[test]
    fn join_request() {
        let mut pkt = vec![0x00];
        pkt.extend([0x70, 0xB3, 0xD5, 0x7E, 0xD0, 0x00, 0x00, 0x01]); // JoinEUI
        pkt.extend([0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]); // DevEUI
        pkt.extend([0x34, 0x12, 0xEE, 0xEE, 0xEE, 0xEE]); // DevNonce, MIC
        let v = decode(&pkt, &mut Labels::default(), &mut Labels::default()).unwrap();
        assert_eq!(v, json!({ "network": "lorawan", "kind": "join request", "from": "device #1", "to": "join server #1" }));
        assert_eq!(decode(&pkt[..22], &mut Labels::default(), &mut Labels::default()), None);
    }
}
