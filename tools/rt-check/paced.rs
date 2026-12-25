// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::c_int;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::PathBuf;

#[path = "policy.rs"]
mod policy;

pub const RATE: u32 = 48_000;
pub const BLOCK: usize = 128;
pub const SAMPLES: usize = BLOCK * 2;
const CYCLE_BLOCKS: usize = 8192 / BLOCK;
const TOLERANCE: f32 = 1e-6;
const NANOS: u128 = 1_000_000_000;

#[repr(C)]
struct Timebase {
    numerator: u32,
    denominator: u32,
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut Timebase) -> c_int;
    fn mach_wait_until(ticks: u64) -> c_int;
}

pub struct Args {
    pub input: PathBuf,
    pub reference: PathBuf,
    pub rows: PathBuf,
    pub seconds: u64,
    policy_receipt: Option<PathBuf>,
}

impl Args {
    pub fn read() -> Self {
        let mut args = std::env::args_os().skip(1);
        let input = args.next().expect("synthetic input").into();
        let reference = args.next().expect("reference PCM").into();
        let rows = args.next().expect("timing CSV").into();
        let seconds = args
            .next()
            .expect("duration in seconds")
            .to_str()
            .expect("UTF-8 duration")
            .parse()
            .expect("integer duration");
        let policy_receipt = args.next().map(|flag| {
            assert_eq!(flag, "--mach-time-constraint");
            args.next().expect("policy receipt path").into()
        });
        assert!(seconds > 0 && seconds <= 600 && args.next().is_none());
        Self {
            input,
            reference,
            rows,
            seconds,
            policy_receipt,
        }
    }
}

pub trait SoftwareCallback {
    fn rewind(&mut self) -> i32;
    fn process(&mut self, output: &mut [f32; SAMPLES]) -> i32;
}

#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct ProbeCounts {
    pub waits: u64,
    pub file_operations: u64,
}

pub struct Probe {
    pub enter: unsafe extern "C" fn(),
    pub leave: unsafe extern "C" fn(*mut ProbeCounts),
}

impl Probe {
    pub fn measure(&self, run: impl FnOnce()) -> ProbeCounts {
        let mut counts = ProbeCounts::default();
        // SAFETY: Both symbols have this ABI and counts is writable for the duration.
        unsafe { (self.enter)() };
        run();
        unsafe { (self.leave)(&mut counts) };
        counts
    }
}

struct Clock(Timebase);

impl Clock {
    fn new() -> Self {
        let mut timebase = Timebase {
            numerator: 0,
            denominator: 0,
        };
        // SAFETY: mach_timebase_info takes a writable two-word mach_timebase_info_data_t.
        assert_eq!(unsafe { mach_timebase_info(&mut timebase) }, 0);
        assert!(timebase.numerator != 0 && timebase.denominator != 0);
        Self(timebase)
    }

    fn read(&self) -> u64 {
        // SAFETY: No arguments or thread restrictions.
        unsafe { mach_absolute_time() }
    }

    fn deadline(&self, start: u64, block: usize) -> u64 {
        let elapsed = block as u128 * BLOCK as u128 * NANOS / u128::from(RATE);
        start + self.ticks(elapsed)
    }

    fn ns(&self, ticks: u64) -> u128 {
        u128::from(ticks) * u128::from(self.0.numerator) / u128::from(self.0.denominator)
    }

    fn ticks(&self, nanos: u128) -> u64 {
        (nanos * u128::from(self.0.denominator) / u128::from(self.0.numerator))
            .try_into()
            .expect("duration fits the monotonic clock")
    }
}

struct Row {
    ready_late: u64,
    wake_late: u64,
    process: u64,
    finished_late: u64,
    started_after_deadline: bool,
    ready_after_deadline: bool,
    rewind: u64,
    status: i32,
    waits: u64,
    file_operations: u64,
}

fn verify(output: &[f32; SAMPLES], expected: &[f32], block: usize, report: bool) -> (u64, f32) {
    let mut mismatches = 0;
    let mut max_delta: f32 = 0.0;
    for (index, (&sample, &reference)) in output.iter().zip(expected).enumerate() {
        let delta = (sample - reference).abs();
        if !sample.is_finite() || delta > TOLERANCE {
            if report && mismatches == 0 {
                eprintln!(
                    "PCM mismatch block={block} sample={index} expected={reference} actual={sample}"
                );
            }
            mismatches += 1;
        }
        if sample.is_finite() {
            max_delta = max_delta.max(delta);
        }
    }
    (mismatches, max_delta)
}

pub fn run(args: &Args, mut callback: impl SoftwareCallback, probe: Option<&Probe>) {
    let pcm = fs::read(&args.reference).expect("read captured reference PCM");
    assert_eq!(pcm.len(), CYCLE_BLOCKS * SAMPLES * 4);
    let expected: Vec<f32> = pcm
        .chunks_exact(4)
        .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
        .collect();
    assert!(expected.iter().all(|sample| sample.is_finite()));
    assert_eq!(expected.iter().filter(|sample| **sample != 0.0).count(), 2);

    let mut output = [f32::NAN; SAMPLES];
    assert_eq!(callback.rewind(), 0);
    for (block, reference) in expected.chunks_exact(SAMPLES).enumerate() {
        assert_eq!(callback.process(&mut output), 0);
        assert_eq!(
            verify(&output, reference, block, true).0,
            0,
            "warmup PCM differs"
        );
    }

    let blocks = ((u128::from(args.seconds) * u128::from(RATE)) / BLOCK as u128) as usize;
    let mut rows = Vec::with_capacity(blocks);
    let clock = Clock::new();
    let mut pcm_mismatches = 0;
    let mut max_delta: f32 = 0.0;
    let mut rewind_errors = 0;
    let mut wait_errors = 0;
    let mut impulses = 0;

    let policy = args.policy_receipt.as_ref().map(|receipt| {
        policy::Realtime::enter(&clock).unwrap_or_else(|error| {
            let body = "{\"mode\":\"mach-time-constraint\",\"failed_stage\":\"activate\"}\n";
            let _ = fs::write(receipt, body);
            panic!("activate Mach time-constraint policy: {error}");
        })
    });
    let anchor = clock.read() + clock.ticks(250_000_000);
    let use_policy = policy.is_some();
    let mut expired_slot = false;

    for block in 0..blocks {
        let cycle_block = block % CYCLE_BLOCKS;
        let mut rewind = 0;
        if cycle_block == 0 {
            let before = clock.read();
            rewind_errors += usize::from(callback.rewind() != 0);
            rewind = clock.read() - before;
        }
        output.fill(f32::NAN);
        let slot = clock.deadline(anchor, block);
        let deadline = clock.deadline(anchor, block + 1);
        let ready = clock.read();
        if use_policy && ready >= deadline {
            // Avoid running several expired callbacks back-to-back at real-time priority.
            expired_slot = true;
            break;
        }
        // SAFETY: The deadline is in mach_absolute_time units. Past times return promptly.
        wait_errors += usize::from(unsafe { mach_wait_until(slot) } != 0);

        let mut started = 0;
        let mut finished = 0;
        let mut status = 0;
        let mut render = || {
            started = clock.read();
            status = callback.process(&mut output);
            finished = clock.read();
        };
        let counts = if let Some(probe) = probe {
            probe.measure(render)
        } else {
            render();
            ProbeCounts::default()
        };

        let target = &expected[cycle_block * SAMPLES..][..SAMPLES];
        let (mismatches, delta) =
            verify(&output, target, block, !use_policy && pcm_mismatches == 0);
        impulses += output
            .iter()
            .filter(|sample| sample.is_finite() && **sample != 0.0)
            .count();
        pcm_mismatches += mismatches;
        max_delta = max_delta.max(delta);
        rows.push(Row {
            ready_late: ready.saturating_sub(slot),
            wake_late: started.saturating_sub(slot),
            process: finished - started,
            finished_late: finished.saturating_sub(deadline),
            started_after_deadline: started >= deadline,
            ready_after_deadline: ready >= deadline,
            rewind,
            status,
            waits: counts.waits,
            file_operations: counts.file_operations,
        });
    }

    let policy_unchanged = match (policy, &args.policy_receipt) {
        (Some(policy), Some(receipt)) => policy
            .finish(&clock, receipt)
            .expect("record and restore Mach time-constraint policy"),
        _ => true,
    };
    let mut file = BufWriter::new(File::create(&args.rows).expect("create timing CSV"));
    writeln!(
        file,
        "block,ready_late_ns,wake_late_ns,process_ns,finished_late_ns,started_after_deadline,ready_after_deadline,rewind_ns,status,probe_waits,probe_file_ops"
    )
    .unwrap();
    for (index, row) in rows.iter().enumerate() {
        writeln!(
            file,
            "{index},{},{},{},{},{},{},{},{},{},{}",
            clock.ns(row.ready_late),
            clock.ns(row.wake_late),
            clock.ns(row.process),
            clock.ns(row.finished_late),
            u8::from(row.started_after_deadline),
            u8::from(row.ready_after_deadline),
            clock.ns(row.rewind),
            row.status,
            row.waits,
            row.file_operations,
        )
        .unwrap();
    }
    file.flush().unwrap();
    assert!(
        policy_unchanged,
        "Mach time-constraint policy changed during measurement"
    );
    assert!(
        !expired_slot,
        "real-time callback harness was already one full slot late after {} blocks",
        rows.len()
    );
    println!(
        "{{\"blocks\":{blocks},\"pcm_samples\":{},\"impulses\":{impulses},\"pcm_mismatches\":{pcm_mismatches},\"pcm_max_abs_delta\":{max_delta},\"rewind_errors\":{rewind_errors},\"scheduler_wait_errors\":{wait_errors},\"probe_enabled\":{}}}",
        blocks * SAMPLES,
        probe.is_some()
    );
}
