// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    Device, InputConfig, InputDevice, InputProblem, InputStatus,
    capture::{Capture, State},
};
use crate::IoError;
use std::{
    cell::UnsafeCell,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{
            AtomicU8,
            Ordering::{AcqRel, Acquire, Relaxed, Release},
        },
    },
    thread,
    time::{Duration, Instant},
};

const MAX_CAPTURES: usize = 16;
const OPEN: u8 = 1;
const IN_CALLBACK: u8 = 2;

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    serial: 0,
    active: None,
});

struct Registry {
    serial: u64,
    active: Option<Arc<Active>>,
}

pub(crate) struct Lease(Arc<Active>);

impl Lease {
    pub(crate) fn config(&self) -> &InputConfig {
        &self.0.config
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut registry = lock(&REGISTRY);
        let mut session = lock(&self.0.session);
        session.alive = false;
        let closing = self.0.captures.each_ref().map(CaptureSlot::close);
        let mut check_problem = lock(&self.0.check_problem);
        if closing.contains(&true) {
            let problem = check_problem
                .as_ref()
                .and_then(|check| check())
                .unwrap_or(InputProblem::DeviceUnavailable);
            for (slot, was_open) in self.0.captures.iter().zip(closing) {
                // SAFETY: we hold the session guard and have closed all slots.
                if was_open && let Some(capture) = unsafe { slot.reclaim() } {
                    capture.state.fail(problem);
                }
            }
        }
        *check_problem = None;
        registry.active = None;
    }
}

pub(crate) fn latency_ns(frames: Option<u32>, rate: u32) -> u64 {
    u64::from(frames.unwrap_or(0)) * 1_000_000_000 / u64::from(rate)
}

pub(crate) struct Writer {
    active: Arc<Active>,
    latency_ns: u64,
}

impl Writer {
    /// Publish the next buffer from the serial ASIO audio callback.
    pub(crate) fn process_at(&mut self, position: Option<i64>, samples: &[f32], callback_ns: u64) {
        let active = &self.active;
        if !active.captures.iter().any(CaptureSlot::is_open) {
            return;
        }
        let channels = usize::from(active.config.channels);
        if !samples.len().is_multiple_of(channels) {
            for slot in &active.captures {
                slot.process(|capture| capture.state.fail(InputProblem::StreamInvalidated));
            }
            return;
        }
        let host_time = Some(callback_ns.saturating_sub(self.latency_ns));
        for slot in &active.captures {
            slot.process(|capture| {
                capture.process(position, host_time, samples.len() / channels, Ok(samples));
            });
        }
    }
}

pub(crate) fn register(
    mut config: InputConfig,
    channels: &[bool],
    problem: impl Fn() -> Option<InputProblem> + Send + Sync + 'static,
) -> Result<(Lease, Writer), IoError> {
    if channels.len() != usize::from(config.channels) {
        return Err(IoError::InvalidInputRoutes);
    }
    if config
        .device_id
        .strip_prefix("asio:")
        .is_none_or(str::is_empty)
    {
        return Err(IoError::InvalidAudioDeviceId(config.device_id));
    }
    if config.channels == 0 {
        return Err(IoError::NoInputChannels);
    }
    if config.sample_rate == 0 {
        return Err(IoError::ZeroSetting {
            setting: "sample rate",
        });
    }
    let mut registry = lock(&REGISTRY);
    if registry.active.is_some() {
        return Err(IoError::AudioDeviceUnavailable(config.device_id));
    }
    registry.serial = registry
        .serial
        .checked_add(1)
        .ok_or_else(|| IoError::AudioDeviceUnavailable(config.device_id.clone()))?;
    config.device_id = format!("{}:{}", config.device_id, registry.serial);
    let active = Arc::new(Active {
        config,
        channels: channels.to_owned(),
        check_problem: Mutex::new(Some(Box::new(problem))),
        session: Mutex::new(Session {
            alive: true,
            shared: false,
        }),
        captures: std::array::from_fn(|_| CaptureSlot::default()),
    });
    registry.active = Some(Arc::clone(&active));
    let latency_ns = latency_ns(active.config.latency_frames, active.config.sample_rate);
    Ok((Lease(Arc::clone(&active)), Writer { active, latency_ns }))
}

pub(super) fn select(device_id: &str) -> Result<InputDevice, IoError> {
    let registry = lock(&REGISTRY);
    let active = registry
        .active
        .as_ref()
        .filter(|active| active.config.device_id == device_id)
        .ok_or_else(|| IoError::AudioDeviceUnavailable(device_id.to_owned()))?;
    Ok(InputDevice {
        config: active.config.clone(),
        device: Device::Asio(Arc::clone(active)),
    })
}

type CheckProblem = Box<dyn Fn() -> Option<InputProblem> + Send + Sync>;

pub(super) struct Active {
    config: InputConfig,
    channels: Vec<bool>,
    check_problem: Mutex<Option<CheckProblem>>,
    session: Mutex<Session>,
    captures: [CaptureSlot; MAX_CAPTURES],
}

struct Session {
    alive: bool,
    shared: bool,
}

#[derive(Default)]
struct CaptureSlot {
    gate: AtomicU8,
    capture: UnsafeCell<Option<Capture>>,
}

// SAFETY: session control serializes publication and reclamation with its mutex.
// The callback has exclusive access between setting and clearing IN_CALLBACK.
// Control publishes before opening admission and waits for that callback to
// finish after closing admission before reclaiming.
unsafe impl Sync for CaptureSlot {}

impl CaptureSlot {
    fn is_open(&self) -> bool {
        self.gate.load(Relaxed) & OPEN != 0
    }

    // SAFETY: the caller holds the session guard and the slot is closed and empty.
    unsafe fn publish(&self, capture: Capture) {
        unsafe { *self.capture.get() = Some(capture) };
        self.gate.store(OPEN, Release);
    }

    fn process(&self, process: impl FnOnce(&mut Capture)) {
        if !self.is_open()
            || self
                .gate
                .compare_exchange(OPEN, OPEN | IN_CALLBACK, Acquire, Relaxed)
                .is_err()
        {
            return;
        }
        let _admission = CallbackAdmission(&self.gate);
        // SAFETY: IN_CALLBACK keeps the capture alive and exclusively accessible.
        if let Some(capture) = unsafe { &mut *self.capture.get() } {
            process(capture);
        }
    }

    fn close(&self) -> bool {
        self.gate.fetch_and(!OPEN, AcqRel) & OPEN != 0
    }

    // SAFETY: the caller holds the session guard and has closed this slot.
    unsafe fn reclaim(&self) -> Option<Capture> {
        while self.gate.load(Acquire) & IN_CALLBACK != 0 {
            thread::sleep(Duration::from_millis(1));
        }
        unsafe { (*self.capture.get()).take() }
    }
}

struct CallbackAdmission<'a>(&'a AtomicU8);

impl Drop for CallbackAdmission<'_> {
    fn drop(&mut self) {
        self.0.fetch_and(!IN_CALLBACK, Release);
    }
}

impl Active {
    fn problem(&self) -> Option<InputProblem> {
        lock(&self.check_problem)
            .as_ref()
            .map_or(Some(InputProblem::DeviceUnavailable), |check| check())
    }

    pub(super) fn accepts(&self, route: super::InputChannels) -> bool {
        let available = |index: u16| {
            self.channels
                .get(usize::from(index))
                .copied()
                .unwrap_or(false)
        };
        match route {
            super::InputChannels::Mono(channel) => available(channel),
            super::InputChannels::Stereo(pair) => available(pair.left) && available(pair.right),
        }
    }

    pub(super) fn start(
        self: Arc<Self>,
        capture: Capture,
        share_session: bool,
    ) -> Result<Stream, IoError> {
        let state = Arc::clone(&capture.state);
        if let Some(latency) = self.config.latency_frames {
            state.latency_frames.store(latency, Relaxed);
        }
        let mut session = lock(&self.session);
        let unavailable = || IoError::AudioDeviceUnavailable(self.config.device_id.clone());
        let slot = self
            .captures
            .iter()
            .position(|slot| !slot.is_open())
            .ok_or_else(unavailable)?;
        if !session.alive
            || !(session.shared && share_session) && self.captures.iter().any(CaptureSlot::is_open)
            || self.problem().is_some()
        {
            return Err(unavailable());
        }
        session.shared = share_session;
        // SAFETY: the session guard protects the empty, closed slot.
        unsafe { self.captures[slot].publish(capture) };
        drop(session);
        Ok(Stream {
            active: self,
            state,
            slot,
            started: Instant::now(),
        })
    }
}

pub(super) struct Stream {
    active: Arc<Active>,
    state: Arc<State>,
    slot: usize,
    started: Instant,
}

impl Stream {
    pub(super) fn status(&self) -> InputStatus {
        if let Some(problem) = self.active.problem() {
            self.state.fail(problem);
        } else if self.started.elapsed() >= Duration::from_secs(3)
            && self.state.status().callbacks == 0
        {
            self.state.fail(InputProblem::StartupTimeout);
        }
        self.state.status()
    }

    pub(super) fn stop(self) -> InputStatus {
        self.status();
        let state = Arc::clone(&self.state);
        drop(self);
        state.status()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let session = lock(&self.active.session);
        let slot = &self.active.captures[self.slot];
        slot.close();
        // SAFETY: the session guard keeps the slot closed until it is reclaimed.
        let capture = unsafe { slot.reclaim() };
        drop(session);
        drop(capture);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

    impl Writer {
        fn process(&mut self, position: Option<i64>, samples: &[f32]) {
            self.process_at(position, samples, 1_000_000_000);
        }
    }

    static REGISTRY_TEST: Mutex<()> = Mutex::new(());
    const TEST_WAIT: Duration = Duration::from_secs(5);

    struct Hold {
        entered: SyncSender<()>,
        resume: Receiver<()>,
    }

    impl Hold {
        fn until_released(self) -> bool {
            self.entered.send(()).is_ok() && self.resume.recv_timeout(TEST_WAIT).is_ok()
        }
    }

    fn while_held<T: Send>(hold: impl FnOnce(Hold) -> T + Send, observe: impl FnOnce()) -> T {
        thread::scope(|scope| {
            let (entered, wait_for_entry) = sync_channel(1);
            let (release, resume) = sync_channel(1);
            let holder = scope.spawn(move || hold(Hold { entered, resume }));
            wait_for_entry
                .recv_timeout(TEST_WAIT)
                .expect("holder did not enter");
            observe();
            release.send(()).expect("holder stopped waiting");
            holder.join().unwrap()
        })
    }

    fn config() -> InputConfig {
        InputConfig {
            device_id: "asio:synthetic".into(),
            device_name: "Synthetic input".into(),
            sample_rate: 48_000,
            channels: 2,
            buffer_frames: Some(2),
            latency_frames: Some(3),
        }
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    #[test]
    fn f0901_asio_round_trip_aligns_physical_samples_with_the_output_clock() {
        use super::super::{InputChannels, InputRoute, capture::heap_ops_during};
        use crate::{ChannelPair, Counters, GraphStamp, Output, OutputConfig, RecordingClock};
        use ndms_recording::{AudioRoute, RecordingConfig, Source};

        let _registry = lock(&REGISTRY_TEST);
        for (quantum, count_in) in [(4_u32, 0), (4, 4), (8, 0), (8, 8)] {
            let root = tempfile::tempdir().unwrap();
            let input_config = InputConfig {
                buffer_frames: Some(quantum),
                ..config()
            };
            let (lease, mut writer) = register(input_config, &[true, true], || None).unwrap();
            let (mut stream, recorder) = ndms_recording::open(
                root.path(),
                RecordingConfig {
                    generation: 1,
                    sample_rate: 48_000,
                    start_frame: 0,
                    punch_in: None,
                    punch_out: None,
                    loop_frames: None,
                    project_loop: None,
                    audio_queue_frames: 32,
                    event_queue_capacity: 8,
                    audio: vec![AudioRoute {
                        track: 0,
                        channels: 1,
                        source: Source::Physical {
                            input_frames: 0,
                            output_frames: 0,
                        },
                    }],
                    midi: vec![],
                    session_slots: false,
                },
            )
            .unwrap();
            let clock = RecordingClock::default();
            let input = InputDevice::select(&lease.config().device_id)
                .unwrap()
                .start_recording(
                    1,
                    0,
                    vec![InputRoute {
                        channels: InputChannels::Mono(0),
                        sink: stream.audio.remove(0),
                    }],
                    None,
                    Some(clock.clone().after_count_in(count_in)),
                )
                .unwrap();

            let stamp = GraphStamp {
                generation: 1,
                revision: 0,
            };
            let renderer =
                crate::Renderer::prepare(&crate::ProjectDocument::new(), 48_000).unwrap();
            let (control, mut endpoint) = ndms_realtime::connect(renderer, stamp);
            let (monitor, audition, mut monitor_endpoint) = crate::monitor::connect();
            let mut out = Output {
                stream: None,
                control,
                monitor,
                audition,
                config: OutputConfig {
                    device_id: lease.config().device_id.clone(),
                    device_name: "Synthetic ASIO".into(),
                    sample_rate: 48_000,
                    channels: 2,
                    pair: ChannelPair::default(),
                    cue_pair: None,
                    buffer_frames: Some(quantum),
                    latency_frames: Some(quantum),
                    sample_format: "ASIO".into(),
                },
                counters: Arc::new(Counters::default()),
            };
            if count_in == 0 {
                out.control().play();
                out.arm_rolling_capture(stamp, None, clock.clone(), None)
                    .unwrap();
            } else {
                let mixer = out.clocked_count_in_mixer(clock.clone(), Box::new(|_, _| {}));
                out.control()
                    .play_after_arrangement_count_in(stamp, 0, count_in as u64, mixer)
                    .unwrap();
            }
            let mut routing = crate::asio_output::Routing::new(out.config().clone());
            // Capture is three frames ahead of the switch. Output trails it by one buffer.
            let first = 3 + quantum as usize + count_in as usize;
            let frames = quantum as usize * 4;
            let mut pcm = vec![0.0; frames * 2];
            let mut output = vec![0.0; quantum as usize * 2];
            pcm[first * 2] = 0.5;
            pcm[(first + 4) * 2] = -0.25;
            for (index, samples) in pcm.chunks_exact(output.len()).enumerate() {
                let callback_ns =
                    1_000_000_000 + index as u64 * u64::from(quantum) * 1_000_000_000 / 48_000;
                assert_eq!(
                    heap_ops_during(|| {
                        writer.process_at(
                            Some(i64::from(quantum) * index as i64),
                            samples,
                            callback_ns,
                        );
                        routing.render(
                            &mut endpoint,
                            &mut output,
                            &out.counters,
                            &mut monitor_endpoint,
                            callback_ns,
                        );
                    }),
                    0
                );
            }
            assert_eq!(
                clock.host_time(),
                Some(1_000_000_000 + u64::from(quantum) * 1_000_000_000 / 48_000)
            );
            let status = input.stop().unwrap();
            assert_eq!(status.next_frame, (frames - first) as u64);
            assert_eq!(status.device_lost_frames, 0);
            let recording = recorder.finish(5).unwrap();
            let take = &recording.takes()[0];
            assert_eq!(take.audio[0].missing_frames, 0);
            let saved = ndms_media::Audio::read(&take.audio[0].path).unwrap();
            assert_eq!(
                saved.frames,
                [[0.5; 2], [0.0; 2], [0.0; 2], [0.0; 2], [-0.25; 2]]
            );
        }
    }

    #[test]
    fn f0885_session_routes_share_one_callback_and_detach_independently() {
        use super::super::{InputChannels, InputRoute, capture::heap_ops_during};
        use ndms_recording::{AudioRoute, RecordingConfig, Source};

        let _registry = lock(&REGISTRY_TEST);
        let root = tempfile::tempdir().unwrap();
        let start_gate = Arc::new(Mutex::new(None::<Hold>));
        let gate = Arc::clone(&start_gate);
        let (lease, mut writer) = register(config(), &[true, true], move || {
            let hold = lock(&gate).take();
            hold.is_some_and(|hold| !hold.until_released())
                .then_some(InputProblem::StartupTimeout)
        })
        .unwrap();
        let device = &lease.config().device_id;
        let start = |track, frame, channel| {
            let (mut stream, recorder) = ndms_recording::open(
                root.path(),
                RecordingConfig {
                    generation: 1,
                    sample_rate: 48_000,
                    start_frame: frame,
                    punch_in: None,
                    punch_out: None,
                    loop_frames: None,
                    project_loop: None,
                    audio_queue_frames: 32,
                    event_queue_capacity: 8,
                    audio: vec![AudioRoute {
                        track,
                        channels: 1,
                        source: Source::Internal,
                    }],
                    midi: vec![],
                    session_slots: false,
                },
            )
            .unwrap();
            let input = InputDevice::select(device)
                .unwrap()
                .start_session_recording(
                    1,
                    frame,
                    vec![InputRoute {
                        channels: InputChannels::Mono(channel),
                        sink: stream.audio.remove(0),
                    }],
                    None,
                    None,
                )
                .unwrap();
            (input, recorder)
        };
        let (one, recorder_one) = start(0, 100, 0);
        writer.process(Some(1_000), &[0.1, -0.1, 0.2, -0.2]);
        let (two, recorder_two) = while_held(
            |hold| {
                *lock(&start_gate) = Some(hold);
                start(1, 104, 1)
            },
            || {
                assert_eq!(
                    heap_ops_during(|| writer.process(Some(1_002), &[0.25, -0.25, 0.275, -0.275])),
                    0
                );
            },
        );
        assert!(
            InputDevice::select(device)
                .unwrap()
                .start_blocks(1)
                .is_err()
        );
        assert_eq!(
            heap_ops_during(|| writer.process(Some(1_004), &[0.3, -0.3, 0.4, -0.4])),
            0
        );
        let stop_one = one.stop().unwrap();
        assert_eq!(stop_one.next_frame, 106);
        assert_eq!(stop_one.device_lost_frames, 0);
        while_held(
            |hold| {
                let _control = lock(&lease.0.session);
                assert!(hold.until_released());
            },
            || {
                assert_eq!(
                    heap_ops_during(|| writer.process(Some(1_006), &[0.5, -0.5])),
                    0
                );
            },
        );
        let stop_two = two.stop().unwrap();
        assert_eq!(stop_two.next_frame, 107);
        assert_eq!(stop_two.device_lost_frames, 0);
        for (recording, start, expected) in [
            (
                recorder_one.finish(stop_one.next_frame).unwrap(),
                100,
                vec![0.1, 0.2, 0.25, 0.275, 0.3, 0.4],
            ),
            (
                recorder_two.finish(stop_two.next_frame).unwrap(),
                104,
                vec![-0.3, -0.4, -0.5],
            ),
        ] {
            let take = &recording.takes()[0];
            assert_eq!(take.start_frame, start);
            assert_eq!(take.frame_count, expected.len() as u64);
            let wav = ndms_media::Audio::read(&take.audio[0].path).unwrap();
            assert_eq!(
                wav.frames,
                expected
                    .into_iter()
                    .map(|sample| [sample; 2])
                    .collect::<Vec<_>>()
            );
        }

        let lanes = [0, 1].map(|_| {
            let (producer, blocks) = super::super::blocks::channel(2, 2).unwrap();
            let capture = Capture::with_blocks(2, producer);
            let state = Arc::downgrade(&capture.state);
            let input = Arc::clone(&lease.0).start(capture, true).unwrap();
            (input, blocks, state)
        });
        writer.process(Some(1_007), &[0.75, -0.75]);
        drop(lease);
        writer.process(Some(1_008), &[0.875, -0.875]);
        for (input, mut blocks, state) in lanes {
            assert_eq!(state.strong_count(), 1);
            let status = input.stop();
            assert_eq!(status.problem, Some(InputProblem::DeviceUnavailable));
            assert_eq!(status.next_frame, 1);
            let mut captured = [0.0; 4];
            assert_eq!(blocks.read(&mut captured), 1);
            assert_eq!(captured[..2], [0.75, -0.75]);
        }
    }

    #[test]
    fn selected_input_is_exclusive_and_scoped_to_its_running_output() {
        fn send<T: Send>() {}
        send::<super::super::Input>();
        send::<super::super::InputBlocks>();

        let _registry = lock(&REGISTRY_TEST);
        assert!(InputDevice::select("asio:synthetic").is_err());
        let (lease, mut writer) = register(config(), &[true, true], || None).unwrap();
        let id = lease.config().device_id.clone();
        assert!(InputDevice::select("asio:synthetic").is_err());
        assert!(register(config(), &[true, true], || None).is_err());
        let stale_selection = InputDevice::select(&id).unwrap();
        writer.process(Some(98), &[1.0, 2.0]);
        let (input, mut blocks) = InputDevice::select(&id).unwrap().start_blocks(16).unwrap();
        assert_eq!(blocks.available_frames(), 0);
        assert!(InputDevice::select(&id).unwrap().start_blocks(1).is_err());
        writer.process(Some(100), &[3.0, 4.0, 5.0, 6.0]);
        assert_eq!(input.status().latency_frames, Some(3));
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        assert_eq!(input.status().clock.unwrap().frame, 0);

        writer = thread::scope(|scope| {
            let (writing_started, wait_for_writer) = sync_channel(1);
            let writing = scope.spawn(move || {
                writing_started.send(()).unwrap();
                for frame in 102..1000 {
                    writer.process(Some(frame), &[7.0, 8.0]);
                }
                writer
            });
            wait_for_writer
                .recv_timeout(TEST_WAIT)
                .expect("writer did not start");
            let stopped = input.stop().unwrap();
            let buffered = blocks.available_frames();
            let writer = writing.join().unwrap();
            assert_eq!(blocks.available_frames(), buffered);
            assert!(stopped.next_frame >= buffered as u64);
            writer
        });

        let mut captured = [0.0; 32];
        assert!(blocks.read(&mut captured) >= 2);
        assert_eq!(captured[..4], [3.0, 4.0, 5.0, 6.0]);
        assert_eq!(blocks.read(&mut captured), 0);

        let (input, mut blocks) = InputDevice::select(&id).unwrap().start_blocks(8).unwrap();
        writer.process(Some(1000), &[9.0, 10.0]);
        drop(lease);
        assert!(InputDevice::select(&id).is_err());
        assert!(stale_selection.start_blocks(8).is_err());
        assert_eq!(
            input.stop().unwrap().problem,
            Some(InputProblem::DeviceUnavailable)
        );
        assert_eq!(blocks.read(&mut captured), 1);
        assert_eq!(captured[..2], [9.0, 10.0]);

        let problem = Arc::new(Mutex::new(None));
        let health = Arc::clone(&problem);
        let (lease, mut failing) =
            register(config(), &[true, true], move || *lock(&health)).unwrap();
        let failed_id = &lease.config().device_id;
        let (input, mut blocks) = InputDevice::select(failed_id)
            .unwrap()
            .start_blocks(8)
            .unwrap();
        failing.process(Some(1000), &[11.0, 12.0]);
        assert_eq!(input.status().callbacks, 1);
        *lock(&problem) = Some(InputProblem::StreamInvalidated);
        assert_eq!(
            input.status().problem,
            Some(InputProblem::StreamInvalidated)
        );
        failing.process(Some(1001), &[13.0, 14.0]);
        assert_eq!(input.stop().unwrap().next_frame, 1);
        assert_eq!(blocks.read(&mut captured), 1);
        assert_eq!(captured[..2], [11.0, 12.0]);
        assert!(
            InputDevice::select(failed_id)
                .unwrap()
                .start_blocks(8)
                .is_err()
        );
        drop(lease);

        let (lease, mut replacement) = register(config(), &[true, false], || None).unwrap();
        assert!(lease.0.accepts(super::super::InputChannels::Mono(0)));
        assert!(!lease.0.accepts(super::super::InputChannels::Mono(1)));
        assert!(
            !lease
                .0
                .accepts(super::super::InputChannels::Stereo(Default::default()))
        );
        assert_ne!(lease.config().device_id, id);
        assert!(InputDevice::select(&id).is_err());
        let select_replacement = || InputDevice::select(&lease.config().device_id).unwrap();
        let (cancelled, cancelled_blocks) = select_replacement().start_blocks(1).unwrap();
        assert_eq!(cancelled.stop().unwrap().callbacks, 0);
        let (invalid, invalid_blocks) = select_replacement().start_blocks(1).unwrap();
        replacement.process(Some(1999), &[13.0]);
        assert_eq!(
            invalid.stop().unwrap().problem,
            Some(InputProblem::StreamInvalidated)
        );
        assert_eq!(invalid_blocks.available_frames(), 0);
        let (input, mut blocks) = select_replacement().start_blocks(1).unwrap();
        writer.process(Some(1001), &[11.0, 12.0]);
        assert_eq!(blocks.available_frames(), 0);
        replacement.process(Some(2000), &[13.0, 14.0]);
        assert_eq!(cancelled_blocks.available_frames(), 0);
        drop(input);
        replacement.process(Some(2001), &[15.0, 16.0]);
        assert_eq!(blocks.read(&mut captured), 1);
        assert_eq!(captured[..2], [13.0, 14.0]);
    }
}
