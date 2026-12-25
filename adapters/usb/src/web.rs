//! Browser (WebUSB, Chrome and Edge) side: the user picks a device, nusb's WebUSB backend opens it,
//! and bulk IN runs as a task that feeds a `Link`. Nothing here blocks the page.

use super::{Link, Usb};
use nusb::transfer::{Bulk, In};
use wasm_bindgen_futures::JsFuture;
pub use wasm_bindgen_futures::spawn_local as spawn;
use web_sys::wasm_bindgen::JsCast;
pub use web_sys::UsbDevice;

/// Shows the browser's device chooser for these (VID, PID) pairs. `Ok(None)`: the user closed it.
/// Must run soon after a click (the browser requires a user gesture).
pub async fn request(ids: &[(u16, u16)]) -> Result<Option<UsbDevice>, String> {
    let usb = web_sys::window().ok_or("no browser window")?.navigator().usb();
    if usb.is_undefined() {
        return Err("Your browser has no WebUSB (use Chrome or Edge)".into());
    }
    let filters: Vec<web_sys::UsbDeviceFilter> = ids
        .iter()
        .map(|&(vid, pid)| {
            let f = web_sys::UsbDeviceFilter::new();
            f.set_vendor_id(vid);
            f.set_product_id(pid);
            f
        })
        .collect();
    match JsFuture::from(usb.request_device(&web_sys::UsbDeviceRequestOptions::new(&filters))).await {
        Ok(d) => Ok(Some(d.unchecked_into())),
        Err(e) if js_name(&e) == "NotFoundError" => Ok(None),
        Err(e) => Err(format!("WebUSB: {}", js_message(&e))),
    }
}

/// A device the page was granted, found again in a dedicated worker (where WebUSB has no chooser):
/// one with these ids and serial number, one not yet open first (the driver knows an open one).
pub async fn granted(vid: u16, pid: u16, serial: Option<&str>) -> Result<UsbDevice, String> {
    let scope: web_sys::WorkerGlobalScope = web_sys::js_sys::global().dyn_into().map_err(|_| "not in a worker")?;
    let usb = scope.navigator().usb();
    if usb.is_undefined() {
        return Err("This browser has no WebUSB in workers: open the page with ?noworker to use a USB radio".into());
    }
    let list = JsFuture::from(usb.get_devices()).await.map_err(|e| format!("WebUSB: {}", js_message(&e)))?;
    let mut same: Vec<UsbDevice> = web_sys::js_sys::Array::from(&list)
        .iter()
        .map(|d| d.unchecked_into::<UsbDevice>())
        .filter(|d| d.vendor_id() == vid && d.product_id() == pid && d.serial_number().filter(|s| !s.is_empty()).as_deref() == serial)
        .collect();
    same.sort_by_key(UsbDevice::opened);
    same.into_iter()
        .next()
        .ok_or_else(|| "The radio worker cannot see the USB radio you picked: unplug it, plug it in again and connect it once more".into())
}

fn js_name(e: &web_sys::wasm_bindgen::JsValue) -> String {
    e.dyn_ref::<web_sys::js_sys::Error>().and_then(|e| e.name().as_string()).unwrap_or_default()
}

fn js_message(e: &web_sys::wasm_bindgen::JsValue) -> String {
    e.dyn_ref::<web_sys::js_sys::Error>().and_then(|e| e.message().as_string()).unwrap_or_else(|| format!("{e:?}"))
}

/// Id of a picked device: its serial number, or VID:PID when it has none.
pub fn device_id(d: &UsbDevice) -> String {
    match d.serial_number() {
        Some(s) if !s.is_empty() => s,
        _ => format!("webusb-{:04x}:{:04x}", d.vendor_id(), d.product_id()),
    }
}

/// USB reset, as the desktop does before opening some radios: a bridge left in a state by an
/// earlier session may otherwise ignore the next one.
pub async fn reset(d: &UsbDevice) -> Result<(), String> {
    let why = |what: &str, e: web_sys::wasm_bindgen::JsValue| format!("{what} ({}: {})", js_name(&e), js_message(&e));
    if !d.opened() {
        JsFuture::from(d.open()).await.map_err(|e| why("cannot open the device", e))?;
    }
    JsFuture::from(d.reset()).await.map_err(|e| why("cannot reset the device", e))?;
    Ok(())
}

/// Open a picked device and claim interface 0.
pub async fn open(d: &UsbDevice) -> Result<Usb, String> {
    // Opened and configured here first: nusb replaces the browser's reason with "see logs", which
    // the page never shows, and it reads descriptors, which the browser refuses while the device has
    // no configuration (macOS leaves some radios unconfigured, the Mini SDR among them).
    let why = |what: &str, e: web_sys::wasm_bindgen::JsValue| format!("{what} ({}: {})", js_name(&e), js_message(&e));
    JsFuture::from(d.open()).await.map_err(|e| why("cannot open the device", e))?;
    if d.configuration().is_none() {
        JsFuture::from(d.select_configuration(1)).await.map_err(|e| why("cannot configure the device", e))?;
    }
    let device = match nusb::Device::from_js(d.clone()).await {
        Ok(device) => device,
        Err(e) => {
            // The same first request nusb makes, to show the browser's reason.
            let setup = web_sys::UsbControlTransferParameters::new(0, web_sys::UsbRecipient::Device, 6, web_sys::UsbRequestType::Standard, 0x0100);
            let reason = match JsFuture::from(d.control_transfer_in(&setup, 18)).await {
                Err(e) => format!("{}: {}", js_name(&e), js_message(&e)),
                Ok(_) => e.to_string(),
            };
            return Err(format!("the device opened, but reading its USB descriptors failed ({reason})"));
        }
    };
    let iface = device.claim_interface(0).await;
    iface.map(Usb).map_err(|e| format!("cannot claim the device (is another program or tab using it? On Windows it needs the WinUSB driver): {e}"))
}

/// Close the device; in-flight transfers end with an error.
pub async fn close(d: &UsbDevice) {
    let _ = JsFuture::from(d.close()).await;
}

impl Usb {
    /// Select an alternate setting of interface 0 (some devices only expose their bulk endpoint there).
    pub async fn set_alt_setting(&self, alt: u8) -> Result<(), String> {
        self.0.set_alt_setting(alt).await.map_err(|e| format!("cannot select USB alternate setting {alt}: {e}"))
    }

    pub fn bulk_in(&self, endpoint: u8, transfers: usize, transfer_len: usize) -> Result<BulkIn, String> {
        let ep = self.0.endpoint::<Bulk, In>(endpoint).map_err(|e| e.to_string())?;
        Ok(BulkIn { ep, transfers, transfer_len })
    }
}

// shortcut: no bulk OUT in the browser, so no radio transmits there; add `transferOut` through
// nusb's WebUSB endpoint (as `BulkIn` reads) when the HackRF's Transmit tab comes to the browser build.

/// Streaming bulk IN for the browser: `start` hands it to a task.
pub struct BulkIn {
    ep: nusb::Endpoint<Bulk, In>,
    transfers: usize,
    transfer_len: usize,
}

impl BulkIn {
    /// Keep `transfers` reads in flight and append what arrives to `link` until it closes. A failed
    /// transfer (unplugged, stalled) reports the error and closes the link.
    pub fn start<C: 'static>(mut self, link: Link<C>) {
        spawn(async move {
            while self.ep.pending() < self.transfers {
                let buf = self.ep.allocate(self.transfer_len);
                self.ep.submit(buf);
            }
            while !link.is_closed() {
                let c = self.ep.next_complete().await;
                if let Err(e) = c.status {
                    if !link.is_closed() {
                        link.fail(format!("the radio was unplugged or stopped responding: plug it in again and press Start ({e})"));
                        link.close();
                    }
                    return;
                }
                link.push(&c.buffer[..c.actual_len]);
                self.ep.submit(c.buffer);
            }
        });
    }
}
