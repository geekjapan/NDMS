// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::Duration,
};

use ndms_plugins::{ApprovedBinary, OpenCancellation, PluginDescriptor, PluginError, PluginId};

use super::worker;
use crate::settings::plugin_scan::{Roots, Store};

const MAX_WORKERS: usize = 4;
/// For one binary, as OutOfProcessScanner.h:19. A VST2 shell creates every plug-in it lists.
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const SOLO_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone)]
pub(super) struct Job {
    pub approval: ApprovedBinary,
    pub from_settings: bool,
    pub classes: Classes,
}

#[derive(Clone)]
pub(super) enum Classes {
    Refresh(Vec<PluginId>),
    Retry(Option<PluginId>),
}

pub(super) enum Outcome {
    Found(Vec<PluginDescriptor>),
    OutOfScope,
    Expired,
    Timeout,
    NoAnswer,
    Unavailable,
    Failed,
}

pub(super) enum Event {
    Completed(Job, Outcome),
    Finished { cancelled: bool, log_failed: bool },
}

#[derive(Default)]
pub(super) struct Counts {
    pub total: usize,
    pub done: usize,
    pub refreshed: usize,
    pub removed: usize,
    pub failed: usize,
    pub timed_out: usize,
}

impl Counts {
    pub(super) fn record(&mut self, outcome: &Outcome) {
        self.done += 1;
        match outcome {
            Outcome::Found(_) => self.refreshed += 1,
            Outcome::OutOfScope | Outcome::Expired => self.removed += 1,
            Outcome::Timeout => self.timed_out += 1,
            Outcome::NoAnswer | Outcome::Unavailable | Outcome::Failed => self.failed += 1,
        }
    }
}

#[derive(Default)]
struct Control {
    cancelled: AtomicBool,
    active: Mutex<[Option<Arc<OpenCancellation>>; MAX_WORKERS]>,
}

impl Control {
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn cancel(&self) {
        let active = self.active.lock().unwrap();
        self.cancelled.store(true, Ordering::Release);
        for cancellation in active.iter().flatten() {
            cancellation.cancel();
        }
    }

    fn run<T>(&self, slot: usize, scan: impl FnOnce(&OpenCancellation) -> T) -> Option<T> {
        let cancellation = {
            let mut active = self.active.lock().unwrap();
            if self.cancelled() {
                return None;
            }
            let handle = Arc::new(OpenCancellation::default());
            active[slot] = Some(Arc::clone(&handle));
            handle
        };
        let result = scan(&cancellation);
        self.active.lock().unwrap()[slot] = None;
        (!self.cancelled()).then_some(result)
    }
}

pub(super) struct Scan {
    pub events: Receiver<Event>,
    pub counts: Counts,
    control: Arc<Control>,
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Scan {
    pub(super) fn start(
        jobs: Vec<Job>,
        roots: Roots,
        log_dir: Option<PathBuf>,
        store: Arc<Store>,
    ) -> io::Result<Self> {
        Self::start_with(jobs, roots, log_dir, store, || worker("ndms-plugin-scan"))
    }

    pub(super) fn start_with(
        jobs: Vec<Job>,
        roots: Roots,
        log_dir: Option<PathBuf>,
        store: Arc<Store>,
        scanner: impl FnOnce() -> Result<PathBuf, String> + Send + 'static,
    ) -> io::Result<Self> {
        let total = jobs.len();
        let (tx, events) = mpsc::channel();
        let control = Arc::new(Control::default());
        let running = Arc::clone(&control);
        thread::Builder::new()
            .name("ndms-plugin-inventory".into())
            .spawn(move || {
                let roots = roots.resolve();
                let scanner = scanner();
                let counts = Mutex::new(Counts {
                    total,
                    ..Counts::default()
                });
                let counts_for_log = &counts;
                let run = |job: &Job, cancellation: &OpenCancellation, timeout: Duration| {
                    let approval = &job.approval;
                    if job.from_settings && approval.unit().is_none() {
                        match roots.contains(approval.format(), approval.source_path()) {
                            Some(true) => {}
                            Some(false) => return Outcome::OutOfScope,
                            None => return Outcome::Unavailable,
                        }
                    }
                    let result = scanner.as_ref().map_or_else(
                        |_| Err(PluginError::InvalidRequest("scanner unavailable")),
                        |path| {
                            ndms_plugins::scan_binary_cancellable(
                                path,
                                approval,
                                timeout,
                                cancellation,
                            )
                        },
                    );
                    match result {
                        Ok(descriptors) if descriptors.is_empty() => Outcome::Failed,
                        Ok(descriptors) => Outcome::Found(descriptors),
                        Err(_) if running.cancelled() => Outcome::Failed,
                        Err(_) if approval.validate_for_launch().is_err() => Outcome::Expired,
                        Err(_) if removed(&scanner, approval, timeout) => Outcome::Expired,
                        Err(PluginError::Io(_) | PluginError::InvalidRequest(_)) => {
                            Outcome::Unavailable
                        }
                        Err(PluginError::Timeout) => Outcome::Timeout,
                        Err(PluginError::WorkerExit(_) | PluginError::Protocol(_)) => {
                            Outcome::NoAnswer
                        }
                        Err(_) => Outcome::Failed,
                    }
                };
                let report = |job: &Job, mut outcome: Outcome| {
                    match &mut outcome {
                        Outcome::Found(items) => {
                            // The catalog describes the binary. Only return the requested class
                            // to the project that originally approved a specific device.
                            store.record(&job.approval, job.from_settings, Some(items));
                            if let Classes::Retry(Some(expected)) = job.classes {
                                items.retain(|item| item.id == expected);
                                if items.is_empty() {
                                    outcome = Outcome::Failed;
                                }
                            }
                        }
                        Outcome::Timeout | Outcome::NoAnswer | Outcome::Failed => {
                            store.record(&job.approval, job.from_settings, None)
                        }
                        Outcome::OutOfScope | Outcome::Expired | Outcome::Unavailable => {}
                    }
                    counts_for_log.lock().unwrap().record(&outcome);
                    let _ = tx.send(Event::Completed(job.clone(), outcome));
                };
                let workers = thread::available_parallelism()
                    .map_or(1, |threads| threads.get() / 2)
                    .clamp(1, MAX_WORKERS);
                let retries = run_jobs(&jobs, workers, &running, &run, report);
                let cancelled = running.cancelled();
                let counts = counts.into_inner().unwrap();
                let log_failed = log_dir
                    .is_some_and(|dir| write_log(&dir, &counts, retries, cancelled).is_err());
                let _ = tx.send(Event::Finished {
                    cancelled,
                    log_failed,
                });
            })?;
        Ok(Self {
            events,
            counts: Counts {
                total,
                ..Counts::default()
            },
            control,
        })
    }

    pub(super) fn cancelling(&self) -> bool {
        self.control.cancelled()
    }

    pub(super) fn cancel(&self) {
        self.control.cancel();
    }
}

/// True when macOS no longer lists the approved Audio Unit in the version that the user saw.
fn removed(scanner: &Result<PathBuf, String>, approval: &ApprovedBinary, wait: Duration) -> bool {
    let (Ok(scanner), Some(approved)) = (scanner, approval.unit()) else {
        return false;
    };
    ndms_plugins::registered_units(scanner, wait)
        .is_ok_and(|units| !units.iter().any(|unit| unit == approved))
}

fn run_jobs(
    jobs: &[Job],
    workers: usize,
    control: &Control,
    scan: &(impl Fn(&Job, &OpenCancellation, Duration) -> Outcome + Sync),
    report: impl Fn(&Job, Outcome) + Sync,
) -> usize {
    let next = AtomicUsize::new(0);
    let retries = Mutex::new(Vec::new());
    let timeout = if jobs.len() == 1 {
        SOLO_TIMEOUT
    } else {
        PROBE_TIMEOUT
    };
    let work = |slot| {
        while !control.cancelled() {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(job) = jobs.get(index) else { break };
            let Some(outcome) = control.run(slot, |cancel| scan(job, cancel, timeout)) else {
                break;
            };
            if matches!(outcome, Outcome::Timeout | Outcome::NoAnswer) && jobs.len() > 1 {
                retries.lock().unwrap().push(index);
            } else {
                report(job, outcome);
            }
        }
    };
    thread::scope(|scope| {
        for slot in 1..workers.min(jobs.len()) {
            let work = &work;
            let _ = thread::Builder::new().spawn_scoped(scope, move || work(slot));
        }
        work(0);
    });
    let mut attempted = 0;
    for index in retries.into_inner().unwrap() {
        let job = &jobs[index];
        let Some(outcome) = control.run(0, |cancel| scan(job, cancel, SOLO_TIMEOUT)) else {
            break;
        };
        attempted += 1;
        report(job, outcome);
    }
    attempted
}

pub(super) fn write_log(
    dir: &Path,
    counts: &Counts,
    retries: usize,
    cancelled: bool,
) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut log = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(
        log,
        "approved_scan total={} completed={} refreshed={} removed={} failed={} timed_out={} retried={} cancelled={}",
        counts.total,
        counts.done,
        counts.refreshed,
        counts.removed,
        counts.failed,
        counts.timed_out,
        retries,
        cancelled
    )?;
    log.persist(dir.join("plugin-scan.log"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Condvar;

    use ndms_plugins::{BinaryFormat, StagedBinary};

    use super::*;

    fn fixture(root: &Path) -> ApprovedBinary {
        let path = root.join(if cfg!(windows) {
            "Synthetic.dll"
        } else {
            "Synthetic.so"
        });
        fs::write(&path, b"synthetic bytes, never executable").unwrap();
        StagedBinary::stage(BinaryFormat::Vst2, &path)
            .unwrap()
            .approve()
    }

    #[test]
    fn plugin_scan_completes_distinct_jobs_with_four_workers_and_retries_timeout_alone() {
        let scratch = tempfile::tempdir().unwrap();
        let approval = fixture(scratch.path());
        let jobs: Vec<_> = (0..6)
            .map(|index| Job {
                approval: approval.clone(),
                from_settings: false,
                classes: Classes::Retry(Some(PluginId::Vst2(index))),
            })
            .collect();
        let calls = Mutex::new([0usize; 6]);
        let initial_wave = (Mutex::new(0), Condvar::new());
        let active = AtomicUsize::new(0);
        let completed = AtomicUsize::new(0);
        let retries = run_jobs(
            &jobs,
            4,
            &Control::default(),
            &|job, _, timeout| {
                let Classes::Retry(Some(PluginId::Vst2(index))) = job.classes else {
                    panic!("wrong fixture")
                };
                let index = index as usize;
                let attempt = {
                    let mut calls = calls.lock().unwrap();
                    calls[index] += 1;
                    calls[index]
                };
                let parallel = active.fetch_add(1, Ordering::SeqCst) + 1;
                assert!(parallel <= 4);
                if index < 4 && attempt == 1 {
                    let (arrivals, ready) = &initial_wave;
                    let mut arrivals = arrivals.lock().unwrap();
                    *arrivals += 1;
                    ready.notify_all();
                    let (arrivals, _) = ready
                        .wait_timeout_while(arrivals, Duration::from_secs(3), |count| *count < 4)
                        .unwrap();
                    assert_eq!(*arrivals, 4, "four scans must overlap");
                }
                assert_eq!(
                    timeout,
                    Duration::from_secs(if attempt == 2 { 120 } else { 30 })
                );
                if attempt == 2 {
                    assert_eq!(parallel, 1, "the timeout retry must run alone");
                }
                active.fetch_sub(1, Ordering::SeqCst);
                match (index, attempt) {
                    (0, 1) => Outcome::Timeout,
                    (1, 1) => Outcome::NoAnswer,
                    _ => Outcome::Found(Vec::new()),
                }
            },
            |_, outcome| {
                assert!(matches!(outcome, Outcome::Found(_)));
                completed.fetch_add(1, Ordering::Relaxed);
            },
        );
        assert_eq!(retries, 2);
        assert_eq!(calls.into_inner().unwrap(), [2, 2, 1, 1, 1, 1]);
        assert_eq!(completed.into_inner(), 6);
    }

    #[test]
    fn plugin_scan_cancellation_stops_queuing_and_discards_interrupted_result() {
        let scratch = tempfile::tempdir().unwrap();
        let approval = fixture(scratch.path());
        let jobs = vec![
            Job {
                approval,
                from_settings: false,
                classes: Classes::Retry(None)
            };
            8
        ];
        let control = Control::default();
        let ran = AtomicUsize::new(0);
        let retries = run_jobs(
            &jobs,
            1,
            &control,
            &|_, _, _| {
                ran.fetch_add(1, Ordering::Relaxed);
                control.cancel();
                Outcome::Timeout
            },
            |_, _| panic!("interrupted scan produced a result"),
        );
        assert_eq!(ran.load(Ordering::Relaxed), 1);
        assert_eq!(retries, 0);
    }

    #[test]
    fn f1676_missing_worker_does_not_mark_the_binary_as_broken() {
        let root = tempfile::tempdir().unwrap();
        let scanner = root.path().join("unavailable");
        let scan = Scan::start_with(
            vec![Job {
                approval: fixture(root.path()),
                from_settings: false,
                classes: Classes::Retry(None),
            }],
            Roots::default(),
            None,
            Arc::new(Store::new(Some(root.path()))),
            move || Ok(scanner),
        )
        .unwrap();
        let Event::Completed(_, outcome) =
            scan.events.recv_timeout(Duration::from_secs(3)).unwrap()
        else {
            panic!("missing job result");
        };
        let mut counts = Counts::default();
        counts.record(&outcome);
        assert_eq!(counts.failed, 1);
        assert!(!root.path().join("plugin-catalog-v1").exists());
    }

    #[test]
    fn plugin_scan_expires_missing_receipt_and_saves_only_counts() {
        let scratch = tempfile::tempdir().unwrap();
        let approval = fixture(scratch.path());
        fs::remove_file(approval.source_path()).unwrap();
        let job = Job {
            approval,
            from_settings: false,
            classes: Classes::Retry(Some(PluginId::Vst2(10))),
        };
        let log_dir = scratch.path().join("logs");
        let scan = Scan::start_with(
            vec![job],
            Roots::default(),
            Some(log_dir.clone()),
            Arc::default(),
            || Err("sensitive worker diagnostic".into()),
        )
        .unwrap();
        assert!(matches!(
            scan.events.recv_timeout(Duration::from_secs(3)).unwrap(),
            Event::Completed(_, Outcome::Expired)
        ));
        assert!(matches!(
            scan.events.recv_timeout(Duration::from_secs(3)).unwrap(),
            Event::Finished {
                cancelled: false,
                log_failed: false
            }
        ));
        assert_eq!(
            fs::read_to_string(log_dir.join("plugin-scan.log")).unwrap(),
            "approved_scan total=1 completed=1 refreshed=0 removed=1 failed=0 timed_out=0 retried=0 cancelled=false\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn plugin_scan_cancel_interrupts_a_running_isolated_worker() {
        use std::{os::unix::fs::PermissionsExt, time::Instant};

        let scratch = tempfile::tempdir().unwrap();
        let scanner = scratch.path().join("synthetic-scanner");
        let started = scanner.with_extension("started");
        fs::write(&scanner, b"#!/bin/sh\n/bin/dd bs=1 count=1 of=/dev/null 2>/dev/null || exit 2\n: > \"$0.started\"\nexec /bin/sleep 30\n").unwrap();
        fs::set_permissions(&scanner, fs::Permissions::from_mode(0o700)).unwrap();
        let scan = Scan::start_with(
            vec![Job {
                approval: fixture(scratch.path()),
                from_settings: false,
                classes: Classes::Retry(Some(PluginId::Vst2(7))),
            }],
            Roots::default(),
            None,
            Arc::default(),
            move || Ok(scanner),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !started.exists() {
            assert!(
                Instant::now() < deadline,
                "synthetic worker did not receive a request"
            );
            thread::sleep(Duration::from_millis(5));
        }
        scan.cancel();
        assert!(matches!(
            scan.events.recv_timeout(Duration::from_secs(3)).unwrap(),
            Event::Finished {
                cancelled: true,
                log_failed: false
            }
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a sibling scanner and the self-built VST2 fixture"]
    fn f1676_completed_job_is_durable_while_another_worker_is_blocked() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = tempfile::tempdir().unwrap();
        let scanner = root.path().join("scanner");
        symlink(
            worker("ndms-plugin-scan").unwrap(),
            scanner.with_extension("real"),
        )
        .unwrap();
        fs::write(
            &scanner,
            br#"#!/bin/sh
if /bin/mkdir "$0.once" 2>/dev/null; then exec "$0.real" "$@"; fi
: > "$0.blocked"
exec /bin/sleep 30
"#,
        )
        .unwrap();
        fs::set_permissions(&scanner, fs::Permissions::from_mode(0o700)).unwrap();
        let jobs = two_fixtures(root.path());
        let scan = Scan::start_with(
            jobs,
            Roots::default(),
            None,
            Arc::new(Store::new(Some(root.path()))),
            move || Ok(scanner),
        )
        .unwrap();
        let Event::Completed(job, Outcome::Found(plugins)) =
            scan.events.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("first scan did not return a plug-in");
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !root.path().join("scanner.blocked").exists() {
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        let records = || {
            fs::read_dir(root.path().join("plugin-catalog-v1"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect::<Vec<_>>()
        };
        let paths = records();
        assert_eq!(paths.len(), 1);
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&paths[0]).unwrap()).unwrap();
        assert_eq!(
            saved["source"],
            job.approval.source_path().to_str().unwrap()
        );
        assert_eq!(saved["plugins"][0]["id"], plugins[0].id.to_string());
        assert_eq!(saved["failed"], false);
        assert!(scan.events.try_recv().is_err());
        scan.cancel();
        assert!(matches!(
            scan.events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Finished {
                cancelled: true,
                ..
            }
        ));
        assert_eq!(records(), paths);
    }
    #[cfg(target_os = "linux")]
    fn two_fixtures(root: &Path) -> Vec<Job> {
        ["one.so", "two.so"]
            .into_iter()
            .map(|name| {
                let path = root.join(name);
                fs::copy(std::env::var_os("NDMS_TEST_VST2_FIXTURE").unwrap(), &path).unwrap();
                Job {
                    approval: StagedBinary::stage(BinaryFormat::Vst2, &path)
                        .unwrap()
                        .approve(),
                    from_settings: false,
                    classes: Classes::Retry(None),
                }
            })
            .collect()
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a sibling scanner and the self-built VST2 fixture"]
    fn f1676_no_reply_retries_alone_and_records_only_the_final_results() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let scanner = root.path().join("probe");
        symlink(
            worker("ndms-plugin-scan").unwrap(),
            scanner.with_extension("real"),
        )
        .unwrap();
        fs::write(
            &scanner,
            br#"#!/bin/sh
if /bin/mkdir "$0.first" 2>/dev/null; then exit 17; fi
exec "$0.real" "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(&scanner, fs::Permissions::from_mode(0o700)).unwrap();
        let logs = root.path().join("logs");
        let scan = Scan::start_with(
            two_fixtures(root.path()),
            Roots::default(),
            Some(logs.clone()),
            Arc::new(Store::new(Some(root.path()))),
            move || Ok(scanner),
        )
        .unwrap();
        for _ in 0..2 {
            assert!(matches!(
                scan.events.recv_timeout(Duration::from_secs(5)).unwrap(),
                Event::Completed(_, Outcome::Found(_))
            ));
        }
        assert!(matches!(
            scan.events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Finished {
                cancelled: false,
                log_failed: false
            }
        ));
        assert_eq!(
            fs::read_to_string(logs.join("plugin-scan.log")).unwrap(),
            "approved_scan total=2 completed=2 refreshed=2 removed=0 failed=0 timed_out=0 retried=1 cancelled=false\n"
        );
    }
}
