//! Audio output. The stream lives on the thread that created it (cpal streams are not `Send` on
//! every platform); the returned `Producer` can be moved to the DSP thread.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
pub use rtrb::Producer;

pub struct AudioOut {
    _stream: cpal::Stream,
}

/// Names of the sound outputs, the system default first. Asked of the system at most every 2 s
/// (menus call this every frame; listing opens every device on some systems), so a device plugged
/// in shows within 2 s.
pub fn outputs() -> Vec<String> {
    use std::sync::Mutex;
    use std::time::Duration;
    use web_time::Instant;
    static LAST: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, names)) = &*last
        && t.elapsed() < Duration::from_secs(2)
    {
        return names.clone();
    }
    let names = list_outputs();
    *last = Some((Instant::now(), names.clone()));
    names
}

fn list_outputs() -> Vec<String> {
    let host = cpal::default_host();
    let default = host.default_output_device().map(|d| d.to_string());
    let mut names: Vec<String> = host.output_devices().map(|it| it.map(|d| d.to_string()).collect()).unwrap_or_default();
    names.sort_by_key(|n| Some(n) != default.as_ref());
    names.dedup();
    names
}

/// Opens an output device (`None` = system default) at `rate` Hz. The producer takes interleaved
/// stereo (L,R); a mono device gets their average, extra channels get silence. The ring holds
/// `buffer_s` seconds; when it runs dry the output is silent.
// shortcut: fails if the device cannot run at `rate`; add output resampling if a user hits that.
pub fn start(rate: u32, buffer_s: f32, output: Option<&str>) -> Result<(AudioOut, Producer<f32>), String> {
    let host = cpal::default_host();
    let device = match output {
        Some(name) => host.output_devices().map_err(|e| e.to_string())?.find(|d| d.to_string() == name).ok_or(format!("sound output \"{name}\" not found"))?,
        None => host.default_output_device().ok_or("no audio output device")?,
    };
    let config = device
        .supported_output_configs()
        .map_err(|e| e.to_string())?
        .filter(|c| c.sample_format() == cpal::SampleFormat::F32)
        .find_map(|c| c.try_with_sample_rate(rate))
        .ok_or(format!("audio output does not support {rate} Hz float"))?;
    let channels = config.channels() as usize;
    let (producer, mut consumer) = rtrb::RingBuffer::new(2 * (rate as f32 * buffer_s) as usize);
    let stream = device
        .build_output_stream(
            config.into(),
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    // Pop whole frames only, so the sides never swap.
                    let (l, r) = if consumer.slots() >= 2 { (consumer.pop().unwrap_or(0.0), consumer.pop().unwrap_or(0.0)) } else { (0.0, 0.0) };
                    match frame {
                        [m] => *m = (l + r) / 2.0,
                        [a, b, rest @ ..] => {
                            (*a, *b) = (l, r);
                            rest.fill(0.0);
                        }
                        [] => {}
                    }
                }
            },
            |e| eprintln!("audio: {e}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((AudioOut { _stream: stream }, producer))
}

/// gqrx-compatible UDP audio: signed 16-bit little-endian mono, at whatever rate the samples are
/// (48 kHz from the radio channel). Feed it one channel's audio or the mix.
#[cfg(not(target_arch = "wasm32"))]
pub struct UdpAudio {
    socket: std::net::UdpSocket,
    buf: Vec<u8>,
}

#[cfg(not(target_arch = "wasm32"))]
impl UdpAudio {
    /// Samples per datagram: 1 KiB of payload, well under any MTU.
    const PACKET: usize = 512;

    /// Sends to `target`, e.g. "127.0.0.1:7355".
    pub fn new(target: impl std::net::ToSocketAddrs) -> std::io::Result<Self> {
        let target = target.to_socket_addrs()?.next().ok_or(std::io::ErrorKind::AddrNotAvailable)?;
        let socket = std::net::UdpSocket::bind(if target.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
        socket.connect(target)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket, buf: Vec::with_capacity(Self::PACKET * 2) })
    }

    /// Interleaved L,R (the engine's mix) sent as mono (L+R)/2, the gqrx format.
    pub fn send_stereo(&mut self, interleaved: &[f32]) {
        let mono: Vec<f32> = interleaved.as_chunks::<2>().0.iter().map(|[l, r]| (l + r) / 2.0).collect();
        self.send(&mono);
    }

    /// Never blocks; datagrams nobody receives are dropped.
    pub fn send(&mut self, samples: &[f32]) {
        for chunk in samples.chunks(Self::PACKET) {
            self.buf.clear();
            self.buf.extend(chunk.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()));
            let _ = self.socket.send(&self.buf);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #[test]
    fn udp_sends_s16le() {
        let rx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut tx = super::UdpAudio::new(rx.local_addr().unwrap()).unwrap();
        tx.send(&[0.0, 1.0, -1.0, 0.5]);
        let mut buf = [0u8; 64];
        let n = rx.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], &[0, 0, 0xff, 0x7f, 0x01, 0x80, 0xff, 0x3f]);
    }
}
