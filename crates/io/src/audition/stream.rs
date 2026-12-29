// SPDX-License-Identifier: AGPL-3.0-only

use super::{Arc, AtomicBool, AtomicU64, Consumer, NO_SEEK, Ordering, Producer, RingBuffer};
use std::{io, thread, time::Duration};

const WINDOW: u64 = 32_768;
const QUEUED: usize = 3;

struct Page {
    start: u64,
    frames: Vec<[f32; 2]>,
}

pub(super) struct Reader {
    seek: AtomicU64,
    pub(super) cancelled: AtomicBool,
    pub(super) failed: AtomicBool,
}

/// File playback with a resident head for instant starts and loop wraps.
/// Only the reader thread opens files, decodes windows and frees old pages.
pub struct PreviewStream {
    pub(super) len: u64,
    pub(super) reader: Arc<Reader>,
    head: Arc<Vec<[f32; 2]>>,
    page: Option<Page>,
    pending: Consumer<Page>,
    retired: Producer<Page>,
}

impl PreviewStream {
    pub fn new(
        head: Arc<Vec<[f32; 2]>>,
        len: u64,
        mut read: impl FnMut(u64, usize) -> Option<Vec<[f32; 2]>> + Send + 'static,
    ) -> io::Result<Self> {
        if head.len() < 2 || head.len() as u64 >= len {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let first = head.len() as u64 - 1;
        let reader = Arc::new(Reader {
            seek: AtomicU64::new(NO_SEEK),
            cancelled: AtomicBool::new(false),
            failed: AtomicBool::new(false),
        });
        let state = reader.clone();
        let (mut send, pending) = RingBuffer::new(QUEUED);
        let (retired, mut reclaim) = RingBuffer::new(QUEUED + 1);
        thread::Builder::new()
            .name("preview-read-ahead".into())
            .spawn(move || {
                let mut at = NO_SEEK;
                while !state.cancelled.load(Ordering::Acquire) {
                    while reclaim.pop().is_ok() {}
                    if send.is_full() {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    let seek = state.seek.swap(NO_SEEK, Ordering::AcqRel);
                    if seek != NO_SEEK {
                        at = seek.max(first);
                    }
                    if at == NO_SEEK {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    // The extra frame supplies interpolation across window boundaries.
                    let count = (len - at).min(WINDOW + 1) as usize;
                    let Some(frames) = read(at, count).filter(|frames| frames.len() == count)
                    else {
                        state.failed.store(true, Ordering::Release);
                        break;
                    };
                    if send.push(Page { start: at, frames }).is_err() {
                        break;
                    }
                    at = if len - at <= WINDOW {
                        first
                    } else {
                        at + WINDOW
                    };
                }
            })?;
        Ok(Self {
            len,
            reader,
            head,
            page: None,
            pending,
            retired,
        })
    }

    pub(super) fn seek(&self, frame: u64) {
        self.reader.seek.store(frame, Ordering::Release);
    }

    pub(super) fn pair(&mut self, index: u64, repeat: bool) -> Option<[[f32; 2]; 2]> {
        if index + 1 < self.head.len() as u64 {
            return Some([self.head[index as usize], self.head[index as usize + 1]]);
        }
        for _ in 0..=QUEUED {
            if let Some(page) = &self.page
                && let Some(offset) = index.checked_sub(page.start)
                && offset < WINDOW
                && offset < page.frames.len() as u64
            {
                let next = page
                    .frames
                    .get(offset as usize + 1)
                    .copied()
                    .unwrap_or_else(|| if repeat { self.head[0] } else { [0.; 2] });
                return Some([page.frames[offset as usize], next]);
            }
            if let Some(old) = self.page.take()
                && let Err(rtrb::PushError::Full(old)) = self.retired.push(old)
            {
                self.page = Some(old);
                break;
            }
            self.page = Some(self.pending.pop().ok()?);
        }
        None
    }
}

impl Drop for PreviewStream {
    fn drop(&mut self) {
        self.reader.cancelled.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn frame(i: u64) -> [f32; 2] {
        [0.25 + (i % 64) as f32 / 256., -0.5]
    }

    #[test]
    fn f1769_mix_crosses_pages_seeks_to_six_minutes_loops_and_stops() {
        let len = 360 * 48_000;
        let head = Arc::new((0..64).map(frame).collect());
        let (stopped, done) = std::sync::mpsc::channel::<()>();
        let stream = PreviewStream::new(head, len, move |start, count| {
            let _owner = &stopped;
            assert!(count <= 32_769);
            Some((start..start + count as u64).map(frame).collect())
        })
        .unwrap();
        let (mut control, mut mix) = super::super::connect();
        let player = control.start_stream(stream, 48_000, 0, false, 0.5).unwrap();
        assert!(mix.refresh());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut play = |start: u64, count: usize, repeat: bool| {
            let mut consumed = 0;
            while consumed < count {
                assert!(Instant::now() < deadline);
                let mut output = [[0.; 2]; 257];
                let n = (count - consumed).min(output.len());
                mix.render(&mut output[..n], 48_000);
                for actual in &output[..n] {
                    if *actual == [0.; 2] {
                        thread::yield_now();
                        break;
                    }
                    let at = start + consumed as u64;
                    assert!(repeat || at < len);
                    assert_eq!(*actual, frame(at % len).map(|s| s * 0.5));
                    consumed += 1;
                }
            }
        };
        play(0, 164_000, false);
        assert!(player.seek(len - 4));
        player.set_repeat(true);
        play(len - 4, 100, true);
        assert_eq!(player.position_seconds(), Some(96. / 48_000.));
        assert!(player.seek(48_012));
        play(48_012, 400, false);
        drop(player);
        assert!(matches!(
            done.recv_timeout(Duration::from_secs(3)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));
        let mut song = [[0.25; 2]; 256];
        mix.render(&mut song, 48_000);
        assert_eq!(song, [[0.25; 2]; 256]);
    }

    #[test]
    fn f1769_stream_interpolates_the_tail_and_reports_short_reads() {
        use std::io::{Seek, SeekFrom, Write};
        let len = 17_280_000_u64;
        let mut header = Vec::new();
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![],
        }
        .write_wav_to(&mut header, 1)
        .unwrap();
        let bytes = len as u32 * 4;
        header[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
        header[40..44].copy_from_slice(&bytes.to_le_bytes());
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&header).unwrap();
        file.seek(SeekFrom::Start(44 + u64::from(bytes) - 8))
            .unwrap();
        file.write_all(&0.25_f32.to_le_bytes()).unwrap();
        file.write_all(&0.75_f32.to_le_bytes()).unwrap();
        for fail in [false, true] {
            let mut reader = ndms_media::WavReader::open(file.reopen().unwrap()).unwrap();
            let mut head = vec![[0.; 2]; 64];
            assert_eq!(reader.read_frames(0, &mut head).unwrap(), 64);
            let (mut control, mut mix) = super::super::connect();
            let stream = PreviewStream::new(Arc::new(head), len, move |at, n| {
                let mut pcm = vec![[0.; 2]; n - usize::from(fail)];
                let count = reader.read_frames(at as usize, &mut pcm).ok()?;
                pcm.truncate(count);
                Some(pcm)
            })
            .unwrap();
            let player = control
                .start_stream(stream, 48_000, len - 2, false, 1.)
                .unwrap();
            assert!(mix.refresh());
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut output = [[0.; 2]; 4];
            while player.position_seconds().is_some() && !player.read_failed() {
                mix.render(&mut output, 96_000);
                thread::sleep(Duration::from_millis(1));
                assert!(Instant::now() < deadline);
            }
            assert_eq!(player.read_failed(), fail);
            if fail {
                assert_eq!(output, [[0.; 2]; 4]);
            } else {
                assert_eq!(output, [[0.25; 2], [0.5; 2], [0.75; 2], [0.375; 2]]);
                assert!(!player.seek(0));
            }
        }
    }
}
