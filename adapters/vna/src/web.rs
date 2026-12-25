//! The browser's serial port (WebSerial, Chrome and Edge): the user picks the analyser, then its
//! streams are read and written as promises. A read that has not finished is kept for the next
//! call, so a timeout never loses bytes.

use super::link::Device;
use js_sys::{Array, Promise, Reflect, Uint8Array};
use wasm_bindgen_futures::JsFuture;
use web_sys::wasm_bindgen::{JsCast, JsValue};

pub struct WebPort {
    port: web_sys::SerialPort,
    reader: web_sys::ReadableStreamDefaultReader,
    writer: web_sys::WritableStreamDefaultWriter,
    pending: Option<Promise>,
    left: Vec<u8>,
}

fn text(e: JsValue) -> String {
    e.dyn_ref::<js_sys::Error>().and_then(|e| e.message().as_string()).unwrap_or_else(|| format!("{e:?}"))
}

/// Shows the browser's port chooser for NanoVNAs and opens the one picked. Must run soon after a
/// click (the browser requires a user gesture).
pub async fn request() -> Result<Device, String> {
    let serial = web_sys::window().ok_or("no browser window")?.navigator().serial();
    if JsValue::from(serial.clone()).is_undefined() {
        return Err("This browser has no WebSerial: use Chrome or Edge on a desktop".into());
    }
    let f = web_sys::SerialPortFilter::new();
    f.set_usb_vendor_id(super::VID);
    f.set_usb_product_id(super::PID);
    let opts = web_sys::SerialPortRequestOptions::new();
    opts.set_filters(&[f]);
    let port = JsFuture::from(serial.request_port_with_options(&opts)).await.map_err(|e| format!("No analyser picked ({})", text(e)))?;
    JsFuture::from(port.open(&web_sys::SerialOptions::new(115_200)))
        .await
        .map_err(|e| format!("Could not open the analyser (is another tab or program using it?): {}", text(e)))?;
    let reader = port.readable().get_reader().unchecked_into();
    let writer = port.writable().get_writer().map_err(text)?;
    Ok(Device::Web(WebPort { port, reader, writer, pending: None, left: Vec::new() }))
}

impl WebPort {
    pub(crate) async fn write(&mut self, data: &[u8]) -> Result<(), String> {
        JsFuture::from(self.writer.write_with_chunk(&Uint8Array::from(data))).await.map(drop).map_err(|e| format!("The analyser's port failed: {}", text(e)))
    }

    pub(crate) async fn read(&mut self, buf: &mut [u8], ms: u32) -> Result<usize, String> {
        if self.left.is_empty() {
            let reader = &self.reader;
            let p = self.pending.get_or_insert_with(|| reader.read()).clone();
            let timer = Promise::new(&mut |done, _| {
                if let Some(w) = web_sys::window() {
                    _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&done, ms as i32);
                }
            });
            let r = JsFuture::from(Promise::race(&Array::of2(&p, &timer))).await.map_err(|e| format!("The analyser's port failed (unplugged?): {}", text(e)))?;
            // The timer resolves with nothing; a read with {value, done}.
            if r.is_undefined() {
                return Ok(0);
            }
            self.pending = None;
            if Reflect::get(&r, &"done".into()).ok().and_then(|d| d.as_bool()) == Some(true) {
                return Err("The analyser's port closed (unplugged?)".into());
            }
            self.left = Reflect::get(&r, &"value".into()).ok().and_then(|v| v.dyn_into::<Uint8Array>().ok()).map(|a| a.to_vec()).unwrap_or_default();
        }
        let n = buf.len().min(self.left.len());
        buf[..n].copy_from_slice(&self.left[..n]);
        self.left.drain(..n);
        Ok(n)
    }
}

impl Drop for WebPort {
    /// Frees the port so it can be opened again: the browser keeps it open (even after the cable
    /// is pulled) until its streams are unlocked and it is closed.
    fn drop(&mut self) {
        let (reader, writer, port) = (self.reader.clone(), self.writer.clone(), self.port.clone());
        wasm_bindgen_futures::spawn_local(async move {
            _ = JsFuture::from(reader.cancel()).await;
            reader.release_lock();
            writer.release_lock();
            _ = JsFuture::from(port.close()).await;
        });
    }
}
