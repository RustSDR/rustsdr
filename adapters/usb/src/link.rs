//! Between a synchronous `Device` and the async task that owns the radio in the browser: commands
//! go one way, sample bytes and errors the other. Plain data behind a mutex, so the `Device` that
//! holds one stays `Send` while the WebUSB objects live only inside the task.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Poll, Waker};

pub struct Link<C>(Arc<Mutex<State<C>>>);

struct State<C> {
    cmds: VecDeque<C>,
    waker: Option<Waker>,
    bytes: VecDeque<u8>,
    cap: usize,
    /// Bytes are dropped and handed out in whole units of this size, so the data stays aligned.
    unit: usize,
    error: Option<String>,
    closed: bool,
    stats: Stats,
}

/// What the transfer task has seen, for an error message when no samples arrive.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub transfers: u64,
    pub bytes: u64,
}

impl<C> Clone for Link<C> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<C> Link<C> {
    /// Keeps at most `cap` sample bytes: when the reader falls behind, the oldest are dropped.
    pub fn new(cap: usize) -> Self {
        Self::with_unit(cap, 4)
    }

    /// As [`Link::new`], dropping and handing out bytes in whole `unit`s (a radio's sample block).
    pub fn with_unit(cap: usize, unit: usize) -> Self {
        Self(Arc::new(Mutex::new(State { cmds: VecDeque::new(), waker: None, bytes: VecDeque::new(), cap, unit, error: None, closed: false, stats: Stats::default() })))
    }

    fn state(&self) -> MutexGuard<'_, State<C>> {
        self.0.lock().unwrap()
    }

    fn wake(&self, f: impl FnOnce(&mut State<C>)) {
        let w = {
            let mut s = self.state();
            f(&mut s);
            s.waker.take()
        };
        if let Some(w) = w {
            w.wake();
        }
    }

    pub fn send(&self, cmd: C) {
        self.wake(|s| s.cmds.push_back(cmd));
    }

    /// Ends the task: `recv` returns `None` from now on.
    pub fn close(&self) {
        self.wake(|s| s.closed = true);
    }

    pub fn is_closed(&self) -> bool {
        self.state().closed
    }

    /// The next command, waiting for one; `None` once closed.
    pub async fn recv(&self) -> Option<C> {
        poll_fn(|cx| {
            let mut s = self.state();
            if s.closed {
                return Poll::Ready(None);
            }
            match s.cmds.pop_front() {
                Some(c) => Poll::Ready(Some(c)),
                None => {
                    s.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }

    /// Appends received bytes, dropping the oldest beyond the cap in whole units (by default 4 bytes:
    /// an I/Q pair of 16-bit samples, two of 8-bit ones), so the samples after a drop stay aligned.
    pub fn push(&self, data: &[u8]) {
        let mut s = self.state();
        s.stats.transfers += 1;
        s.stats.bytes += data.len() as u64;
        s.bytes.extend(data);
        let over = s.bytes.len().saturating_sub(s.cap).next_multiple_of(s.unit).min(s.bytes.len());
        s.bytes.drain(..over);
    }

    /// Moves up to `max` bytes (whole units) into `out`, replacing what it held.
    pub fn take(&self, max: usize, out: &mut Vec<u8>) {
        let mut s = self.state();
        let n = s.bytes.len().min(max) / s.unit * s.unit;
        out.clear();
        out.extend(s.bytes.drain(..n));
    }

    pub fn stats(&self) -> Stats {
        self.state().stats.clone()
    }

    /// Reports an error to the reader; the first one is kept until taken.
    pub fn fail(&self, e: String) {
        self.state().error.get_or_insert(e);
    }

    pub fn take_error(&self) -> Option<String> {
        self.state().error.take()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::Link;

    #[test]
    fn commands_in_order_then_none_after_close() {
        let l = Link::new(16);
        l.send(1);
        l.send(2);
        assert_eq!(pollster::block_on(l.recv()), Some(1));
        assert_eq!(pollster::block_on(l.recv()), Some(2));
        let other = l.clone();
        // Waits for a command sent later from elsewhere.
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            other.send(3);
        });
        assert_eq!(pollster::block_on(l.recv()), Some(3));
        t.join().unwrap();
        l.send(4);
        l.close();
        assert_eq!(pollster::block_on(l.recv()), None);
    }

    #[test]
    fn a_larger_unit_keeps_whole_blocks() {
        let l: Link<()> = Link::with_unit(2048, 1024);
        l.push(&[1; 1024]);
        l.push(&[2; 1024]);
        l.push(&[3; 1024]);
        l.push(&[4; 500]);
        let mut out = Vec::new();
        l.take(4000, &mut out);
        // Over the cap, whole blocks went from the front; only whole blocks come out.
        assert_eq!(out.len(), 1024);
        assert!(out.iter().all(|&b| b == 3));
        l.take(4000, &mut out);
        assert!(out.is_empty(), "a part block stays until it is whole");
    }

    #[test]
    fn bytes_capped_oldest_first_in_whole_units() {
        let l: Link<()> = Link::new(8);
        l.push(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        let mut out = Vec::new();
        l.take(7, &mut out);
        assert_eq!(out, [5, 6, 7, 8]);
        // Half a unit waits for the rest.
        l.take(100, &mut out);
        assert!(out.is_empty());
        l.push(&[11, 12]);
        l.take(100, &mut out);
        assert_eq!(out, [9, 10, 11, 12]);
        l.take(100, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn first_error_kept_until_taken() {
        let l: Link<()> = Link::new(4);
        l.fail("a".into());
        l.fail("b".into());
        assert_eq!(l.take_error().as_deref(), Some("a"));
        assert_eq!(l.take_error(), None);
    }
}
