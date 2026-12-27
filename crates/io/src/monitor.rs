// SPDX-License-Identifier: AGPL-3.0-only

use crate::IoError;
use ndms_recording::MonitorOutput;
use rtrb::{Consumer, Producer, RingBuffer};

pub struct OutputMonitor {
    pub generation: u64,
    pub gain: f32,
    pub sink: MonitorOutput,
}

pub(crate) struct MonitorControl {
    pending: Producer<Option<OutputMonitor>>,
    retired: Consumer<OutputMonitor>,
}

pub(crate) struct MonitorEndpoint {
    pending: Consumer<Option<OutputMonitor>>,
    retired: Producer<OutputMonitor>,
    pub(crate) active: Option<OutputMonitor>,
    pub(crate) audition: crate::audition::Mix,
    pub(crate) mix: Option<crate::OutputMix>,
    pub(crate) stereo: Option<ndms_engine::StereoMaster>,
}

pub(crate) fn connect() -> (MonitorControl, crate::audition::Control, MonitorEndpoint) {
    let (audition_control, audition) = crate::audition::connect();
    let (pending_tx, pending_rx) = RingBuffer::new(4);
    let (retired_tx, retired_rx) = RingBuffer::new(4);
    (
        MonitorControl {
            pending: pending_tx,
            retired: retired_rx,
        },
        audition_control,
        MonitorEndpoint {
            pending: pending_rx,
            retired: retired_tx,
            active: None,
            audition,
            mix: None,
            stereo: None,
        },
    )
}

impl MonitorControl {
    pub(crate) fn set(&mut self, monitor: Option<OutputMonitor>) -> Result<(), IoError> {
        while self.retired.pop().is_ok() {}
        if monitor
            .as_ref()
            .is_some_and(|monitor| !(0.0..=1.0).contains(&monitor.gain))
        {
            return Err(IoError::InvalidMonitorGain);
        }
        self.pending.push(monitor).map_err(|_| IoError::MonitorBusy)
    }
}

impl MonitorEndpoint {
    pub(crate) fn refresh(&mut self) {
        if self.active.is_none() {
            if let Ok(monitor) = self.pending.pop() {
                self.active = monitor;
            }
        } else if let Ok(slot) = self.retired.write_chunk_uninit(1)
            && let Ok(monitor) = self.pending.pop()
        {
            // The ring keeps replaced endpoints alive until the control thread reclaims them.
            slot.fill_from_iter(std::mem::replace(&mut self.active, monitor));
        }
    }
}

pub(crate) fn shared_clock_selftest() -> bool {
    const BLOCK: usize = 512;
    const FIRST: usize = 10;
    const GENERATION: u64 = 1;
    let Ok((mut source, sink)) = ndms_recording::monitor_pair(BLOCK) else {
        return false;
    };
    let (mut control, _, mut device) = connect();
    if control
        .set(Some(OutputMonitor {
            generation: GENERATION,
            gain: 1.0,
            sink,
        }))
        .is_err()
    {
        return false;
    }
    let input: [[f32; 2]; BLOCK] = std::array::from_fn(|index| {
        let value = index as f32;
        [value, -value]
    });
    if source.push(GENERATION, &input) != BLOCK {
        return false;
    }
    device.refresh();
    let Some(monitor) = &mut device.active else {
        return false;
    };
    let mut first = [[0.0; 2]; FIRST];
    let mut rest = [[0.0; 2]; BLOCK - FIRST];
    monitor
        .sink
        .mix(monitor.generation, &mut first, monitor.gain)
        == FIRST
        && monitor
            .sink
            .mix(monitor.generation, &mut rest, monitor.gain)
            == BLOCK - FIRST
        && first == input[..FIRST]
        && rest == input[FIRST..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChannelPair, Counters, OutputConfig, write_output};
    use ndms_engine::Renderer;
    use ndms_project::ProjectDocument;
    use ndms_realtime::GraphStamp;
    use ndms_recording::monitor_pair;

    #[test]
    fn monitor_can_attach_and_detach_at_callback_boundaries() {
        let (mut control, _, mut callback) = connect();
        let renderer = Renderer::prepare(&ProjectDocument::new(), 48_000).unwrap();
        let stamp = GraphStamp {
            generation: 1,
            revision: 0,
        };
        let (_playback, mut endpoint) = ndms_realtime::connect(renderer, stamp);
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
        let (mut source, sink) = monitor_pair(2).unwrap();
        source.push(10, &[[0.25, -0.5]]);
        control
            .set(Some(OutputMonitor {
                generation: 10,
                gain: 0.5,
                sink,
            }))
            .unwrap();
        assert!(callback.active.is_none());
        let mut frames = [0.0; 4];
        write_output(
            &mut endpoint,
            &mut frames,
            &config,
            &counters,
            &mut callback,
            |sample| sample,
        );
        assert_eq!(frames, [0.0, -0.25, 0.0, 0.125]);
        control.set(None).unwrap();
        write_output(
            &mut endpoint,
            &mut frames,
            &config,
            &counters,
            &mut callback,
            |sample| sample,
        );
        assert!(callback.active.is_none());
        assert_eq!(frames, [0.0; 4]);
        assert_eq!(control.retired.slots(), 1);
        control.set(None).unwrap();
        assert_eq!(control.retired.slots(), 0);
    }
}
