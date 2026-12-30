// SPDX-License-Identifier: AGPL-3.0-only
// Device worker scheduling adapted from Nota's AudioThreadPool.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    sync::{
        Arc, Mutex, OnceLock, RwLock, RwLockReadGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread::Thread,
};

#[cfg(unix)]
pub use ndms_plugins::{AudioUnitTarget, AudioUnitWorkgroups};

#[cfg(unix)]
impl crate::Renderer {
    /// Move newly prepared AU controls out before the graph enters the callback.
    pub fn take_audio_units(&mut self) -> Vec<AudioUnitTarget> {
        std::mem::take(&mut self.audio_units)
    }
}

/// The worker that successfully joins must call this on the same thread.
pub type Leave = Box<dyn FnOnce()>;
type Join = Box<dyn Fn() -> Option<Leave> + Send + Sync>;

/// One output stream, including graphs published after the device starts.
#[derive(Clone, Default)]
pub struct DeviceWorkgroup(Arc<Device>);

#[derive(Default)]
struct Device {
    running: OnceLock<Running>,
    // Parked threads that need a wake-up to join or leave.
    followers: Mutex<Vec<Thread>>,
}

pub(crate) struct Running {
    accepting: AtomicBool,
    join: RwLock<Option<Join>>,
}

impl DeviceWorkgroup {
    /// Publish once, after native startup. Each new stream gets a fresh binding.
    pub fn start(
        &self,
        join: impl Fn() -> Option<Leave> + Send + Sync + 'static,
    ) -> Option<WorkgroupSession> {
        self.0
            .running
            .set(Running {
                accepting: AtomicBool::new(true),
                join: RwLock::new(Some(Box::new(join))),
            })
            .ok()?;
        self.wake_followers();
        Some(WorkgroupSession {
            device: self.clone(),
        })
    }

    pub(crate) fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Wake this thread when the device starts or stops. Call follow afterwards.
    pub(crate) fn wake_on_change(&self, thread: Thread) {
        self.0.followers.lock().unwrap().push(thread);
    }

    fn wake_followers(&self) {
        for thread in &*self.0.followers.lock().unwrap() {
            thread.unpark();
        }
    }
}

/// Drop on the control thread before stopping the device. Waits for all leaves,
/// including workers concurrently entering the OS join call.
#[must_use]
pub struct WorkgroupSession {
    device: DeviceWorkgroup,
}

impl Drop for WorkgroupSession {
    fn drop(&mut self) {
        let group = self.device.0.running.get().expect("started workgroup");
        group.accepting.store(false, Ordering::Release);
        self.device.wake_followers();
        let join = group.join.write().unwrap().take();
        drop(join);
    }
}

#[derive(Default)]
pub(crate) enum Worker<'a> {
    #[default]
    Waiting,
    Joined {
        group: &'a Running,
        _lease: RwLockReadGuard<'a, Option<Join>>,
        leave: Option<Leave>,
    },
    Finished,
}

impl<'a> Worker<'a> {
    pub(crate) fn follow(&mut self, device: &'a DeviceWorkgroup) {
        match self {
            Self::Waiting => {
                let Some(group) = device.0.running.get() else {
                    return;
                };
                let Ok(lease) = group.join.try_read() else {
                    return;
                };
                if group.accepting.load(Ordering::Acquire)
                    && let Some(join) = lease.as_ref()
                    && let Some(leave) = join()
                {
                    *self = Self::Joined {
                        group,
                        _lease: lease,
                        leave: Some(leave),
                    };
                } else {
                    *self = Self::Finished;
                }
            }
            Self::Joined { group, .. } if !group.accepting.load(Ordering::Acquire) => {
                *self = Self::Finished;
            }
            _ => {}
        }
    }
}

impl Drop for Worker<'_> {
    fn drop(&mut self) {
        if let Self::Joined { leave, .. } = self
            && let Some(leave) = leave.take()
        {
            leave();
        }
    }
}
