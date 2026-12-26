// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::{c_int, c_void};
use std::fs;
use std::io;
use std::path::Path;

use super::{BLOCK, RATE};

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

pub(super) struct Clock(Timebase);

impl Clock {
    pub(super) fn new() -> Self {
        let mut timebase = Timebase {
            numerator: 0,
            denominator: 0,
        };
        // SAFETY: mach_timebase_info takes a writable two-word mach_timebase_info_data_t.
        assert_eq!(unsafe { mach_timebase_info(&mut timebase) }, 0);
        assert!(timebase.numerator != 0 && timebase.denominator != 0);
        Self(timebase)
    }

    pub(super) fn read(&self) -> u64 {
        // SAFETY: No arguments or thread restrictions.
        unsafe { mach_absolute_time() }
    }

    pub(super) fn wait(&self, deadline: u64) -> c_int {
        // SAFETY: The deadline uses mach_absolute_time ticks. Past times return promptly.
        unsafe { mach_wait_until(deadline) }
    }

    pub(super) fn deadline(&self, start: u64, block: usize) -> u64 {
        let elapsed = block as u128 * BLOCK as u128 * NANOS / u128::from(RATE);
        start + self.ticks(elapsed)
    }

    pub(super) fn ns(&self, ticks: u64) -> u128 {
        u128::from(ticks) * u128::from(self.0.numerator) / u128::from(self.0.denominator)
    }

    pub(super) fn ticks(&self, nanos: u128) -> u64 {
        (nanos * u128::from(self.0.denominator) / u128::from(self.0.numerator))
            .try_into()
            .expect("duration fits the monotonic clock")
    }
}

const THREAD_EXTENDED_POLICY: c_int = 1;
const THREAD_TIME_CONSTRAINT_POLICY: c_int = 2;
const COMPUTATION_NS: u128 = 1_000_000;
const CONSTRAINT_NS: u128 = 2_000_000;
const PERIOD_NS: u128 = BLOCK as u128 * NANOS / RATE as u128;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
struct Constraint {
    period: u32,
    computation: u32,
    constraint: u32,
    preemptible: c_int,
}

impl Constraint {
    fn json(self) -> String {
        format!(
            "{{\"period_ticks\":{},\"computation_ticks\":{},\"constraint_ticks\":{},\"preemptible\":{}}}",
            self.period,
            self.computation,
            self.constraint,
            self.preemptible != 0
        )
    }
}

unsafe extern "C" {
    fn pthread_self() -> *mut c_void;
    fn pthread_mach_thread_np(thread: *mut c_void) -> u32;
    fn thread_policy_get(
        thread: u32,
        flavor: c_int,
        value: *mut c_int,
        count: *mut u32,
        get_default: *mut c_int,
    ) -> c_int;
    fn thread_policy_set(thread: u32, flavor: c_int, value: *mut c_int, count: u32) -> c_int;
}

fn mach(operation: &str, code: c_int) -> io::Result<()> {
    if code != 0 {
        return Err(io::Error::other(format!(
            "{operation} returned Mach status {code}"
        )));
    }
    Ok(())
}

fn get(thread: u32, flavor: c_int, value: &mut [c_int]) -> io::Result<bool> {
    let expected = value.len() as u32;
    let mut count = expected;
    let mut default = 0;
    // SAFETY: The caller supplies the complete writable ABI storage for this flavor.
    mach("thread_policy_get", unsafe {
        thread_policy_get(thread, flavor, value.as_mut_ptr(), &mut count, &mut default)
    })?;
    if count != expected || !matches!(default, 0 | 1) {
        return Err(io::Error::other(
            "Mach returned an unexpected policy record",
        ));
    }
    Ok(default != 0)
}

fn set(thread: u32, flavor: c_int, value: &mut [c_int]) -> io::Result<()> {
    // SAFETY: The caller supplies the corresponding ABI storage and exact count.
    mach("thread_policy_set", unsafe {
        thread_policy_set(thread, flavor, value.as_mut_ptr(), value.len() as u32)
    })
}

fn active(thread: u32) -> io::Result<Option<Constraint>> {
    let mut words = [0; 4];
    let default = get(thread, THREAD_TIME_CONSTRAINT_POLICY, &mut words)?;
    Ok((!default).then_some(Constraint {
        period: words[0] as u32,
        computation: words[1] as u32,
        constraint: words[2] as u32,
        preemptible: words[3],
    }))
}

fn normal(thread: u32) -> io::Result<bool> {
    let mut timeshare = [0];
    get(thread, THREAD_EXTENDED_POLICY, &mut timeshare)?;
    Ok(timeshare == [1] && active(thread)?.is_none())
}

pub(super) struct Realtime {
    thread: u32,
    requested: Constraint,
    applied: Constraint,
    restore: bool,
    // The pthread port is borrowed from this thread. The guard cannot change threads.
    _same_thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Realtime {
    pub(super) fn enter(clock: &Clock) -> io::Result<Self> {
        let ticks =
            |nanos| u32::try_from(clock.ticks(nanos)).expect("callback interval fits Mach policy");
        let period = BLOCK as u128 * NANOS * u128::from(clock.0.denominator)
            / (u128::from(RATE) * u128::from(clock.0.numerator));
        let requested = Constraint {
            period: period.try_into().expect("callback period fits Mach policy"),
            computation: ticks(COMPUTATION_NS),
            constraint: ticks(CONSTRAINT_NS),
            preemptible: 1,
        };
        // SAFETY: Get only the borrowed Mach port for the calling pthread.
        let thread = unsafe { pthread_mach_thread_np(pthread_self()) };
        if thread == 0 || !normal(thread)? {
            return Err(io::Error::other(
                "benchmark thread did not start in standard timeshare mode",
            ));
        }
        let mut guard = Self {
            thread,
            requested,
            applied: Constraint::default(),
            restore: true,
            _same_thread: std::marker::PhantomData,
        };
        set(
            thread,
            THREAD_TIME_CONSTRAINT_POLICY,
            &mut [
                requested.period as c_int,
                requested.computation as c_int,
                requested.constraint as c_int,
                requested.preemptible,
            ],
        )?;
        guard.applied = active(thread)?
            .filter(|policy| *policy == requested)
            .ok_or_else(|| io::Error::other("Mach did not activate the requested policy"))?;
        Ok(guard)
    }

    fn restore(&mut self) -> io::Result<()> {
        set(self.thread, THREAD_EXTENDED_POLICY, &mut [1])?;
        if !normal(self.thread)? {
            return Err(io::Error::other(
                "Mach did not restore standard timeshare mode",
            ));
        }
        self.restore = false;
        Ok(())
    }

    pub(super) fn finish(mut self, clock: &Clock, receipt: &Path) -> io::Result<bool> {
        let last = active(self.thread);
        self.restore()?;
        let last = last?;
        let unchanged = last == Some(self.applied);
        let last = last.map_or_else(|| "null".to_owned(), Constraint::json);
        fs::write(
            receipt,
            format!(
                concat!(
                    "{{\"mode\":\"mach-time-constraint\",\"initial_timeshare\":true,",
                    "\"timebase_numerator\":{},\"timebase_denominator\":{},",
                    "\"period_ns\":{PERIOD_NS},\"computation_ns\":{COMPUTATION_NS},",
                    "\"constraint_ns\":{CONSTRAINT_NS},\"requested\":{},\"active_before\":{},",
                    "\"active_after\":{},\"restored_timeshare\":true}}\n"
                ),
                clock.0.numerator,
                clock.0.denominator,
                self.requested.json(),
                self.applied.json(),
                last,
                PERIOD_NS = PERIOD_NS,
                COMPUTATION_NS = COMPUTATION_NS,
                CONSTRAINT_NS = CONSTRAINT_NS
            ),
        )?;
        Ok(unchanged)
    }
}

impl Drop for Realtime {
    fn drop(&mut self) {
        if self.restore
            && let Err(error) = self.restore()
        {
            eprintln!("could not restore benchmark thread scheduling: {error}");
        }
    }
}
