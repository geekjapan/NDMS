// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::thread::{self, ThreadId};

const TIMEOUT: Duration = Duration::from_secs(5);

fn hybrid() -> Renderer {
    let document = impulse();
    let mut renderer = Renderer::prepare(&document, RATE).unwrap();
    renderer
        .enable_device_hybrid(&document, 0, Default::default())
        .unwrap()
        .unwrap();
    renderer
}

#[derive(Debug, PartialEq)]
enum Event {
    Join(ThreadId),
    Leave(ThreadId),
    Release,
}

struct Backend(mpsc::Sender<Event>);

impl Backend {
    fn join(&self) -> Option<ndms_engine::workgroup::Leave> {
        let events = self.0.clone();
        events.send(Event::Join(thread::current().id())).unwrap();
        Some(Box::new(move || {
            events.send(Event::Leave(thread::current().id())).unwrap();
        }))
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.0.send(Event::Release).unwrap();
    }
}

fn joined(events: &mpsc::Receiver<Event>) -> ThreadId {
    let Event::Join(id) = events.recv_timeout(TIMEOUT).unwrap() else {
        panic!("expected a worker to join");
    };
    assert_ne!(id, thread::current().id());
    id
}

#[test]
fn initial_and_replacement_workers_leave_before_device_release() {
    let (mut control, mut audio) = connect(hybrid(), FIRST);
    let device = audio.device_workgroup();
    let (sender, events) = mpsc::channel();
    let backend = Backend(sender);
    let session = device.start(move || backend.join()).unwrap();
    control.play();
    let mut block = [[0.0; 2]; 512];
    assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    assert_ne!(block[257], [0.0; 2]);
    let first = joined(&events);

    control.publish(revision(1), hybrid()).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    let second = joined(&events);
    assert_ne!(first, second);
    assert_eq!(control.reclaim(), 1);
    assert_eq!(events.try_recv(), Ok(Event::Leave(first)));

    control.publish(revision(2), hybrid()).unwrap();
    drop(session);
    assert_eq!(events.try_recv(), Ok(Event::Leave(second)));
    assert_eq!(events.try_recv(), Ok(Event::Release));
    assert!(device.start(|| None).is_none());
    assert_eq!(memory_operations(|| drop(audio)), (0, 0));
    assert_eq!(control.reclaim(), 2);
    assert_eq!(events.try_recv(), Err(TryRecvError::Disconnected));
}

#[test]
fn late_device_start_and_rejected_join_preserve_audio_without_retries() {
    let (mut control, mut audio) = connect(hybrid(), FIRST);
    control.play();
    let mut block = [[0.0; 2]; 512];
    audio.process(&mut block);
    let first = block;
    assert_ne!(first[257], [0.0; 2]);
    let (sender, events) = mpsc::channel();
    let session = audio
        .device_workgroup()
        .start(move || {
            sender.send(Event::Join(thread::current().id())).unwrap();
            None
        })
        .unwrap();
    joined(&events);
    for _ in 0..8 {
        control.seek(0);
        assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
        assert_eq!(block, first);
    }
    drop(session);
    assert_eq!(events.try_recv(), Err(TryRecvError::Disconnected));
}
