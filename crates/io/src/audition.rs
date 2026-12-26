// SPDX-License-Identifier: AGPL-3.0-only
// Callback audition follows Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use rtrb::{Consumer, Producer, RingBuffer};

pub(crate) type Frames = Arc<dyn AsRef<[[f32; 2]]> + Send + Sync>;

struct Voice {
    id: u64,
    samples: Frames,
    sample_rate: u32,
}

pub(crate) struct Control {
    pending: Producer<Voice>,
    retired: Consumer<Voice>,
    active: Arc<AtomicU64>,
    next: u64,
}

pub(crate) struct Mix {
    pending: Consumer<Voice>,
    retired: Producer<Voice>,
    active: Arc<AtomicU64>,
    voice: Option<Voice>,
    position: f64,
}

pub(crate) fn connect() -> (Control, Mix) {
    let (send, pending) = RingBuffer::new(2);
    let (retired, receive) = RingBuffer::new(2);
    let active = Arc::new(AtomicU64::new(0));
    (
        Control {
            pending: send,
            retired: receive,
            active: active.clone(),
            next: 1,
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
        if sample_rate == 0 || samples.as_ref().as_ref().is_empty() {
            return false;
        }
        while self.retired.pop().is_ok() {}
        let id = self.next;
        if self
            .pending
            .push(Voice {
                id,
                samples,
                sample_rate,
            })
            .is_err()
        {
            return false;
        }
        self.active.store(id, Ordering::Release);
        self.next = self.next.wrapping_add(1).max(1);
        true
    }

    pub(crate) fn stop(&mut self) {
        self.active.store(0, Ordering::Release);
        while self.retired.pop().is_ok() {}
    }
}

impl Mix {
    pub(crate) fn refresh(&mut self) -> bool {
        while !self.pending.is_empty() {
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
        self.voice
            .as_ref()
            .is_some_and(|voice| voice.id == self.active.load(Ordering::Acquire))
    }

    pub(crate) fn render(&mut self, frames: &mut [[f32; 2]], rate: u32) {
        let Some(voice) = self
            .voice
            .as_ref()
            .filter(|voice| voice.id == self.active.load(Ordering::Acquire))
        else {
            return;
        };
        let source = voice.samples.as_ref().as_ref();
        let step = f64::from(voice.sample_rate) / f64::from(rate);
        for frame in frames {
            let index = self.position as usize;
            let Some(sample) = source.get(index) else {
                let _ =
                    self.active
                        .compare_exchange(voice.id, 0, Ordering::AcqRel, Ordering::Relaxed);
                return;
            };
            let next = source.get(index + 1).copied().unwrap_or_default();
            let mix = (self.position - index as f64) as f32;
            for channel in 0..2 {
                frame[channel] += sample[channel] + (next[channel] - sample[channel]) * mix;
            }
            self.position += step;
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
}
