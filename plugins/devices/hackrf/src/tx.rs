//! HackRF transmit (desktop). Half-duplex: the radio is opened for transmit on its own, so a
//! receiver on it must let go first (`sdr_session::Engine::transmit` does that and reopens it after).
//! Every way out turns the transmitter off: `stop`, an error, and a drop. The firmware's underrun
//! limit turns it off too if this program hangs or dies mid-transmission.

use crate::hackrf::{self, HackRf, MODE_OFF, MODE_TRANSMIT};
use sdr_core::iq::{IqFormat, encode};
use sdr_core::{Complex32, DeviceInfo, Error, Result};
use sdr_plugin_api::{TxDevice, TxSettings};
use sdr_usb::{BulkWrite, Control, block_on};

/// Missing samples, in seconds, after which the firmware stops transmitting by itself.
const UNDERRUN_S: f64 = 0.5;

pub struct HackRfTx<U: Control + Send, W: BulkWrite> {
    info: DeviceInfo,
    dev: HackRf<U>,
    out: W,
    on: bool,
    bytes: Vec<u8>,
}

impl<U: Control + Send, W: BulkWrite> HackRfTx<U, W> {
    /// `dev` is open and idle (`HackRf::open` leaves it in mode OFF).
    pub fn new(info: DeviceInfo, dev: HackRf<U>, out: W) -> Self {
        Self { info, dev, out, on: false, bytes: Vec::new() }
    }

    fn setup(&mut self, s: &TxSettings) -> hackrf::Result<()> {
        block_on(async {
            self.dev.set_mode(MODE_OFF).await?;
            self.dev.set_sample_rate(s.rate).await?;
            self.dev.set_frequency(s.freq_hz).await?;
            self.dev.set_amp(s.amp).await?;
            self.dev.set_txvga_gain(s.gain_db).await?;
            // Older firmware refuses the request; the host's own stops still apply.
            let _ = self.dev.set_tx_underrun_limit((s.rate * 2.0 * UNDERRUN_S) as u32).await;
            self.on = true;
            self.dev.set_mode(MODE_TRANSMIT).await
        })
    }

    /// Transmitter off: drop the queue, mode OFF, amplifier off, gain 0. Errors are ignored: the
    /// radio may be gone, and every step is tried.
    fn off(&mut self) {
        self.on = false;
        self.out.cancel();
        block_on(async {
            let _ = self.dev.set_mode(MODE_OFF).await;
            let _ = self.dev.set_amp(false).await;
            let _ = self.dev.set_txvga_gain(0).await;
        });
    }
}

impl<U: Control + Send, W: BulkWrite> TxDevice for HackRfTx<U, W> {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn start(&mut self, s: &TxSettings) -> Result<()> {
        self.setup(s).map_err(|e| {
            self.off();
            Error::Device(e)
        })
    }

    fn write(&mut self, iq: &[Complex32]) -> Result<()> {
        if !self.on {
            return Err(Error::Device("the HackRF is not transmitting".into()));
        }
        self.bytes.clear();
        encode(IqFormat::Cs8, iq, &mut self.bytes);
        self.out.write(&self.bytes).map_err(|e| {
            self.off();
            Error::Device(e)
        })
    }

    fn underflows(&self) -> u64 {
        self.out.underflows()
    }

    /// Pads with zeros so the last samples leave the radio, then mode OFF.
    fn stop(&mut self) -> Result<()> {
        if !self.on {
            return Ok(());
        }
        let r = self.out.finish();
        self.off();
        r.map_err(Error::Device)
    }
}

impl<U: Control + Send, W: BulkWrite> Drop for HackRfTx<U, W> {
    fn drop(&mut self) {
        self.off();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hackrf::tests::Fake;
    use std::sync::{Arc, Mutex};

    /// What reached the bulk endpoint, and how it ended.
    #[derive(Default)]
    struct Out {
        bytes: Vec<u8>,
        finished: bool,
        cancelled: bool,
    }

    #[derive(Clone, Default)]
    struct FakeOut(Arc<Mutex<Out>>, bool);

    impl BulkWrite for FakeOut {
        fn write(&mut self, data: &[u8]) -> std::result::Result<(), String> {
            if self.1 {
                return Err("stalled".into());
            }
            self.0.lock().unwrap().bytes.extend_from_slice(data);
            Ok(())
        }
        fn finish(&mut self) -> std::result::Result<(), String> {
            self.0.lock().unwrap().finished = true;
            Ok(())
        }
        fn cancel(&mut self) {
            self.0.lock().unwrap().cancelled = true;
        }
    }

    const SET_TRANSCEIVER_MODE: u8 = 1;

    fn tx(out: FakeOut) -> HackRfTx<Fake, FakeOut> {
        let dev = block_on(HackRf::open(Fake::default())).unwrap();
        HackRfTx::new(DeviceInfo { driver: "hackrf".into(), id: "x".into(), label: String::new() }, dev, out)
    }

    fn modes(t: &mut HackRfTx<Fake, FakeOut>) -> Vec<u16> {
        t.dev.usb_mut().0.iter().filter(|w| w.0 == SET_TRANSCEIVER_MODE).map(|w| w.1).collect()
    }

    const S: TxSettings = TxSettings { freq_hz: 433.92e6, rate: 2e6, gain_db: 0, amp: false };

    #[test]
    fn start_write_stop() {
        let out = FakeOut::default();
        let mut t = tx(out.clone());
        assert!(t.write(&[Complex32::new(0.5, 0.0)]).is_err(), "nothing goes out before start");
        t.start(&TxSettings { gain_db: 12, ..S }).unwrap();
        let w = &t.dev.usb_mut().0;
        // Underrun limit: 0.5 s at 2 MS/s = 2 000 000 bytes = 0x1E_8480.
        assert!(w.contains(&(42, 0x8480, 0x1E, vec![])), "{w:?}");
        assert_eq!(w.last().map(|w| (w.0, w.1)), Some((SET_TRANSCEIVER_MODE, 2)));
        assert!(t.dev.usb_mut().1.contains(&(21, 12)), "TX VGA gain 12 dB");
        t.write(&[Complex32::new(0.5, -1.0), Complex32::new(1.0, 0.0)]).unwrap();
        assert_eq!(out.0.lock().unwrap().bytes, [64, 129, 127, 0]);
        t.stop().unwrap();
        assert!(out.0.lock().unwrap().finished);
        assert_eq!(modes(&mut t), [0, 0, 2, 0]);
        assert!(t.write(&[Complex32::default()]).is_err());
    }

    #[test]
    fn off_on_error_on_drop_and_on_a_bad_gain() {
        let mut t = tx(FakeOut(Arc::default(), true));
        t.start(&S).unwrap();
        assert!(t.write(&[Complex32::default()]).is_err());
        assert_eq!(modes(&mut t).last(), Some(&0));

        let out = FakeOut::default();
        let mut t = tx(out.clone());
        t.start(&S).unwrap();
        drop(t);
        assert!(out.0.lock().unwrap().cancelled, "a drop mid-transmission cancels");

        let mut t = tx(FakeOut::default());
        assert!(t.start(&TxSettings { gain_db: 48, ..S }).is_err());
        assert_eq!(modes(&mut t).last(), Some(&0));
        assert!(!modes(&mut t).contains(&2), "never reached TX");
    }
}
