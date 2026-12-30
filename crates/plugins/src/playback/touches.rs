// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::{ParameterEvent, PluginError, PluginHost};

/// Live control moves for one hosted device.
///
/// A worker that replaces the playing one shares these moves, so a graph rebuild neither drops a
/// held control nor forgets the value it replaced.
#[derive(Clone, Debug, Default)]
pub struct ParameterTouches(Arc<Shared>);

#[derive(Debug, Default)]
struct Shared {
    version: AtomicU64,
    touches: Mutex<BTreeMap<u32, Touch>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Touch {
    want: Want,
    /// The value before the hold. The worker fills it in before it applies the first move.
    original: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Want {
    Hold(f32),
    Keep(f32),
    Restore,
}

impl ParameterTouches {
    /// Set a value and hold it against automation until `keep` or `restore`.
    pub fn hold(&self, id: u32, value: f32) {
        self.edit(|touches| {
            let original = touches.get(&id).and_then(|touch| match touch.want {
                Want::Keep(value) => Some(value),
                Want::Hold(_) | Want::Restore => touch.original,
            });
            touches.insert(
                id,
                Touch {
                    want: Want::Hold(value),
                    original,
                },
            );
        });
    }

    /// Set a value without holding it. Automation can move the parameter from here.
    pub fn keep(&self, id: u32, value: f32) {
        self.edit(|touches| {
            touches.insert(
                id,
                Touch {
                    want: Want::Keep(value),
                    original: None,
                },
            );
        });
    }

    /// Stop holding and put back the value the hold replaced.
    pub fn restore(&self, id: u32) {
        self.edit(|touches| {
            if let Some(touch) = touches.get_mut(&id)
                && matches!(touch.want, Want::Hold(_))
            {
                touch.want = Want::Restore;
            }
        });
    }

    /// The value the current hold replaced, once the worker has read it.
    pub fn original(&self, id: u32) -> Option<f32> {
        self.lock().get(&id)?.original
    }

    pub fn same_device(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<u32, Touch>> {
        self.0
            .touches
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn edit(&self, change: impl FnOnce(&mut BTreeMap<u32, Touch>)) {
        let mut touches = self.lock();
        change(&mut touches);
        self.0.version.fetch_add(1, Ordering::Release);
    }

    /// Record values read for one version. A later edit makes the read out of date.
    fn record_originals(&self, version: u64, values: &BTreeMap<u32, f32>) -> bool {
        let mut touches = self.lock();
        if self.0.version.load(Ordering::Acquire) != version {
            return false;
        }
        for (id, value) in values {
            if let Some(touch) = touches.get_mut(id) {
                touch.original = Some(*value);
            }
        }
        true
    }
}

/// What one worker has applied from the shared moves.
#[derive(Default)]
pub(super) struct Applied {
    version: u64,
    wants: BTreeMap<u32, Want>,
}

impl Applied {
    pub(super) fn follow(
        &mut self,
        touches: &ParameterTouches,
        host: &mut PluginHost,
    ) -> Result<(), PluginError> {
        while touches.0.version.load(Ordering::Acquire) != self.version {
            let (version, mut next) = {
                let current = touches.lock();
                (touches.0.version.load(Ordering::Acquire), current.clone())
            };
            // An unknown ID ends the worker process, so check moves before they reach it.
            next.retain(|&id, touch| match touch.want {
                Want::Hold(value) | Want::Keep(value) => {
                    host.info().parameters.iter().any(|parameter| {
                        parameter.id == id && (parameter.min..=parameter.max).contains(&value)
                    })
                }
                Want::Restore => touch.original.is_some(),
            });
            let mut originals = BTreeMap::new();
            for (&id, touch) in &next {
                if matches!(touch.want, Want::Hold(_))
                    && touch.original.is_none()
                    && let Some(value) = accepted(host.parameter(id))?
                {
                    originals.insert(id, value);
                }
            }
            if !touches.record_originals(version, &originals) {
                continue;
            }
            for (id, touch) in next {
                let value = match (self.wants.insert(id, touch.want), touch.want) {
                    (Some(old), want) if old == want => continue,
                    (Some(Want::Hold(old)), Want::Keep(value)) if old == value => continue,
                    (_, Want::Hold(value) | Want::Keep(value)) => value,
                    (_, Want::Restore) => touch.original.expect("retained with its original"),
                };
                accepted(host.set_parameter(id, value))?;
            }
            self.version = version;
        }
        Ok(())
    }

    pub(super) fn override_events(&self, events: &mut [ParameterEvent]) {
        for event in events {
            if let Some(Want::Hold(value)) = self.wants.get(&event.id) {
                event.value = *value;
            }
        }
    }
}

/// A plug-in may refuse one value. Only a broken worker ends processing.
fn accepted<T>(reply: Result<T, PluginError>) -> Result<Option<T>, PluginError> {
    match reply {
        Ok(value) => Ok(Some(value)),
        Err(PluginError::InvalidRequest(_) | PluginError::Rejected(_)) => Ok(None),
        Err(error) => Err(error),
    }
}
