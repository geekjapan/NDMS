// SPDX-License-Identifier: AGPL-3.0-only
// Callback audition follows Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

use rtrb::{Consumer, Producer, RingBuffer};

pub(crate) type Frames = Arc<dyn AsRef<[[f32; 2]]> + Send + Sync>;

mod stream;
pub use stream::PreviewStream;

enum Source {
    Memory(Frames),
    Stream(Box<PreviewStream>),
}

impl Source {
    fn len(&self) -> u64 {
        match self {
            Self::Memory(frames) => frames.as_ref().as_ref().len() as u64,
            Self::Stream(stream) => stream.len,
        }
    }
}

struct Voice {
    id: u64,
    samples: Source,
    sample_rate: u32,
    player: Option<Arc<PlayerState>>,
}

struct PlayerState {
    position: AtomicU64,
    seek: AtomicU64,
    repeat: AtomicBool,
    gain: AtomicU32,
    scope_rate: AtomicU32,
    scope_end: AtomicUsize,
    scope: [AtomicU32; SCOPE_FRAMES],
}

const SCOPE_FRAMES: usize = 4096;
const NO_SEEK: u64 = u64::MAX;
const FINISHED: u64 = u64::MAX - 1;

/// Controls one preview voice. Dropping the handle stops only that voice.
pub struct SamplePreview {
    state: Arc<PlayerState>,
    active: Arc<AtomicU64>,
    id: u64,
    sample_rate: u32,
    last_frame: u64,
    reader: Option<Arc<stream::Reader>>,
}

impl SamplePreview {
    pub fn read_failed(&self) -> bool {
        self.reader
            .as_ref()
            .is_some_and(|reader| reader.failed.load(Ordering::Acquire))
    }

    /// Read up to 2048 recent mono frames of this preview after resampling and
    /// gain, before mixing with the project. Returns the output sample rate.
    pub fn read_scope(&self, output: &mut [f32]) -> Option<u32> {
        let state = &self.state;
        if output.is_empty() || output.len() > SCOPE_FRAMES / 2 {
            return None;
        }
        let end = state.scope_end.load(Ordering::Acquire);
        let rate = state.scope_rate.load(Ordering::Relaxed);
        if rate == 0 || self.active.load(Ordering::Acquire) != self.id {
            return None;
        }
        // The first window may include the zeroes preceding the voice.
        let start = end.wrapping_sub(output.len());
        for (i, value) in output.iter_mut().enumerate() {
            let slot = &state.scope[start.wrapping_add(i) % SCOPE_FRAMES];
            *value = f32::from_bits(slot.load(Ordering::Relaxed));
        }
        let advanced = state.scope_end.load(Ordering::Acquire).wrapping_sub(end);
        (advanced <= SCOPE_FRAMES - output.len()).then_some(rate)
    }

    /// The source position in seconds, including a seek waiting for the callback.
    pub fn position_seconds(&self) -> Option<f64> {
        if self.active.load(Ordering::Acquire) != self.id {
            return None;
        }
        let frame = match self.state.seek.load(Ordering::Acquire) {
            FINISHED => return None,
            NO_SEEK => f64::from_bits(self.state.position.load(Ordering::Acquire)),
            pending => pending as f64,
        };
        Some(frame / f64::from(self.sample_rate))
    }

    pub fn seek(&self, frame: u64) -> bool {
        self.active.load(Ordering::Acquire) == self.id
            && self
                .state
                .seek
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                    (state != FINISHED).then(|| frame.min(self.last_frame))
                })
                .is_ok()
    }

    pub fn set_repeat(&self, repeat: bool) {
        self.state.repeat.store(repeat, Ordering::Relaxed);
    }

    pub fn set_gain(&self, gain: f32) {
        if (0.0..=1.0).contains(&gain) {
            self.state.gain.store(gain.to_bits(), Ordering::Relaxed);
        }
    }
}

impl Drop for SamplePreview {
    fn drop(&mut self) {
        if let Some(reader) = &self.reader {
            reader.cancelled.store(true, Ordering::Release);
        }
        let _ = self
            .active
            .compare_exchange(self.id, 0, Ordering::AcqRel, Ordering::Relaxed);
    }
}

pub(crate) struct Control {
    pending: Producer<Voice>,
    retired: Consumer<Voice>,
    active: Arc<AtomicU64>,
    next: u64,
    legacy: Option<u64>,
}

pub(crate) struct Mix {
    pending: Consumer<Voice>,
    retired: Producer<Voice>,
    active: Arc<AtomicU64>,
    voice: Option<Voice>,
    position: f64,
}

pub(crate) fn connect() -> (Control, Mix) {
    const CAPACITY: usize = 2;
    let (send, pending) = RingBuffer::new(CAPACITY);
    // The callback can replace a full queue between the producer's drain and its next push.
    let (retired, receive) = RingBuffer::new(CAPACITY + 1);
    let active = Arc::new(AtomicU64::new(0));
    (
        Control {
            pending: send,
            retired: receive,
            active: active.clone(),
            next: 1,
            legacy: None,
        },
        Mix {
            pending,
            retired,
            active,
            voice: None,
            position: 0.0,
        },
    )
}

impl Control {
    pub(crate) fn play(&mut self, samples: Frames, sample_rate: u32) -> bool {
        let Some(id) = self.enqueue(Source::Memory(samples), sample_rate, None) else {
            return false;
        };
        self.legacy = Some(id);
        true
    }

    pub(crate) fn start_player(
        &mut self,
        samples: Frames,
        sample_rate: u32,
        start: u64,
        repeat: bool,
        gain: f32,
    ) -> Option<SamplePreview> {
        self.start(Source::Memory(samples), sample_rate, start, repeat, gain)
    }

    pub(crate) fn start_stream(
        &mut self,
        stream: PreviewStream,
        sample_rate: u32,
        start: u64,
        repeat: bool,
        gain: f32,
    ) -> Option<SamplePreview> {
        self.start(
            Source::Stream(Box::new(stream)),
            sample_rate,
            start,
            repeat,
            gain,
        )
    }

    fn start(
        &mut self,
        samples: Source,
        sample_rate: u32,
        start: u64,
        repeat: bool,
        gain: f32,
    ) -> Option<SamplePreview> {
        if !(0.0..=1.0).contains(&gain) {
            return None;
        }
        let last_frame = samples.len().checked_sub(1)?;
        let reader = match &samples {
            Source::Memory(_) => None,
            Source::Stream(stream) => Some(stream.reader.clone()),
        };
        let start = start.min(last_frame);
        let state = Arc::new(PlayerState {
            position: AtomicU64::new((start as f64).to_bits()),
            seek: AtomicU64::new(start),
            repeat: AtomicBool::new(repeat),
            gain: AtomicU32::new(gain.to_bits()),
            scope_rate: AtomicU32::new(0),
            scope_end: AtomicUsize::new(0),
            scope: [const { AtomicU32::new(0) }; SCOPE_FRAMES],
        });
        let id = self.enqueue(samples, sample_rate, Some(state.clone()))?;
        Some(SamplePreview {
            state,
            active: self.active.clone(),
            id,
            sample_rate,
            last_frame,
            reader,
        })
    }

    fn enqueue(
        &mut self,
        samples: Source,
        sample_rate: u32,
        player: Option<Arc<PlayerState>>,
    ) -> Option<u64> {
        if sample_rate == 0 || samples.len() == 0 {
            return None;
        }
        self.reclaim();
        let id = self.next;
        self.pending
            .push(Voice {
                id,
                samples,
                sample_rate,
                player,
            })
            .ok()?;
        self.active.store(id, Ordering::Release);
        self.next = self.next.wrapping_add(1).max(1);
        Some(id)
    }

    pub(crate) fn reclaim(&mut self) {
        while self.retired.pop().is_ok() {}
    }

    pub(crate) fn stop(&mut self) {
        if let Some(id) = self.legacy.take() {
            let _ = self
                .active
                .compare_exchange(id, 0, Ordering::AcqRel, Ordering::Relaxed);
        }
        self.reclaim();
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.active.store(0, Ordering::Release);
    }
}

impl Mix {
    pub(crate) fn refresh(&mut self) -> bool {
        for _ in 0..self.pending.slots() {
            // Retire the previous voice on the control thread even if the sample was unshared.
            if let Some(voice) = self.voice.take()
                && let Err(rtrb::PushError::Full(voice)) = self.retired.push(voice)
            {
                self.voice = Some(voice);
                break;
            }
            self.voice = self.pending.pop().ok();
            self.position = 0.0;
        }
        let Some(voice) = &self.voice else {
            return false;
        };
        if voice.id == self.active.load(Ordering::Acquire) {
            return true;
        }
        // A newly enqueued player may be waiting for its active id to be published.
        // Only retire it after its owner has dropped the handle or it reached the end.
        if let Some(player) = &voice.player
            && (Arc::strong_count(player) == 1 || player.seek.load(Ordering::Acquire) == FINISHED)
            && let Some(old) = self.voice.take()
            && let Err(rtrb::PushError::Full(old)) = self.retired.push(old)
        {
            self.voice = Some(old);
        }
        false
    }

    pub(crate) fn render(&mut self, frames: &mut [[f32; 2]], rate: u32) {
        let Some(voice) = self
            .voice
            .as_mut()
            .filter(|voice| voice.id == self.active.load(Ordering::Acquire))
        else {
            return;
        };
        let end = voice.samples.len() as f64;
        let step = f64::from(voice.sample_rate) / f64::from(rate);
        let mut repeat = false;
        let mut gain = 1.0;
        let mut scope_end = 0;
        if let Some(player) = &voice.player {
            scope_end = player.scope_end.load(Ordering::Relaxed);
            let seek = player.seek.swap(NO_SEEK, Ordering::AcqRel);
            if seek != NO_SEEK {
                if let Source::Stream(stream) = &voice.samples {
                    stream.seek(seek);
                }
                self.position = seek as f64;
            }
            repeat = player.repeat.load(Ordering::Relaxed);
            gain = f32::from_bits(player.gain.load(Ordering::Relaxed));
        }
        for frame in frames {
            if self.position >= end {
                if !repeat {
                    break;
                }
                self.position %= end;
            }
            let index = self.position as u64;
            let [sample, next] = match &mut voice.samples {
                Source::Memory(frames) => {
                    let source = frames.as_ref().as_ref();
                    let next = source
                        .get(index as usize + 1)
                        .copied()
                        .unwrap_or_else(|| if repeat { source[0] } else { [0.0; 2] });
                    [source[index as usize], next]
                }
                Source::Stream(stream) => {
                    // An underrun leaves the project mix and preview playhead untouched.
                    let Some(pair) = stream.pair(index, repeat) else {
                        break;
                    };
                    pair
                }
            };
            let mix = (self.position - index as f64) as f32;
            let mut mono = 0.0;
            for channel in 0..2 {
                let value = (sample[channel] + (next[channel] - sample[channel]) * mix) * gain;
                frame[channel] += value;
                mono += value;
            }
            if let Some(player) = &voice.player {
                player.scope[scope_end % SCOPE_FRAMES]
                    .store((0.5 * mono).to_bits(), Ordering::Relaxed);
                scope_end = scope_end.wrapping_add(1);
            }
            self.position += step;
        }
        if repeat && self.position >= end {
            self.position %= end;
        }
        if let Some(player) = &voice.player {
            player.scope_rate.store(rate, Ordering::Relaxed);
            player.scope_end.store(scope_end, Ordering::Release);
            player
                .position
                .store(self.position.min(end).to_bits(), Ordering::Release);
        }
        if self.position >= end
            && voice.player.as_ref().is_none_or(|player| {
                player
                    .seek
                    .compare_exchange(NO_SEEK, FINISHED, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            })
        {
            let _ = self
                .active
                .compare_exchange(voice.id, 0, Ordering::AcqRel, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
#[test]
fn approved_sample_preview_mixes_on_current_pair_while_transport_is_stopped() {
    use crate::{ChannelPair, Counters, OutputConfig, write_output};
    use ndms_engine::Renderer;
    use ndms_project::ProjectDocument;
    use ndms_realtime::GraphStamp;
    use std::sync::Arc;

    let (_, mut control, mut monitor) = crate::monitor::connect();
    let renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
    let (_transport, mut audio) = ndms_realtime::connect(
        renderer,
        GraphStamp {
            generation: 1,
            revision: 0,
        },
    );
    let config = OutputConfig {
        device_id: String::new(),
        device_name: String::new(),
        sample_rate: 48_000,
        channels: 4,
        pair: ChannelPair { left: 3, right: 1 },
        cue_pair: None,
        buffer_frames: None,
        latency_frames: None,
        sample_format: "f32".into(),
    };
    let counters = Counters::default();
    let sample = Arc::new(vec![[0.25, -0.5], [0.5, -0.25]]);
    assert!(!control.play(sample.clone(), 0));
    assert!(control.play(sample.clone(), 24_000));
    let mut frames = [0.0; 24];
    write_output(
        &mut audio,
        &mut frames,
        &config,
        &counters,
        &mut monitor,
        |sample| sample,
    );
    assert_eq!(
        frames,
        [
            0.0, -0.5, 0.0, 0.25, 0.0, -0.375, 0.0, 0.375, 0.0, -0.25, 0.0, 0.5, 0.0, -0.125, 0.0,
            0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        ]
    );
    assert!(!monitor.audition.refresh());
    assert!(control.play(sample, 48_000));
    let mut first = [0.0; 4];
    write_output(
        &mut audio,
        &mut first,
        &config,
        &counters,
        &mut monitor,
        |sample| sample,
    );
    assert_eq!(first, [0.0, -0.5, 0.0, 0.25]);
    control.stop();
    write_output(
        &mut audio,
        &mut first,
        &config,
        &counters,
        &mut monitor,
        |sample| sample,
    );
    assert_eq!(first, [0.0; 4]);

    let player = control
        .start_player(Arc::new(vec![[0.25, -0.5]; 4]), 24_000, 1, false, 0.5)
        .unwrap();
    write_output(
        &mut audio,
        &mut first,
        &config,
        &counters,
        &mut monitor,
        |sample| sample,
    );
    assert_eq!(first, [0.0, -0.25, 0.0, 0.125]);
    assert_eq!(player.position_seconds(), Some(1.5 / 24_000.0));
    drop(player);
    write_output(
        &mut audio,
        &mut first,
        &config,
        &counters,
        &mut monitor,
        |sample| sample,
    );
    assert_eq!(first, [0.0; 4]);
}

#[cfg(test)]
#[test]
fn sample_preview_scope_follows_output_clock_gain_and_loop_without_the_mix() {
    let (mut control, mut mix) = connect();
    let source = Arc::new(vec![[0.5, -0.5], [0.75, 0.25]]);
    let player = control
        .start_player(source.clone(), 24_000, 0, true, 0.5)
        .unwrap();
    let mut scope = [1.0; 4];
    assert_eq!(player.read_scope(&mut scope), None);
    assert!(mix.refresh());
    let mut frames = vec![[0.125; 2]; 8196];
    mix.render(&mut frames, 48_000);
    assert_eq!(player.read_scope(&mut scope), Some(48_000));
    assert_eq!(scope, [0., 0.125, 0.25, 0.125]);
    assert_eq!(frames[2], [0.5, 0.25]);

    player.set_gain(0.);
    mix.render(&mut frames[..2], 48_000);
    assert_eq!(player.read_scope(&mut scope), Some(48_000));
    assert_eq!(scope, [0.25, 0.125, 0., 0.]);
    let next = control.start_player(source, 24_000, 1, false, 1.).unwrap();
    assert_eq!(player.read_scope(&mut scope), None);
    assert!(mix.refresh());
    mix.render(&mut frames[..1], 24_000);
    assert_eq!(next.read_scope(&mut scope), None);
}

#[cfg(test)]
#[test]
fn sample_player_seeks_loops_and_controls_gain_on_the_output_clock() {
    let (mut control, mut mix) = connect();
    let pcm = Arc::new(vec![[0.125, -0.125], [0.25, -0.25], [0.5, -0.5]]);
    let player = control
        .start_player(pcm.clone(), 48_000, 1, false, 0.5)
        .unwrap();
    assert_eq!(player.position_seconds(), Some(1.0 / 48_000.0));
    assert!(mix.refresh());
    let mut block = [[0.125; 2]];
    mix.render(&mut block, 48_000);
    assert_eq!(block, [[0.25, 0.0]]);
    assert_eq!(player.position_seconds(), Some(2.0 / 48_000.0));

    assert!(player.seek(2));
    player.set_repeat(true);
    player.set_gain(1.0);
    let mut block = [[0.0; 2]; 4];
    mix.render(&mut block, 48_000);
    assert_eq!(
        block,
        [[0.5, -0.5], [0.125, -0.125], [0.25, -0.25], [0.5, -0.5]]
    );
    assert_eq!(player.position_seconds(), Some(0.0));

    assert!(player.seek(100));
    player.set_repeat(false);
    block.fill([0.0; 2]);
    mix.render(&mut block, 48_000);
    assert_eq!(block, [[0.5, -0.5], [0.0; 2], [0.0; 2], [0.0; 2]]);
    assert_eq!(player.position_seconds(), None);
    assert!(!player.seek(0));
    assert!(!mix.refresh());

    assert!(control.play(pcm.clone(), 48_000));
    let playback = control
        .start_player(pcm.clone(), 48_000, 0, false, 1.0)
        .unwrap();
    control.stop(); // A late stop for the earlier preview must not mute the browser.
    assert!(mix.refresh());
    assert!(control.play(pcm.clone(), 48_000));
    drop(playback); // Dropping the browser handle must not mute its replacement either.
    assert!(mix.refresh());
    let mut first = [[0.0; 2]];
    mix.render(&mut first, 48_000);
    assert_eq!(first, [[0.125, -0.125]]);

    let player = control.start_player(pcm, 48_000, 0, true, 1.0).unwrap();
    assert!(mix.refresh());
    drop(control); // The output was replaced.
    assert_eq!(player.position_seconds(), None);
    assert!(!mix.refresh());
}

#[cfg(test)]
#[test]
fn callback_can_retire_a_full_queue_then_accept_one_in_flight_preview() {
    let (mut ui, mut mix) = connect();
    let sample = Arc::new(vec![[0.4, 0.2]; 8]);
    assert!(ui.play(sample.clone(), 48_000));
    assert!(mix.refresh());
    assert!(ui.play(sample.clone(), 48_000));
    assert!(ui.play(sample.clone(), 48_000));

    // Interrupt enqueue between draining retired voices and publishing the next preview.
    assert!(ui.retired.pop().is_err());
    assert!(mix.refresh());
    let id = ui.next;
    assert!(
        ui.pending
            .push(Voice {
                id,
                samples: Source::Memory(sample.clone()),
                sample_rate: 48_000,
                player: None
            })
            .is_ok()
    );
    ui.active.store(id, Ordering::Release);
    assert!(mix.refresh());
    assert_eq!(
        Arc::strong_count(&sample),
        5,
        "no sample was dropped in the callback"
    );
    let mut frames = [[0.0; 2]; 1];
    mix.render(&mut frames, 48_000);
    assert_eq!(frames[0], sample[0]);
    ui.stop();
    assert_eq!(Arc::strong_count(&sample), 2);
}

#[cfg(test)]
#[test]
fn stopped_or_finished_players_release_their_audio_on_the_control_thread() {
    let (mut ui, mut mix) = connect();
    let sample = Arc::new(vec![[0.1, 0.2]]);
    for repeat in [true, false] {
        let player = ui
            .start_player(sample.clone(), 48_000, 0, repeat, 1.)
            .unwrap();
        assert!(mix.refresh());
        mix.render(&mut [[0.; 2]], 48_000);
        let _still_held = if repeat {
            drop(player);
            None
        } else {
            Some(player)
        };
        assert!(!mix.refresh());
        assert_eq!(Arc::strong_count(&sample), 2);
        ui.reclaim();
        assert_eq!(Arc::strong_count(&sample), 1);
    }
}
