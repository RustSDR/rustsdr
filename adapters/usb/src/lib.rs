//! USB transport shared by the hardware drivers. Drivers speak the async `Control` trait, so the same
//! driver code runs over nusb natively and over nusb's WebUSB backend in the browser, and over fakes in tests.

mod link;
pub use link::Link;

use nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient};

/// Vendor control transfers to the device (recipient: device).
#[allow(async_fn_in_trait)]
pub trait Control {
    async fn control_in(&mut self, request: u8, value: u16, index: u16, len: u16) -> Result<Vec<u8>, String>;
    async fn control_out(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<(), String>;
}

/// Streaming bulk OUT as a transmitting driver sees it (`BulkOut` natively, a fake in tests).
pub trait BulkWrite: Send {
    /// Queues bytes; each full transfer goes out at once, waiting while all are in flight.
    fn write(&mut self, data: &[u8]) -> Result<(), String>;
    /// Pads the last transfer with zeros, sends one more transfer of zeros so the last samples
    /// leave the radio's buffer, and waits until everything has gone out.
    fn finish(&mut self) -> Result<(), String>;
    /// Drops what is queued and in flight, at once.
    fn cancel(&mut self);
    /// Times a transfer was sent with none left in flight: the radio had run out of samples.
    fn underflows(&self) -> u64 {
        0
    }
}

/// Run a driver future to completion on the calling thread (native drivers are synchronous ports).
#[cfg(not(target_arch = "wasm32"))]
pub fn block_on<F: std::future::Future>(f: F) -> F::Output {
    pollster::block_on(f)
}

/// A claimed interface 0 of an opened device.
pub struct Usb(nusb::Interface);

// WebUSB has no timeouts; nusb ignores this there.
const TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

impl Control for Usb {
    async fn control_in(&mut self, request: u8, value: u16, index: u16, len: u16) -> Result<Vec<u8>, String> {
        let req = ControlIn { control_type: ControlType::Vendor, recipient: Recipient::Device, request, value, index, length: len };
        self.0.control_in(req, TIMEOUT).await.map_err(|e| format!("USB request {request} ({value:#06x}/{index:#06x}): {e}"))
    }

    async fn control_out(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<(), String> {
        let req = ControlOut { control_type: ControlType::Vendor, recipient: Recipient::Device, request, value, index, data };
        self.0.control_out(req, TIMEOUT).await.map_err(|e| format!("USB request {request} ({value:#06x}/{index:#06x}): {e}"))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::*;
#[cfg(target_arch = "wasm32")]
pub use web::*;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::Usb;
    use nusb::MaybeFuture;
    use nusb::transfer::{Bulk, Buffer, In, Interrupt, Out};
    use std::time::Duration;

    /// Connected devices matching any of `ids` (VID, PID).
    pub fn list(ids: &[(u16, u16)]) -> Vec<nusb::DeviceInfo> {
        nusb::list_devices().wait().map(|d| d.filter(|d| ids.contains(&(d.vendor_id(), d.product_id()))).collect()).unwrap_or_default()
    }

    /// Stable id for a device on this machine.
    pub fn device_id(d: &nusb::DeviceInfo) -> String {
        // Many cheap dongles all report the same serial (e.g. 00000001): then only the port tells them apart.
        let shared = |s: &str| list(&[(d.vendor_id(), d.product_id())]).iter().filter(|o| o.serial_number() == Some(s)).count() > 1;
        match d.serial_number() {
            Some(s) if !s.is_empty() && !shared(s) => s.to_string(),
            // The physical port, so the id survives re-enumeration and replugging into the same socket.
            _ => format!("usb{}-{}", d.bus_id(), d.port_chain().iter().map(u8::to_string).collect::<Vec<_>>().join(".")),
        }
    }

    /// USB-reset a device, then find it again (it may re-enumerate with a new address).
    pub fn reset(d: &nusb::DeviceInfo, ids: &[(u16, u16)]) -> Result<nusb::DeviceInfo, String> {
        let id = device_id(d);
        let device = d.open().wait().map_err(|e| format!("cannot open the device: {e}"))?;
        let _ = device.reset().wait();
        drop(device);
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(found) = list(ids).into_iter().find(|n| device_id(n) == id) {
                return Ok(found);
            }
        }
        Err("the device did not come back after a USB reset".into())
    }

    /// Open a device and claim interface 0.
    pub fn open(d: &nusb::DeviceInfo) -> Result<Usb, String> {
        let device = d.open().wait().map_err(|e| format!("cannot open the device: {e}"))?;
        // macOS creates no interfaces for some devices (e.g. the MSi2500) until the configuration is set again.
        if d.interfaces().next().is_none() || device.active_configuration().is_err() {
            device.set_configuration(1).wait().map_err(|e| format!("cannot configure the device: {e}"))?;
        }
        // Linux: a kernel driver (e.g. DVB for RTL-SDR) may own the interface.
        #[cfg(target_os = "linux")]
        let iface = device.detach_and_claim_interface(0).wait();
        #[cfg(not(target_os = "linux"))]
        let iface = device.claim_interface(0).wait();
        iface.map(Usb).map_err(|e| format!("cannot claim the device (is another program using it?): {e}"))
    }

    impl Usb {
        /// Select an alternate setting of interface 0 (some devices only expose their bulk endpoint there).
        pub fn set_alt_setting(&self, alt: u8) -> Result<(), String> {
            self.0.set_alt_setting(alt).wait().map_err(|e| format!("cannot select USB alternate setting {alt}: {e}"))
        }

        pub fn bulk_in(&self, endpoint: u8, transfers: usize, transfer_len: usize) -> Result<BulkIn, String> {
            let ep = self.0.endpoint::<Bulk, In>(endpoint).map_err(|e| e.to_string())?;
            Ok(BulkIn { ep, transfers, transfer_len, data: Vec::new(), errors: 0 })
        }

        pub fn bulk_out(&self, endpoint: u8, transfers: usize, transfer_len: usize) -> Result<BulkOut, String> {
            let ep = self.0.endpoint::<Bulk, Out>(endpoint).map_err(|e| e.to_string())?;
            Ok(BulkOut { ep, transfers, transfer_len, buf: None, sent: false, underflows: 0 })
        }

        /// Interrupt IN (HID-style input reports), one transfer in flight.
        pub fn interrupt_in(&self, endpoint: u8) -> Result<InterruptIn, String> {
            self.0.endpoint::<Interrupt, In>(endpoint).map(InterruptIn).map_err(|e| e.to_string())
        }
    }

    pub struct InterruptIn(nusb::Endpoint<Interrupt, In>);

    impl InterruptIn {
        /// The next report, or `None` if nothing arrived within `timeout` (the request stays queued).
        pub fn read(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, String> {
            if self.0.pending() == 0 {
                let buf = self.0.allocate(self.0.max_packet_size());
                self.0.submit(buf);
            }
            let Some(c) = self.0.wait_next_complete(timeout) else { return Ok(None) };
            c.status.map_err(|e| format!("the device was disconnected or stalled: {e}"))?;
            Ok(Some(c.buffer[..c.actual_len].to_vec()))
        }
    }

    impl Drop for InterruptIn {
        fn drop(&mut self) {
            self.0.cancel_all();
            while self.0.pending() > 0 && self.0.wait_next_complete(Duration::from_millis(500)).is_some() {}
        }
    }

    /// Streaming bulk OUT: fills `transfer_len`-byte transfers and keeps at most `transfers` in flight.
    pub struct BulkOut {
        ep: nusb::Endpoint<Bulk, Out>,
        transfers: usize,
        transfer_len: usize,
        buf: Option<Buffer>,
        sent: bool,
        underflows: u64,
    }

    fn status(c: nusb::transfer::Completion) -> Result<(), String> {
        c.status.map_err(|e| format!("the radio was unplugged or stopped taking samples ({e})"))
    }

    impl BulkOut {
        /// Waits for the oldest transfer in flight; a transfer that takes over 2 s fails the stream.
        fn reap(&mut self) -> Result<(), String> {
            status(self.ep.wait_next_complete(Duration::from_secs(2)).ok_or("the radio stopped taking samples")?)
        }

        fn send(&mut self) -> Result<(), String> {
            // Reap what has gone out: none left in flight means the radio ran dry before this one.
            while self.ep.pending() > 0
                && let Some(c) = self.ep.wait_next_complete(Duration::ZERO)
            {
                status(c)?;
            }
            if self.sent && self.ep.pending() == 0 {
                self.underflows += 1;
            }
            while self.ep.pending() >= self.transfers {
                self.reap()?;
            }
            if let Some(b) = self.buf.take() {
                self.ep.submit(b);
                self.sent = true;
            }
            Ok(())
        }
    }

    impl super::BulkWrite for BulkOut {
        fn write(&mut self, mut data: &[u8]) -> Result<(), String> {
            while !data.is_empty() {
                let len = self.transfer_len;
                let buf = self.buf.get_or_insert_with(|| self.ep.allocate(len));
                let n = (len - buf.len()).min(data.len());
                buf.extend_from_slice(&data[..n]);
                data = &data[n..];
                if buf.len() == len {
                    self.send()?;
                }
            }
            Ok(())
        }

        fn finish(&mut self) -> Result<(), String> {
            let len = self.transfer_len;
            if let Some(b) = &mut self.buf {
                b.extend_fill(len - b.len(), 0);
                self.send()?;
            }
            let mut zeros = self.ep.allocate(len);
            zeros.extend_fill(len, 0);
            self.buf = Some(zeros);
            self.send()?;
            while self.ep.pending() > 0 {
                self.reap()?;
            }
            Ok(())
        }

        fn cancel(&mut self) {
            self.buf = None;
            self.ep.cancel_all();
            while self.ep.pending() > 0 {
                if self.ep.wait_next_complete(Duration::from_millis(500)).is_none() {
                    break;
                }
            }
        }

        fn underflows(&self) -> u64 {
            self.underflows
        }
    }

    impl Drop for BulkOut {
        fn drop(&mut self) {
            super::BulkWrite::cancel(self);
        }
    }

    /// Streaming bulk IN: keeps `transfers` requests in flight and hands out completed chunks in order.
    pub struct BulkIn {
        ep: nusb::Endpoint<Bulk, In>,
        transfers: usize,
        transfer_len: usize,
        data: Vec<u8>,
        /// Failed transfers in a row.
        errors: u32,
    }

    impl BulkIn {
        pub fn is_streaming(&self) -> bool {
            self.ep.pending() > 0
        }

        /// Queue transfers until `transfers` are in flight (devices that need a start command after this).
        pub fn submit_all(&mut self) {
            while self.ep.pending() < self.transfers {
                let buf = self.ep.allocate(self.transfer_len);
                self.ep.submit(buf);
            }
        }

        /// Wait for the next chunk of bytes, submitting transfers first if streaming has not started.
        pub fn next_chunk(&mut self) -> Result<&[u8], String> {
            self.submit_all();
            let c = self.ep.wait_next_complete(Duration::from_secs(2)).ok_or("the device stopped sending samples")?;
            if let Err(e) = c.status {
                self.stop();
                // A lone failed transfer (macOS "not responding", a stall after a busy moment) is
                // usually transient: clear the endpoint and go on. Unplugged, or 3 in a row: give up.
                if matches!(e, nusb::transfer::TransferError::Disconnected) || self.errors >= 3 {
                    return Err(format!("the radio was unplugged or stopped responding: plug it in again and press Start ({e})"));
                }
                self.errors += 1;
                if let Err(h) = self.ep.clear_halt().wait() {
                    return Err(format!("the radio was unplugged or stopped responding: plug it in again and press Start ({e}, then {h})"));
                }
                return self.next_chunk();
            }
            self.errors = 0;
            self.data.clear();
            self.data.extend_from_slice(&c.buffer[..c.actual_len]);
            self.ep.submit(c.buffer);
            Ok(&self.data)
        }

        /// Cancel all transfers and wait for them to finish.
        pub fn stop(&mut self) {
            self.ep.cancel_all();
            while self.ep.pending() > 0 {
                if self.ep.wait_next_complete(Duration::from_millis(500)).is_none() {
                    break;
                }
            }
        }
    }

    impl Drop for BulkIn {
        fn drop(&mut self) {
            self.stop();
        }
    }
}
