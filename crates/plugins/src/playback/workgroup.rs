// SPDX-License-Identifier: AGPL-3.0-only

use super::{OpenCancellation, PluginEffect, PluginError, PluginHost};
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
    Prepare(String),
    Activate,
    Detach(mpsc::Sender<()>),
}

#[derive(Default)]
pub(super) enum Binding {
    #[default]
    Detached,
    Prepared(String),
    Active,
}

impl Binding {
    pub(super) fn poll(
        &mut self,
        updates: &mpsc::Receiver<Update>,
        host: &mut PluginHost,
        rendering: bool,
    ) -> Result<(), PluginError> {
        while let Ok(update) = updates.try_recv() {
            match update {
                Update::Prepare(uid) if matches!(self, Self::Active) => {
                    host.set_audio_workgroup(Some(uid))?;
                }
                Update::Prepare(uid) => *self = Self::Prepared(uid),
                Update::Activate => self.activate(host)?,
                Update::Detach(done) => {
                    if matches!(self, Self::Active) {
                        host.set_audio_workgroup(None)?;
                    }
                    *self = Self::Detached;
                    let _ = done.send(());
                }
            }
        }
        // A tile can reach a newly installed worker before the UI polls the receipt.
        if rendering {
            self.activate(host)?;
        }
        Ok(())
    }

    fn activate(&mut self, host: &mut PluginHost) -> Result<(), PluginError> {
        if let Self::Prepared(uid) = self {
            host.set_audio_workgroup(Some(std::mem::take(uid)))?;
            *self = Self::Active;
        }
        Ok(())
    }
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
    pending: Vec<AudioUnitTarget>,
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
                    for unit in hosts.units.iter().chain(&hosts.pending) {
                        unit.prepare(uid);
                    }
                    for unit in &hosts.units {
                        unit.activate();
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
        if let Some(uid) = &hosts.uid {
            for unit in &units {
                unit.prepare(uid);
                unit.activate();
            }
        }
        hosts.units = units;
    }

    /// Cache the UID in the playback worker. Only the first tile or a successful
    /// install acknowledgement may send it to the isolated host.
    pub fn stage(&mut self, units: Vec<AudioUnitTarget>) {
        let mut hosts = self.0.lock().unwrap();
        if let Some(uid) = &hosts.uid {
            for unit in &units {
                unit.prepare(uid);
            }
        }
        hosts.pending = units;
    }

    pub fn finish_attach(&mut self, applied: bool) {
        let mut hosts = self.0.lock().unwrap();
        let pending = std::mem::take(&mut hosts.pending);
        if applied {
            if hosts.uid.is_some() {
                for unit in &pending {
                    unit.activate();
                }
            }
            hosts.units.extend(pending);
        }
    }
}

impl AudioUnitTarget {
    fn prepare(&self, uid: &str) {
        let _ = self.updates.send(Update::Prepare(uid.to_owned()));
    }

    fn activate(&self) {
        let _ = self.updates.send(Update::Activate);
        self.thread.unpark();
    }
}

impl Hosts {
    fn clear(&mut self) {
        if self.uid.is_none() {
            self.units.clear();
            self.pending.clear();
            return;
        }
        // Start every detach before waiting. One stalled AU must not multiply
        // the playback shutdown grace period by the number of inserts.
        let pending: Vec<_> = self
            .units
            .drain(..)
            .chain(self.pending.drain(..))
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
