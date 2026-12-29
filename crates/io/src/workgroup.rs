// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::workgroup::{DeviceWorkgroup, Leave, WorkgroupSession};
use std::sync::Arc;

pub(crate) trait Workgroup: Send + Sync + 'static {
    fn join(self: Arc<Self>) -> Option<Leave>;
}

pub(crate) struct ScheduledUnit<U, G> {
    // Core Audio must outlive every membership. Its retained group is released
    // after AudioUnit::drop stops and disposes the HAL output.
    workers: Option<WorkgroupSession>,
    pub(crate) unit: U,
    group: Option<Arc<G>>,
}

impl<U, G: Workgroup> ScheduledUnit<U, G> {
    pub(crate) fn new(unit: U) -> Self {
        Self {
            workers: None,
            unit,
            group: None,
        }
    }

    pub(crate) fn start<E>(
        &mut self,
        device: DeviceWorkgroup,
        start: impl FnOnce(&mut U) -> Result<(), E>,
        acquire: impl FnOnce() -> Option<G>,
    ) -> Result<(), E> {
        start(&mut self.unit)?;
        if let Some(group) = acquire() {
            let group = Arc::new(group);
            self.group = Some(Arc::clone(&group));
            self.workers = device.start(move || Arc::clone(&group).join());
        }
        Ok(())
    }

    pub(crate) fn has_workgroup(&self) -> bool {
        self.workers.is_some()
    }
}

pub(crate) fn period_ticks(frames: u32, rate: u32, numer: u32, denom: u32) -> Option<u32> {
    let nanos = u128::from(frames) * 1_000_000_000 * u128::from(denom);
    let ticks = nanos.checked_div(u128::from(rate) * u128::from(numer))?;
    u32::try_from(ticks).ok().filter(|ticks| *ticks >= 2)
}

/// Control-thread notification for an isolated Audio Unit host. The host resolves
/// the Core Audio UID in its own process. None clears a previous association.
pub type AudioWorkgroupObserver = Box<dyn FnMut(Option<&str>) + Send>;

#[derive(Default)]
pub(crate) struct HostLink {
    observer: Option<AudioWorkgroupObserver>,
    attached: bool,
}

impl HostLink {
    pub(crate) fn set(&mut self, observer: Option<AudioWorkgroupObserver>, uid: Option<&str>) {
        self.detach();
        self.observer = observer;
        if let Some(notify) = &mut self.observer {
            notify(uid);
            self.attached = uid.is_some();
        }
    }

    pub(crate) fn detach(&mut self) {
        if std::mem::take(&mut self.attached)
            && let Some(notify) = &mut self.observer
        {
            notify(None);
        }
    }

    pub(crate) fn reconnect(&mut self, uid: Option<&str>) {
        if let Some(uid) = uid
            && let Some(notify) = &mut self.observer
        {
            notify(Some(uid));
            self.attached = true;
        }
    }
}

impl Drop for HostLink {
    fn drop(&mut self) {
        self.detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_engine::Renderer;
    use ndms_project::ProjectDocument;
    use ndms_realtime::{GraphStamp, connect};
    use std::{path::Path, sync::mpsc, time::Duration};

    #[test]
    fn isolated_host_clears_the_previous_device_before_reconnecting_or_unsubscribing() {
        let (send, events) = mpsc::channel();
        let observer = || {
            let send = send.clone();
            Box::new(move |uid: Option<&str>| send.send(uid.map(str::to_owned)).unwrap())
                as AudioWorkgroupObserver
        };
        let mut link = HostLink::default();
        link.set(Some(observer()), Some("device-a"));
        link.detach();
        link.detach();
        link.reconnect(None);
        link.reconnect(Some("device-b"));
        link.set(Some(observer()), Some("device-b"));
        link.set(None, None);
        link.set(Some(observer()), None);
        link.reconnect(Some("device-c"));
        drop(link);
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [
                Some("device-a"),
                None,
                Some("device-b"),
                None,
                Some("device-b"),
                None,
                None,
                Some("device-c"),
                None,
            ]
            .map(|uid| uid.map(str::to_owned))
        );
    }

    #[test]
    fn period_uses_actual_device_frames_and_mach_timebase() {
        assert_eq!(period_ticks(256, 48_000, 1, 1), Some(5_333_333));
        assert_eq!(period_ticks(128, 48_000, 125, 3), Some(64_000));
        assert_eq!(period_ticks(256, 44_100, 125, 3), Some(139_319));
        for (frames, rate, numer, denom) in [
            (0, 48_000, 1, 1),
            (128, 0, 1, 1),
            (128, 48_000, 0, 1),
            (128, 48_000, 1, 0),
            (1, 1_000_000_000, 1, 1),
            (u32::MAX, 1, 1, u32::MAX),
        ] {
            assert_eq!(period_ticks(frames, rate, numer, denom), None);
        }
    }

    #[derive(Debug, PartialEq)]
    enum Event {
        Start,
        Acquire,
        Join,
        Leave,
        Stop,
        Release,
    }

    struct Unit(mpsc::Sender<Event>);
    struct Group(mpsc::Sender<Event>);

    impl Drop for Unit {
        fn drop(&mut self) {
            let _ = self.0.send(Event::Stop);
        }
    }

    impl Workgroup for Group {
        fn join(self: Arc<Self>) -> Option<Leave> {
            self.0.send(Event::Join).unwrap();
            Some(Box::new(move || {
                let _ = self.0.send(Event::Leave);
            }))
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            let _ = self.0.send(Event::Release);
        }
    }

    #[test]
    fn failed_start_skips_acquisition_and_missing_group_keeps_the_stream_open() {
        let (events, log) = mpsc::channel();
        let mut output = ScheduledUnit::<_, Group>::new(Unit(events.clone()));
        let start = output.start(
            DeviceWorkgroup::default(),
            |_| Err("start"),
            || panic!("a failed unit has no workgroup"),
        );
        assert_eq!(start, Err("start"));
        drop(output);
        assert_eq!(log.try_recv(), Ok(Event::Stop));

        let mut output = ScheduledUnit::<_, Group>::new(Unit(events.clone()));
        output
            .start(DeviceWorkgroup::default(), |_| Ok::<_, ()>(()), || None)
            .unwrap();
        assert!(!output.has_workgroup());
        assert!(log.try_recv().is_err());
        drop(output);
        assert_eq!(log.try_recv(), Ok(Event::Stop));
    }

    #[test]
    fn device_switch_drains_workers_before_stop_and_releases_after_disposal() {
        let document = ProjectDocument::open(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota"),
        )
        .unwrap();
        let (events, log) = mpsc::channel();
        for generation in 1..=2 {
            let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
            renderer
                .enable_device_hybrid(&document, 0, Default::default())
                .unwrap()
                .unwrap();
            let (mut control, mut audio) = connect(
                renderer,
                GraphStamp {
                    generation,
                    revision: 0,
                },
            );
            let mut output = ScheduledUnit::new(Unit(events.clone()));
            output
                .start(
                    audio.device_workgroup(),
                    |unit| unit.0.send(Event::Start),
                    || {
                        events.send(Event::Acquire).unwrap();
                        Some(Group(events.clone()))
                    },
                )
                .unwrap();
            assert!(output.has_workgroup());
            control.play();
            audio.process(&mut [[0.0; 2]; 128]);
            for event in [Event::Start, Event::Acquire, Event::Join] {
                assert_eq!(log.recv_timeout(Duration::from_secs(5)), Ok(event));
            }
            drop(output);
            for event in [Event::Leave, Event::Stop, Event::Release] {
                assert_eq!(log.try_recv(), Ok(event));
            }
            drop(audio);
            assert_eq!(control.reclaim(), 1);
            assert!(log.try_recv().is_err());
        }
    }
}
