// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    future::pending,
    io,
    sync::{
        Mutex,
        mpsc::{self, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use tokio::{sync::watch, time::Instant as AsyncInstant};

use crate::{ApprovedBinding, local_interfaces};

const CHECK_INTERVAL: Duration = Duration::from_secs(1);
const LEASE_DURATION: Duration = Duration::from_secs(3);
static INTERFACE_PROBE: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy)]
struct Lease {
    expires: Instant,
    verified: bool,
}

#[derive(Clone)]
pub(super) struct LeaseReader(watch::Receiver<Option<Lease>>);

impl LeaseReader {
    pub(super) fn valid(&self) -> bool {
        self.0
            .borrow()
            .is_some_and(|lease| lease.verified && Instant::now() < lease.expires)
    }
}

pub(super) struct AddressWatch {
    reader: LeaseReader,
    _cancel: Sender<()>,
}

impl AddressWatch {
    pub(super) fn start(approved: ApprovedBinding) -> io::Result<Self> {
        Self::spawn(move || {
            // A stalled OS read must not leave another blocked probe behind on each restart.
            let Ok(_probe) = INTERFACE_PROBE.try_lock() else {
                return false;
            };
            local_interfaces().is_ok_and(|snapshot| approved.matches(&snapshot))
        })
    }

    fn spawn(read: impl Fn() -> bool + Send + 'static) -> io::Result<Self> {
        let (report, reader) = watch::channel(Some(Lease {
            expires: Instant::now() + LEASE_DURATION,
            verified: false,
        }));
        let (cancel, stop) = mpsc::channel();
        thread::Builder::new()
            .name("ndms-remote-addresses".into())
            .spawn(move || {
                loop {
                    let verified = read();
                    let mut renewed = false;
                    report.send_modify(|current| {
                        let now = Instant::now();
                        renewed = verified && current.is_some_and(|lease| now < lease.expires);
                        *current = renewed.then_some(Lease {
                            expires: now + LEASE_DURATION,
                            verified: true,
                        });
                    });
                    if !renewed
                        || !matches!(
                            stop.recv_timeout(CHECK_INTERVAL),
                            Err(RecvTimeoutError::Timeout)
                        )
                    {
                        break;
                    }
                }
            })?;
        Ok(Self {
            reader: LeaseReader(reader),
            _cancel: cancel,
        })
    }

    pub(super) fn reader(&self) -> LeaseReader {
        self.reader.clone()
    }
}

pub(super) async fn expired(watcher: Option<&AddressWatch>) {
    let Some(watcher) = watcher else {
        pending::<()>().await;
        return;
    };
    let mut lease = watcher.reader().0;
    loop {
        let Some(current) = *lease.borrow_and_update() else {
            return;
        };
        tokio::select! {
            biased;
            changed = lease.changed() => if changed.is_err() { return; },
            _ = tokio::time::sleep_until(AsyncInstant::from_std(current.expires)) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{future::pending, sync::atomic::AtomicBool};

    use crate::{RemoteHub, network::run_listener};

    use super::*;

    #[test]
    fn listener_revokes_without_host_ticks_when_the_snapshot_is_lost_or_stale() {
        for lost in [true, false] {
            let hub = RemoteHub::new();
            hub.pairing_code().unwrap();
            let (reports, reader) = watch::channel(Some(Lease {
                expires: if lost {
                    Instant::now() + LEASE_DURATION
                } else {
                    Instant::now()
                },
                verified: true,
            }));
            let (cancel, _) = mpsc::channel();
            let watch = AddressWatch {
                reader: LeaseReader(reader),
                _cancel: cancel,
            };
            let gate = watch.reader();
            let (shutdown, exit) = watch::channel(false);
            let interrupted = AtomicBool::new(false);
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap();

            runtime.block_on(async {
                if lost {
                    assert!(gate.valid());
                    reports.send_replace(None);
                } else {
                    assert!(!gate.valid());
                }
                tokio::time::timeout(
                    Duration::from_secs(1),
                    run_listener(
                        pending::<()>(),
                        exit,
                        Some(watch),
                        shutdown.clone(),
                        &hub.core,
                        &interrupted,
                    ),
                )
                .await
                .unwrap();
            });
            assert!(*shutdown.borrow());
            assert!(!gate.valid());
            assert!(interrupted.load(std::sync::atomic::Ordering::Acquire));
            assert!(hub.active_pairing_code().is_none());
        }
    }
}
