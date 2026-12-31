//! Audio output, and capture from a sound input (a transceiver's audio for the packet station).
//! The stream lives on the thread that created it (cpal streams are not `Send` on every platform);
//! the returned `Producer` / `Consumer` can be moved to the DSP thread.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
pub use rtrb::{Consumer, Producer};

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

/// Linear interpolation from the stream's rate to the sound card's, one stereo frame at a time.
struct Rate {
    /// Input frames per output frame.
    step: f64,
    pos: f64,
    a: (f32, f32),
    b: (f32, f32),
}

impl Rate {
    fn new(from: u32, to: u32) -> Self {
        // pos 2: the first call takes two frames, so the first output is the first input frame.
        Self { step: from as f64 / to as f64, pos: 2.0, a: (0.0, 0.0), b: (0.0, 0.0) }
    }

    /// The next output frame; `pop` gives the next input frame.
    fn next(&mut self, mut pop: impl FnMut() -> (f32, f32)) -> (f32, f32) {
        while self.pos >= 1.0 {
            (self.a, self.b) = (self.b, pop());
            self.pos -= 1.0;
        }
        let k = self.pos as f32;
        self.pos += self.step;
        (self.a.0 + (self.b.0 - self.a.0) * k, self.a.1 + (self.b.1 - self.a.1) * k)
    }
}

/// Clock-drift correction: the radio (or a file paced by the computer's clock) and the sound card
/// never run at exactly the same rate, so the ring slowly fills up (and drops) or runs dry (and
/// clicks). This nudges the resampler's ratio, at most 0.5% (under a tenth of a semitone), to hold
/// the ring near [`Drift::TARGET_S`].
struct Drift {
    /// The ring's fill level, smoothed over about 2 s, seconds.
    fill_s: f64,
}

impl Drift {
    const TARGET_S: f64 = 0.05;
    const MAX: f64 = 0.005;
    const SMOOTH_S: f64 = 2.0;

    /// The factor for the resampler's step after `dt_s` of output, with `fill_s` in the ring.
    fn factor(&mut self, fill_s: f64, dt_s: f64) -> f64 {
        self.fill_s += (fill_s - self.fill_s) * (dt_s / Self::SMOOTH_S).min(1.0);
        1.0 + ((self.fill_s - Self::TARGET_S) / Self::TARGET_S * Self::MAX).clamp(-Self::MAX, Self::MAX)
    }
}

/// Opens an output device (`None` = system default) at `rate` Hz. The producer takes interleaved
/// stereo (L,R); a mono device gets their average, extra channels get silence. The ring holds
/// `buffer_s` seconds; when it runs dry the output is silent. A sound card that cannot run at
/// `rate` runs at its own rate and the sound is resampled (linear interpolation).
pub fn start(rate: u32, buffer_s: f32, output: Option<&str>) -> Result<(AudioOut, Producer<f32>), String> {
    let host = cpal::default_host();
    let device = match output {
        Some(name) => host.output_devices().map_err(|e| e.to_string())?.find(|d| d.to_string() == name).ok_or(format!("sound output \"{name}\" not found"))?,
        None => host.default_output_device().ok_or("no audio output device")?,
    };
    let float: Vec<_> = device.supported_output_configs().map_err(|e| e.to_string())?.filter(|c| c.sample_format() == cpal::SampleFormat::F32).collect();
    let config = float
        .iter()
        .find_map(|c| c.try_with_sample_rate(rate))
        .or_else(|| device.default_output_config().ok().filter(|c| c.sample_format() == cpal::SampleFormat::F32))
        .or_else(|| float.first().map(|c| c.with_max_sample_rate()))
        .ok_or("audio output does not take float samples")?;
    let channels = config.channels() as usize;
    let mut resample = Rate::new(rate, config.sample_rate());
    let (step, out_rate) = (resample.step, config.sample_rate() as f64);
    let mut drift = Drift { fill_s: Drift::TARGET_S };
    let (producer, mut consumer) = rtrb::RingBuffer::new(2 * (rate as f32 * buffer_s) as usize);
    let stream = device
        .build_output_stream(
            config.into(),
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let fill_s = consumer.slots() as f64 / 2.0 / rate as f64;
                resample.step = step * drift.factor(fill_s, data.len() as f64 / channels.max(1) as f64 / out_rate);
                for frame in data.chunks_mut(channels) {
                    // Pop whole frames only, so the sides never swap.
                    let (l, r) = resample.next(|| if consumer.slots() >= 2 { (consumer.pop().unwrap_or(0.0), consumer.pop().unwrap_or(0.0)) } else { (0.0, 0.0) });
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

pub struct AudioIn {
    _stream: cpal::Stream,
}

/// Names of the sound inputs, the system default first.
pub fn inputs() -> Vec<String> {
    let host = cpal::default_host();
    let default = host.default_input_device().map(|d| d.to_string());
    let mut names: Vec<String> = host.input_devices().map(|it| it.map(|d| d.to_string()).collect()).unwrap_or_default();
    names.sort_by_key(|n| Some(n) != default.as_ref());
    names.dedup();
    names
}

/// Opens a sound input (`None` = system default) at its own rate; returns the mono samples (the
/// first channel) through a ring holding about 2 s, and that rate. When the reader falls behind,
/// new samples are dropped.
pub fn capture(input: Option<&str>) -> Result<(AudioIn, Consumer<f32>, f64), String> {
    open_input(input, false)
}

/// As [`capture`], but the first two channels as interleaved left, right frames (right is 0 on a
/// mono input): a sound card as an IQ input, left = I and right = Q.
pub fn capture_stereo(input: Option<&str>) -> Result<(AudioIn, Consumer<f32>, f64), String> {
    open_input(input, true)
}

fn open_input(input: Option<&str>, stereo: bool) -> Result<(AudioIn, Consumer<f32>, f64), String> {
    let host = cpal::default_host();
    let device = match input {
        Some(name) => host.input_devices().map_err(|e| e.to_string())?.find(|d| d.to_string() == name).ok_or(format!("sound input \"{name}\" not found"))?,
        None => host.default_input_device().ok_or("no sound input device")?,
    };
    let config = device.default_input_config().map_err(|e| e.to_string())?;
    if config.sample_format() != cpal::SampleFormat::F32 {
        return Err("sound input does not give float samples".into());
    }
    let (channels, rate) = (config.channels().max(1) as usize, config.sample_rate());
    let (mut producer, consumer) = rtrb::RingBuffer::new(if stereo { 4 } else { 2 } * rate as usize);
    let stream = device
        .build_input_stream(
            config.into(),
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                for frame in data.chunks(channels) {
                    if !stereo {
                        let _ = producer.push(frame[0]);
                    } else if producer.slots() >= 2 {
                        // Whole frames only, so I and Q never swap.
                        let _ = producer.push(frame[0]);
                        let _ = producer.push(frame.get(1).copied().unwrap_or(0.0));
                    }
                }
            },
            |e| eprintln!("audio input: {e}"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((AudioIn { _stream: stream }, consumer, rate as f64))
}

/// Signed 16-bit little-endian PCM of the engine's interleaved L,R mix: as it is in stereo, else
/// mono (L+R)/2 (gqrx's format). What the UDP and TCP audio outputs send.
pub fn pcm16(interleaved: &[f32], stereo: bool) -> Vec<u8> {
    let s16 = |s: f32| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes();
    if stereo {
        interleaved.iter().flat_map(|&s| s16(s)).collect()
    } else {
        interleaved.as_chunks::<2>().0.iter().flat_map(|[l, r]| s16((l + r) / 2.0)).collect()
    }
}

/// gqrx-compatible UDP audio: signed 16-bit little-endian, mono or interleaved stereo (SDR++), at
/// whatever rate the samples are (48 kHz from the radio channel). Feed it one channel's audio or the mix.
#[cfg(not(target_arch = "wasm32"))]
pub struct UdpAudio {
    socket: std::net::UdpSocket,
    /// Send L and R interleaved instead of the mono mix.
    pub stereo: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl UdpAudio {
    /// Bytes per datagram: 1 KiB of payload (whole stereo frames), well under any MTU.
    const PACKET: usize = 1024;

    /// Sends to `target`, e.g. "127.0.0.1:7355".
    pub fn new(target: impl std::net::ToSocketAddrs) -> std::io::Result<Self> {
        let target = target.to_socket_addrs()?.next().ok_or(std::io::ErrorKind::AddrNotAvailable)?;
        let socket = std::net::UdpSocket::bind(if target.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
        socket.connect(target)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket, stereo: false })
    }

    /// Interleaved L,R (the engine's mix), as [`pcm16`]. Never blocks; datagrams nobody receives are dropped.
    pub fn send_stereo(&mut self, interleaved: &[f32]) {
        for chunk in pcm16(interleaved, self.stereo).chunks(Self::PACKET) {
            let _ = self.socket.send(chunk);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #[test]
    fn resamples_to_the_sound_cards_rate() {
        // A ramp at 48 kHz played on a 44.1 kHz card: each output frame is the ramp at its time.
        let mut n = 0.0;
        let mut r = super::Rate::new(48_000, 44_100);
        let out: Vec<f32> = (0..441).map(|_| r.next(|| { n += 1.0; (n, -n) }).0).collect();
        for (i, y) in out.iter().enumerate().skip(1) {
            assert!((y - (1.0 + i as f32 * 48_000.0 / 44_100.0)).abs() < 1e-3, "{i}: {y}");
        }
        // Same rate: every input frame comes out once, in order.
        let mut n = 0.0;
        let mut r = super::Rate::new(48_000, 48_000);
        let same: Vec<(f32, f32)> = (0..5).map(|_| r.next(|| { n += 1.0; (n, -n) })).collect();
        assert_eq!(same, [(1.0, -1.0), (2.0, -2.0), (3.0, -3.0), (4.0, -4.0), (5.0, -5.0)]);
    }

    #[test]
    fn drift_correction_holds_the_ring_near_its_target() {
        use super::Drift;
        assert_eq!(Drift { fill_s: Drift::TARGET_S }.factor(Drift::TARGET_S, 0.01), 1.0);
        assert_eq!(Drift { fill_s: 1.0 }.factor(1.0, 0.01), 1.0 + Drift::MAX, "never more than 0.5%");
        // A radio 0.2% fast or slow against the sound card would fill or empty the 0.5 s ring within
        // minutes; corrected, it settles near the target (10 minutes of 10 ms sound-card callbacks).
        for speed in [1.002, 0.998] {
            let (mut d, mut fill, dt) = (Drift { fill_s: 0.0 }, 0.0, 0.01);
            for _ in 0..60_000 {
                let f = d.factor(fill, dt);
                fill = (fill + dt * speed - dt * f).clamp(0.0, 0.5);
            }
            assert!((fill - Drift::TARGET_S).abs() < 0.03, "{speed}: {fill}");
        }
    }

    #[test]
    fn udp_sends_s16le() {
        let rx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut tx = super::UdpAudio::new(rx.local_addr().unwrap()).unwrap();
        let mut buf = [0u8; 64];
        // Mono: each L,R pair as (L+R)/2.
        tx.send_stereo(&[0.0, 0.0, 1.0, 1.0, -1.0, -1.0, 0.5, 0.5]);
        let n = rx.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], &[0, 0, 0xff, 0x7f, 0x01, 0x80, 0xff, 0x3f]);
        // Stereo: L and R interleaved, as gqrx and SDR++ send it.
        tx.stereo = true;
        tx.send_stereo(&[1.0, -1.0, 0.5, 0.0]);
        let n = rx.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], &[0xff, 0x7f, 0x01, 0x80, 0xff, 0x3f, 0, 0]);
    }
}
