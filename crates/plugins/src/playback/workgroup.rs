// SPDX-License-Identifier: AGPL-3.0-only

use super::{OpenCancellation, PluginEffect};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread::Thread,
    time::Instant,
};

/// One approved asynchronous AU. Only the owning graph can take its sender.
pub struct AudioUnitTarget {
    pub(super) updates: mpsc::Sender<Update>,
    pub(super) thread: Thread,
    pub(super) cancellation: Arc<OpenCancellation>,
}

pub(super) enum Update {
    Attach(String),
    Detach(mpsc::Sender<()>),
}

impl PluginEffect {
    pub fn take_audio_unit(&mut self) -> Option<AudioUnitTarget> {
        if self.is_ready() {
            self.audio_unit.take()
        } else {
            None
        }
    }
}

/// Control-side endpoints for one output. The observer must not keep retired hosts alive.
#[derive(Default)]
pub struct AudioUnitWorkgroups(Arc<Mutex<Hosts>>);

#[derive(Default)]
struct Hosts {
    uid: Option<String>,
    units: Vec<AudioUnitTarget>,
}

impl AudioUnitWorkgroups {
    pub fn observer(&self) -> impl FnMut(Option<&str>) + Send + 'static {
        let weak = Arc::downgrade(&self.0);
        move |uid| {
            let Some(hosts) = weak.upgrade() else { return };
            let mut hosts = hosts.lock().unwrap();
            if let Some(uid) = uid {
                if hosts.uid.as_deref() != Some(uid) {
                    hosts.uid = Some(uid.to_owned());
                    for unit in &hosts.units {
                        unit.attach(uid);
                    }
                }
            } else {
                // A reconnect creates a fresh control and fresh instances.
                hosts.clear();
                hosts.uid = None;
            }
        }
    }

    pub fn replace(&mut self, units: Vec<AudioUnitTarget>) {
        let mut hosts = self.0.lock().unwrap();
        hosts.clear();
        hosts.extend(units);
    }

    pub fn extend(&mut self, units: Vec<AudioUnitTarget>) {
        self.0.lock().unwrap().extend(units);
    }
}

impl AudioUnitTarget {
    fn attach(&self, uid: &str) {
        let _ = self.updates.send(Update::Attach(uid.to_owned()));
        self.thread.unpark();
    }
}

impl Hosts {
    fn extend(&mut self, units: Vec<AudioUnitTarget>) {
        if let Some(uid) = &self.uid {
            for unit in &units {
                unit.attach(uid);
            }
        }
        self.units.extend(units);
    }

    fn clear(&mut self) {
        if self.uid.is_none() {
            self.units.clear();
            return;
        }
        // Start every detach before waiting. One stalled AU must not multiply
        // the playback shutdown grace period by the number of inserts.
        let pending: Vec<_> = self
            .units
            .drain(..)
            .filter_map(|unit| {
                let (done, ack) = mpsc::channel();
                unit.updates.send(Update::Detach(done)).ok()?;
                unit.thread.unpark();
                Some((ack, unit.cancellation))
            })
            .collect();
        let deadline = Instant::now() + super::SHUTDOWN_GRACE;
        for (ack, cancellation) in pending {
            if ack
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .is_err()
            {
                cancellation.terminate_stalled_au();
            }
        }
    }
}

impl Drop for Hosts {
    fn drop(&mut self) {
        self.clear();
    }
}
