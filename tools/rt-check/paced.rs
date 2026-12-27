// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::{c_char, c_void};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};

#[path = "p18_cases.rs"]
pub mod p18_cases;
#[path = "policy.rs"]
mod policy;
use policy::Clock;

pub const RATE: u32 = 48_000;
pub const BLOCK: usize = 128;
pub const SAMPLES: usize = BLOCK * 2;
pub const FRAMES: usize = 8192;
pub const P18_BEATS: usize = 14;
#[allow(dead_code)] // Original ABI sets the clip arrangement length explicitly.
pub const P18_LOOP_DURATION_BEATS: usize = 1216;
const CYCLE_BLOCKS: usize = FRAMES / BLOCK;
const TOLERANCE: f32 = 1e-6;
const BLOCK_BYTES: usize = SAMPLES * size_of::<f32>();

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Case {
    P09,
    P11,
    P12,
    P13,
    P17,
    P18,
    P18Builtin(u32),
    P25,
}

impl Case {
    pub fn p18_settings(self) -> p18_cases::Settings {
        let Self::P18Builtin(kind) = self else {
            unreachable!()
        };
        p18_cases::CASES
            .iter()
            .find(|entry| entry.0 == kind)
            .unwrap()
            .2
    }

    fn cycle_blocks(self) -> usize {
        match self {
            Self::P18Builtin(_) => P18_BEATS * RATE as usize / 2 / BLOCK,
            _ => CYCLE_BLOCKS,
        }
    }

    fn ordered(self) -> bool {
        matches!(self, Self::P17 | Self::P18Builtin(_))
    }
}

pub struct Args {
    pub case: Case,
    #[allow(dead_code)]
    pub variant: String,
    pub input: PathBuf,
    pub reference: PathBuf,
    pub rows: PathBuf,
    pub seconds: u64,
    policy_receipt: Option<PathBuf>,
    pub capture: Option<PathBuf>,
    capture_sequence: Option<PathBuf>,
    sequence_reference: Option<PathBuf>,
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
        let mut policy_receipt = None;
        let mut capture = None;
        let mut capture_sequence = None;
        let mut sequence_reference = None;
        let mut case = Case::P09;
        let mut variant = String::new();
        while let Some(flag) = args.next() {
            let value = args.next().expect("option value");
            match flag.to_str().expect("UTF-8 option") {
                "--mach-time-constraint" => policy_receipt = Some(value.into()),
                "--capture-pcm" => capture = Some(value.into()),
                "--capture-sequence" => capture_sequence = Some(value.into()),
                "--sequence-reference" => sequence_reference = Some(value.into()),
                "--variant" => variant = value.into_string().expect("UTF-8 variant"),
                "--case" => {
                    case = match value.to_str().unwrap() {
                        "p09" => Case::P09,
                        "p11" => Case::P11,
                        "p12" => Case::P12,
                        "p13" => Case::P13,
                        name if name.starts_with("p17-") => Case::P17,
                        "p18-utility" => Case::P18,
                        "p25" => Case::P25,
                        name if name.starts_with("p18-") => {
                            let suffix = &name[4..];
                            let kind: u32 = suffix.parse().expect("P18 effect number");
                            assert_eq!(suffix, format!("{kind:02}"));
                            assert!(p18_cases::CASES.iter().any(|entry| entry.0 == kind));
                            assert_ne!(kind, 4, "use p18-utility");
                            Case::P18Builtin(kind)
                        }
                        _ => panic!("unknown benchmark case"),
                    }
                }
                _ => panic!("unknown option {flag:?}"),
            }
        }
        assert!(seconds > 0 && seconds <= 600);
        assert!(
            usize::from(capture.is_some())
                + usize::from(capture_sequence.is_some())
                + usize::from(sequence_reference.is_some())
                <= 1
        );
        assert_eq!(
            capture_sequence.is_some() || sequence_reference.is_some(),
            case.ordered() && capture.is_none(),
            "stateful timed cases require an ordered reference PCM sequence"
        );
        assert!(capture_sequence.is_none() || policy_receipt.is_none());
        assert!(
            variant.is_empty()
                || (capture.is_some()
                    && match case {
                        Case::P13 => matches!(variant.as_str(), "bypass" | "fewer"),
                        Case::P12 | Case::P17 => variant == "fewer",
                        Case::P18 | Case::P18Builtin(_) | Case::P25 => variant == "bypass",
                        _ => false,
                    })
        );
        Self {
            case,
            variant,
            input,
            reference,
            rows,
            seconds,
            policy_receipt,
            capture,
            capture_sequence,
            sequence_reference,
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
    pub allocations: u64,
    pub frees: u64,
}

pub struct Probe {
    pub enter: unsafe extern "C" fn(),
    pub leave: unsafe extern "C" fn(*mut ProbeCounts),
}

impl Probe {
    pub fn extended(reference: &Path) -> Option<Self> {
        std::env::var_os("NDMS_RT_PROBE")?;
        let symbol = |name: &std::ffi::CStr| {
            // SAFETY: Darwin RTLD_DEFAULT is -2 and name is NUL-terminated.
            let address = unsafe { dlsym(-2_isize as *mut c_void, name.as_ptr()) };
            assert!(!address.is_null(), "missing probe symbol {name:?}");
            address
        };
        // SAFETY: The per-process dylib exports these signatures.
        let probe = unsafe {
            Self {
                enter: std::mem::transmute::<_, unsafe extern "C" fn()>(symbol(
                    c"ndms_rt_probe_enter",
                )),
                leave: std::mem::transmute::<_, unsafe extern "C" fn(*mut ProbeCounts)>(symbol(
                    c"ndms_rt_probe_leave",
                )),
            }
        };
        let clock = Clock::new();
        let layout = std::alloc::Layout::new::<[u8; 64]>();
        let check = probe.measure(|| {
            File::open(reference)
                .unwrap()
                .read_exact(&mut [0; 1])
                .unwrap();
            std::thread::sleep(std::time::Duration::from_micros(1));
            assert_eq!(clock.wait(clock.read()), 0);
            // SAFETY: The pointer is freed once with its original layout.
            unsafe {
                let pointer = std::hint::black_box(std::alloc::alloc(layout));
                assert!(!pointer.is_null());
                std::alloc::dealloc(pointer, layout);
            }
        });
        assert!(
            check.file_operations >= 3
                && check.waits >= 2
                && check.allocations >= 1
                && check.frees >= 1,
            "positive control did not reach the interposer: {check:?}"
        );
        eprintln!("callback probe positive control: {check:?}");
        Some(probe)
    }

    pub fn measure(&self, run: impl FnOnce()) -> ProbeCounts {
        let mut counts = ProbeCounts::default();
        // SAFETY: Both symbols have this ABI and counts is writable for the duration.
        unsafe { (self.enter)() };
        run();
        unsafe { (self.leave)(&mut counts) };
        counts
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

fn verify(
    output: &[f32; SAMPLES],
    expected: &[f32],
    block: usize,
    report: bool,
    strict_peak: bool,
) -> (u64, f32) {
    let mut mismatches = 0;
    let mut max_delta: f32 = 0.0;
    for (index, (&sample, &reference)) in output.iter().zip(expected).enumerate() {
        let delta = (sample - reference).abs();
        if !sample.is_finite() || delta > TOLERANCE || (strict_peak && sample.abs() >= 1.0) {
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

fn capture_blocks(
    callback: &mut impl SoftwareCallback,
    path: &Path,
    blocks: usize,
    rewind_every: Option<usize>,
) {
    let mut file = BufWriter::new(File::create_new(path).expect("create capture PCM"));
    let mut output = [f32::NAN; SAMPLES];
    let mut encoded = [0; BLOCK_BYTES];
    for block in 0..blocks {
        if rewind_every.is_some_and(|interval| block % interval == 0) {
            assert_eq!(callback.rewind(), 0);
        }
        output.fill(f32::NAN);
        assert_eq!(callback.process(&mut output), 0);
        for (sample, bytes) in output.into_iter().zip(encoded.chunks_exact_mut(4)) {
            assert!(
                sample.is_finite() && sample.abs() < 1.0,
                "invalid capture sample {sample}"
            );
            bytes.copy_from_slice(&sample.to_le_bytes());
        }
        file.write_all(&encoded).unwrap();
    }
    file.flush().unwrap();
}

pub fn write_lens_capture(path: &Path, wave: [f32; 512]) {
    assert!(wave.iter().all(|sample| sample.is_finite()));
    let mut file = BufWriter::new(File::create_new(path.with_extension("lens.f32le")).unwrap());
    for sample in wave {
        file.write_all(&sample.to_le_bytes()).unwrap();
    }
    file.flush().unwrap();
}

fn read_sequence(path: &Path, blocks: usize) -> Vec<f32> {
    let mut file = File::open(path).expect("open ordered reference PCM");
    let size = file.metadata().expect("reference PCM size").len();
    assert_eq!(size % BLOCK_BYTES as u64, 0);
    assert!(
        size >= (blocks * BLOCK_BYTES) as u64,
        "short ordered reference PCM"
    );
    let sample_count = blocks * SAMPLES;
    let mut sequence = Vec::with_capacity(sample_count);
    let mut buffer = [0; 64 * BLOCK_BYTES];
    while sequence.len() < sample_count {
        let bytes = ((sample_count - sequence.len()) * 4).min(buffer.len());
        let chunk = &mut buffer[..bytes];
        file.read_exact(chunk).expect("read ordered reference PCM");
        sequence.extend(chunk.chunks_exact(4).map(|sample| {
            let sample = f32::from_le_bytes(sample.try_into().unwrap());
            assert!(
                sample.is_finite() && sample.abs() < 1.0,
                "invalid ordered reference PCM"
            );
            sample
        }));
    }
    assert!(
        sequence.iter().any(|sample| sample.abs() > 1e-4),
        "silent ordered reference PCM"
    );
    sequence
}

pub fn run(args: &Args, callback: &mut impl SoftwareCallback, probe: Option<&Probe>) {
    let cycle_blocks = args.case.cycle_blocks();
    let rewind_every = (!matches!(args.case, Case::P18Builtin(_))).then_some(cycle_blocks);
    if let Some(path) = &args.capture {
        if rewind_every.is_none() {
            assert_eq!(callback.rewind(), 0);
        }
        capture_blocks(callback, path, cycle_blocks, rewind_every);
        if args.case.ordered() && args.variant.is_empty() {
            capture_blocks(
                callback,
                &path.with_extension("repeat.f32le"),
                CYCLE_BLOCKS,
                rewind_every,
            );
        }
        return;
    }
    let extended = args.case != Case::P09;
    let pcm = fs::read(&args.reference).expect("read captured reference PCM");
    assert_eq!(pcm.len(), cycle_blocks * SAMPLES * 4);
    let expected: Vec<f32> = pcm
        .chunks_exact(4)
        .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
        .collect();
    assert!(expected.iter().all(|sample| sample.is_finite()));
    if extended {
        assert!(expected.iter().all(|sample| sample.abs() < 1.0));
        assert!(expected.iter().any(|sample| sample.abs() > 1e-4));
    } else {
        assert_eq!(expected.iter().filter(|sample| **sample != 0.0).count(), 2);
    }

    let blocks = ((u128::from(args.seconds) * u128::from(RATE)) / BLOCK as u128) as usize;
    let sequence = args
        .sequence_reference
        .as_deref()
        .map(|path| read_sequence(path, blocks));
    let mut output = [f32::NAN; SAMPLES];
    assert_eq!(callback.rewind(), 0);
    for (block, reference) in expected.chunks_exact(SAMPLES).enumerate() {
        output.fill(f32::NAN);
        assert_eq!(callback.process(&mut output), 0);
        assert_eq!(
            verify(&output, reference, block, true, extended).0,
            0,
            "warmup PCM differs"
        );
    }

    if let Some(path) = &args.capture_sequence {
        capture_blocks(callback, path, blocks, rewind_every);
        return;
    }
    let mut rows = Vec::with_capacity(blocks);
    let clock = Clock::new();
    let mut pcm_mismatches = 0;
    let mut max_delta: f32 = 0.0;
    let mut rewind_errors = 0;
    let mut wait_errors = 0;
    let mut impulses = 0;
    let mut allocations = 0;
    let mut frees = 0;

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
        let cycle_block = block % cycle_blocks;
        let mut rewind = 0;
        if cycle_block == 0 && rewind_every.is_some() {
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
        wait_errors += usize::from(clock.wait(slot) != 0);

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

        let target = match &sequence {
            Some(sequence) => &sequence[block * SAMPLES..][..SAMPLES],
            None => &expected[cycle_block * SAMPLES..][..SAMPLES],
        };
        let (mismatches, delta) = verify(
            &output,
            target,
            block,
            !use_policy && pcm_mismatches == 0,
            extended,
        );
        impulses += output
            .iter()
            .filter(|sample| sample.is_finite() && **sample != 0.0)
            .count();
        pcm_mismatches += mismatches;
        allocations += counts.allocations;
        frees += counts.frees;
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
    if extended {
        println!("{{\"callback_allocations\":{allocations},\"callback_frees\":{frees}}}");
    }
    println!(
        "{{\"blocks\":{blocks},\"pcm_samples\":{},\"impulses\":{impulses},\"pcm_mismatches\":{pcm_mismatches},\"pcm_max_abs_delta\":{max_delta},\"rewind_errors\":{rewind_errors},\"scheduler_wait_errors\":{wait_errors},\"probe_enabled\":{}}}",
        blocks * SAMPLES,
        probe.is_some()
    );
}
