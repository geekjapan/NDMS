// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::{
    Buffer, CALL_TIMEOUT, Channel, Device, FAILED, LATENCIES, OutputReady, RATE, RESET, Route,
    Session,
};

struct MockLane {
    input: bool,
    channel: usize,
    halves: [Box<[u8]>; 2],
}

struct Mock {
    rate: Cell<f64>,
    accepts_rate: bool,
    preferred: i32,
    inputs: Vec<i32>,
    outputs: Vec<i32>,
    max_inputs: usize,
    attempts: Cell<usize>,
    lanes: RefCell<Vec<MockLane>>,
    null_buffer: bool,
    start_failure: bool,
    stopped: Cell<usize>,
    disposed: Cell<bool>,
    render_finished: Option<Arc<AtomicBool>>,
}

impl Mock {
    fn new() -> Self {
        Self {
            rate: Cell::new(44_100.0),
            accepts_rate: true,
            preferred: 4,
            inputs: vec![19, 0, 19, 19, 19],
            outputs: vec![19, 19, 0, 19, 32],
            max_inputs: 2,
            attempts: Cell::new(0),
            lanes: RefCell::new(Vec::new()),
            null_buffer: false,
            start_failure: false,
            stopped: Cell::new(0),
            disposed: Cell::new(false),
            render_finished: None,
        }
    }

    fn wire(&self, channel: usize, half: usize) -> Vec<u8> {
        self.lanes
            .borrow()
            .iter()
            .find(|lane| !lane.input && lane.channel == channel)
            .unwrap()
            .halves[half]
            .to_vec()
    }
}

impl Device for Mock {
    fn name(&self) -> String {
        "Synthetic ASIO".into()
    }

    fn channels(&self) -> Result<(i32, i32), String> {
        Ok((self.inputs.len() as i32, self.outputs.len() as i32))
    }

    fn rate(&self) -> Option<f64> {
        Some(self.rate.get())
    }

    fn set_rate(&self, rate: f64) -> bool {
        if self.accepts_rate {
            self.rate.set(rate);
        }
        self.accepts_rate
    }

    fn buffer_size(&self) -> Result<(i32, i32, i32), String> {
        Ok((2, 4, self.preferred))
    }

    fn channel(&self, input: bool, index: i32) -> Result<Channel, String> {
        let formats = if input { &self.inputs } else { &self.outputs };
        Ok(Channel {
            name: String::new(),
            format: formats[index as usize],
        })
    }

    fn create_buffers(&self, buffers: &mut [Buffer], frames: i32) -> Result<(), String> {
        self.attempts.set(self.attempts.get() + 1);
        if buffers.iter().filter(|buffer| buffer.input != 0).count() > self.max_inputs {
            return Err("too many inputs".into());
        }
        for buffer in buffers {
            let input = buffer.input != 0;
            let channel = buffer.channel as usize;
            let code = if input {
                self.inputs[channel]
            } else {
                self.outputs[channel]
            };
            let width = match code {
                0 => 2,
                code => crate::asio_format::SampleFormat::from_code(code)
                    .unwrap()
                    .bytes_per_sample(),
            };
            let mut halves =
                std::array::from_fn(|_| vec![0xa5; frames as usize * width].into_boxed_slice());
            if input {
                for half in &mut halves {
                    for sample in half.chunks_exact_mut(4) {
                        sample.copy_from_slice(&(channel as f32 * 0.125).to_le_bytes());
                    }
                }
            }
            if !self.null_buffer {
                buffer.halves = std::array::from_fn(|half| halves[half].as_mut_ptr());
            }
            self.lanes.borrow_mut().push(MockLane {
                input,
                channel,
                halves,
            });
        }
        Ok(())
    }

    fn latencies(&self) -> (u32, u32) {
        (9, 12)
    }

    fn output_ready(&self) -> Option<OutputReady> {
        None
    }

    fn start(&self) -> Result<(), String> {
        if self.start_failure {
            Err("start rejected".into())
        } else {
            Ok(())
        }
    }

    fn stop(&self) -> Result<(), String> {
        if let Some(finished) = &self.render_finished {
            assert!(finished.load(SeqCst));
        }
        self.stopped.set(self.stopped.get() + 1);
        Ok(())
    }

    fn dispose_buffers(&self) -> Result<(), String> {
        self.lanes.borrow_mut().clear();
        self.disposed.set(true);
        Ok(())
    }

    #[cfg(all(windows, target_pointer_width = "64"))]
    fn control_panel(&self) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn duplex_falls_back_to_selected_input_lanes_and_keeps_other_outputs_silent() {
    let route = Route::new();
    let mut session = Session::new(Mock::new(), &route);
    let config = session.prepare(Some(48_000), 3, 0).unwrap();
    assert_eq!(config.driver_name, "Synthetic ASIO");
    assert_eq!(config.sample_rate, 48_000);
    assert!(!config.rate_refused);
    assert_eq!(config.buffer_frames, 4);
    assert_eq!((config.input_latency, config.output_latency), (9, 12));
    assert_eq!(config.input_channels[3], "In 4");
    assert_eq!(config.output_channels[2], "Out 3");
    assert_eq!(config.supported_inputs, [true, false, true, true, true]);
    assert_eq!(config.active_inputs, [false, false, false, true, true]);
    assert_eq!(config.supported_outputs, [true, true, false, true, false]);
    assert_eq!(session.device.attempts.get(), 2);
    assert_eq!(session.device.wire(0, 0), [0; 16]);
    assert_eq!(session.device.wire(0, 1), [0; 16]);

    session
        .start(Box::new(|position, input, output| {
            assert_eq!(position, Some(128));
            assert_eq!(input.len(), 20);
            assert_eq!(output.len(), 20);
            for (input, output) in input.chunks_exact(5).zip(output.chunks_exact_mut(5)) {
                assert_eq!(input, [0.0, 0.0, 0.0, 0.375, 0.5]);
                assert_eq!(output, [0.0; 5]);
                output[0] = input[3];
                output[2] = 0.5;
            }
        }))
        .unwrap();
    route.switch(1, || Some(128));
    assert_eq!(session.device.wire(0, 1), 0.375f32.to_le_bytes().repeat(4));
    assert_eq!(session.device.wire(1, 1), [0; 16]);
    assert_eq!(session.device.wire(2, 1), [0; 8]);
    assert_eq!(session.device.wire(3, 1), [0; 16]);
    assert_eq!(session.device.wire(0, 0), [0; 16]);
    assert_eq!(route.faults() & FAILED, 0);
    session.shutdown().unwrap();
    assert!(session.device.disposed.get());
}

#[test]
fn refusal_preserves_the_clock_and_invalid_driver_metadata_fails_cleanly() {
    let route = Route::new();
    let mut mock = Mock::new();
    mock.accepts_rate = false;
    mock.preferred = 0;
    mock.inputs.clear();
    let mut session = Session::new(mock, &route);
    let config = session.prepare(Some(96_000), 4, 0).unwrap();
    assert!(config.rate_refused);
    assert_eq!(config.sample_rate, 44_100);
    assert_eq!(config.buffer_frames, 2);
    session
        .start(Box::new(|_, input, _| assert!(input.is_empty())))
        .unwrap();
    route.switch(0, || None);
    assert_eq!(route.faults() & FAILED, 0);
    session.shutdown().unwrap();

    let mut unsupported = Session::new(Mock::new(), &route);
    assert!(unsupported.prepare(None, 0, 2).is_err());
    assert_eq!(unsupported.device.attempts.get(), 0);
    unsupported.shutdown().unwrap();

    let mut null_buffers = Session::new(
        Mock {
            null_buffer: true,
            max_inputs: 5,
            ..Mock::new()
        },
        &route,
    );
    assert!(null_buffers.prepare(None, 0, 0).is_err());
    null_buffers.shutdown().unwrap();
    assert!(null_buffers.device.disposed.get());

    let mut bad_clock = Session::new(
        Mock {
            rate: Cell::new(f64::NAN),
            ..Mock::new()
        },
        &route,
    );
    assert!(bad_clock.prepare(None, 0, 0).is_err());
    assert_eq!(bad_clock.device.attempts.get(), 0);
    bad_clock.shutdown().unwrap();
}

#[test]
fn stop_drains_the_in_flight_switch_before_stop_and_disposal() {
    let route = Route::new();
    let finished = Arc::new(AtomicBool::new(false));
    let mut session = Session::new(
        Mock {
            render_finished: Some(finished.clone()),
            ..Mock::new()
        },
        &route,
    );
    session.prepare(None, 0, 0).unwrap();
    let (entered, busy) = mpsc::sync_channel(1);
    let (release, go) = mpsc::sync_channel(1);
    let callbacks = Arc::new(AtomicUsize::new(0));
    let callback_count = callbacks.clone();
    session
        .start(Box::new(move |_, _, _| {
            callback_count.fetch_add(1, SeqCst);
            entered.send(()).unwrap();
            go.recv_timeout(Duration::from_secs(1)).unwrap();
            finished.store(true, SeqCst);
        }))
        .unwrap();

    thread::scope(|scope| {
        scope.spawn(|| route.switch(0, || None));
        busy.recv_timeout(Duration::from_secs(1)).unwrap();
        route.switch(1, || panic!("concurrent switch read driver time"));
        scope.spawn(move || {
            thread::sleep(Duration::from_millis(10));
            release.send(()).unwrap();
        });
        session.stop().unwrap();
        route.switch(1, || panic!("stopped switch read driver time"));
    });

    assert_eq!(callbacks.load(SeqCst), 1);
    assert_eq!(session.device.stopped.get(), 1);
    session.shutdown().unwrap();
    assert!(session.device.disposed.get());
    drop(session);
    route.switch(0, || panic!("released switch read driver time"));
}

#[test]
fn failed_start_and_disabled_route_do_not_dispatch_stale_render() {
    let route = Route::new();
    let mut session = Session::new(
        Mock {
            start_failure: true,
            ..Mock::new()
        },
        &route,
    );
    session.prepare(None, 0, 0).unwrap();
    assert!(
        session
            .start(Box::new(|_, _, _| panic!("failed start rendered")))
            .is_err()
    );
    route.switch(0, || panic!("failed start read driver time"));
    session.shutdown().unwrap();
    assert_eq!(session.device.stopped.get(), 1);
    assert!(session.device.disposed.get());

    let mut next = Session::new(Mock::new(), &route);
    next.prepare(None, 0, 0).unwrap();
    let called = Arc::new(AtomicBool::new(false));
    let callback = called.clone();
    next.start(Box::new(move |_, _, _| callback.store(true, SeqCst)))
        .unwrap();
    route.switch(1, || None);
    assert!(called.load(SeqCst));
    next.stop().unwrap();

    route.disable();
    assert!(
        next.start(Box::new(|_, _, _| panic!("disabled route rendered")))
            .is_err()
    );
    route.switch(1, || panic!("disabled route read driver time"));
    next.shutdown().unwrap();
}

#[test]
fn generation_faults_silence_both_halves_and_freeze_callbacks() {
    for fault in [RESET, LATENCIES, RATE, FAILED] {
        let route = Route::new();
        route.allow_messages(true);
        let mut session = Session::new(Mock::new(), &route);
        let config = session.prepare(None, 0, 0).unwrap();
        let rendered = Arc::new(AtomicUsize::new(0));
        let callback = rendered.clone();
        session
            .start(Box::new(move |_, _, output| {
                callback.fetch_add(1, SeqCst);
                output.fill(0.5);
            }))
            .unwrap();
        route.rate_changed(f64::from(config.sample_rate));
        let started = Instant::now();
        route.arm_watchdog(started);
        for half in 0..=1 {
            route.switch(half, || None);
            assert!(
                session
                    .device
                    .wire(0, half as usize)
                    .iter()
                    .any(|&byte| byte != 0)
            );
        }
        let observed = started + CALL_TIMEOUT;
        route.check_watchdog(observed, false);
        assert_eq!(route.faults(), 0);
        match fault {
            RESET => assert_eq!(route.message(3, 0), 1),
            LATENCIES => assert_eq!(route.message(6, 0), 1),
            RATE => route.rate_changed(96_000.0),
            FAILED => route.check_watchdog(observed + CALL_TIMEOUT, false),
            _ => unreachable!(),
        }
        assert_eq!(route.faults(), fault);
        assert_eq!(route.take_reset(), fault == RESET);
        assert!(!route.take_reset());
        assert_eq!(route.faults(), fault);
        for half in 0..=1 {
            route.switch(half, || None);
            if fault != FAILED {
                assert!(
                    session
                        .device
                        .wire(0, half as usize)
                        .iter()
                        .all(|&byte| byte == 0)
                );
            }
        }
        assert_eq!(rendered.load(SeqCst), 2);
        session.shutdown().unwrap();
    }
}

#[test]
fn driver_messages_respect_the_generation_and_quarantine() {
    let route = Route::new();
    let mut session = Session::new(Mock::new(), &route);
    route.allow_messages(true);
    assert_eq!(route.message(1, 7), 1);
    assert_eq!(route.message(1, 8), 0);
    assert_eq!(route.message(2, 0), 2);
    route.rate_changed(44_100.0);
    session.prepare(None, 0, 0).unwrap();
    assert_eq!(route.faults(), 0);
    assert_eq!(route.message(4, 0), 1);
    assert_eq!(route.message(15, 0), 1);
    assert_eq!(route.message(6, 0), 1);
    route.rate_changed(96_000.0);
    assert_eq!(route.faults(), RESET | LATENCIES | RATE);
    assert!(route.take_reset());
    route.disable();
    assert_eq!(route.message(3, 0), 0);
    route.rate_changed(48_000.0);
    assert!(!route.take_reset());

    route.reset();
    assert_eq!(route.faults(), 0);
    session.shutdown().unwrap();
}

#[test]
fn asio_dropout_reports_count_without_interrupting_output_and_reset_on_reconnect() {
    let route = Route::new();
    route.allow_messages(true);
    let mut session = Session::new(Mock::new(), &route);
    session.prepare(None, 0, 0).unwrap();
    assert_eq!(route.message(5, 0), 1);
    assert_eq!(route.xrun_count(), 0);
    session
        .start(Box::new(|_, _, output| output.fill(0.5)))
        .unwrap();

    assert_eq!(route.message(1, 5), 1);
    assert_eq!(route.message(1, 15), 1);
    assert_eq!(route.xrun_count(), 0);
    for selector in [5, 15, 15] {
        assert_eq!(route.message(selector, 0), 1);
    }
    assert_eq!(route.xrun_count(), 3);
    assert_eq!(route.faults(), 0);
    route.switch(0, || None);
    assert!(session.device.wire(0, 0).iter().any(|&byte| byte != 0));

    session.shutdown().unwrap();
    assert_eq!(route.message(15, 0), 0);
    assert_eq!(route.xrun_count(), 3);
    route.reset();

    route.allow_messages(true);
    let mut next = Session::new(Mock::new(), &route);
    next.prepare(Some(48_000), 0, 0).unwrap();
    next.start(Box::new(|_, _, _| {})).unwrap();
    assert_eq!(route.xrun_count(), 0);
    assert_eq!(route.message(15, 0), 1);
    assert_eq!(route.xrun_count(), 1);
    next.shutdown().unwrap();
}

#[test]
fn f2062_reopen_output_three_and_four_on_three_then_four_asio_wires() {
    use crate::{ChannelPair, Counters, GraphStamp, OutputConfig, asio_output, monitor};
    let saved = ChannelPair { left: 2, right: 3 };
    for channels in [4u16, 3, 4] {
        let route = Route::new();
        let mut session = Session::new(
            Mock {
                inputs: vec![],
                outputs: vec![19; usize::from(channels)],
                ..Mock::new()
            },
            &route,
        );
        let config = session.prepare(Some(48_000), 0, saved.left).unwrap();
        assert_eq!(config.output_channels.len(), usize::from(channels));
        let mut routing = asio_output::Routing::new(OutputConfig {
            device_id: "asio:synthetic".into(),
            device_name: config.driver_name,
            sample_rate: config.sample_rate,
            channels,
            pair: asio_output::main_pair(saved, channels),
            cue_pair: None,
            buffer_frames: Some(config.buffer_frames),
            latency_frames: Some(config.output_latency),
            sample_format: "ASIO".into(),
        });
        let renderer = crate::Renderer::prepare(&crate::ProjectDocument::new(), 48_000).unwrap();
        let (mut control, mut endpoint) = ndms_realtime::connect(
            renderer,
            GraphStamp {
                generation: 1,
                revision: 0,
            },
        );
        let (_, _, mut monitor) = monitor::connect();
        let counters = Counters::default();
        control
            .play_after_count_in(4, Box::new(|main, _| main.fill([0.75, -0.25])))
            .unwrap();
        session
            .start(Box::new(move |_, _, output| {
                routing.render(&mut endpoint, output, &counters, &mut monitor, 1)
            }))
            .unwrap();
        route.switch(0, || Some(0));
        assert_eq!(session.device.wire(0, 0), [0; 16]);
        assert_eq!(session.device.wire(1, 0), [0; 16]);
        let left = if channels == 3 { 0.25_f32 } else { 0.75 };
        assert_eq!(session.device.wire(2, 0), left.to_le_bytes().repeat(4));
        if channels == 4 {
            assert_eq!(
                session.device.wire(3, 0),
                (-0.25_f32).to_le_bytes().repeat(4)
            );
        }
        session.shutdown().unwrap();
    }
}
