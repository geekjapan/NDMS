// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Synthetic MIDI output behavior follows Nota ea4778c2.

use std::collections::VecDeque;

use super::*;

const LOOPBACK_BYTES: usize = 64 * 1024;
const WIRE_CAP: usize = 1024 * 1024;

#[derive(Default)]
pub(crate) struct OutputLog {
    pub(crate) sent: VecDeque<u8>,
    pub(crate) messages: VecDeque<(u64, Vec<u8>)>,
    pub(crate) bytes: usize,
}

impl OutputLog {
    pub(crate) fn send(&mut self, due: u64, bytes: &[u8]) {
        let keep = bytes.len().saturating_sub(LOOPBACK_BYTES);
        self.sent.extend(&bytes[keep..]);
        self.sent
            .drain(..self.sent.len().saturating_sub(LOOPBACK_BYTES));
        while self.messages.len() >= LOOPBACK_BYTES || self.bytes + bytes.len() > WIRE_CAP {
            let Some((_, old)) = self.messages.pop_front() else {
                break;
            };
            self.bytes -= old.len();
        }
        self.messages.push_back((due, bytes.to_vec()));
        self.bytes += bytes.len();
    }
}

struct Port {
    log: Arc<Mutex<OutputLog>>,
    present: bool,
}

pub(crate) struct Outputs {
    ports: BTreeMap<String, Port>,
    bindings: BTreeMap<i32, Binding>,
    endpoints: Vec<Endpoint>,
    orphans: BTreeMap<String, ReleaseBook>,
    clock: Arc<ExternalMidiClock>,
    origin: Instant,
}

impl Default for Outputs {
    fn default() -> Self {
        Self {
            ports: BTreeMap::new(),
            bindings: BTreeMap::new(),
            endpoints: Vec::new(),
            orphans: BTreeMap::new(),
            clock: Arc::default(),
            origin: Instant::now(),
        }
    }
}

impl Outputs {
    pub(crate) fn add(&mut self, uid: &str, log: Arc<Mutex<OutputLog>>) {
        self.ports
            .entry(uid.to_owned())
            .or_insert(Port { log, present: true })
            .present = true;
        self.pump();
    }

    pub(crate) fn remove(&mut self, uid: &str) {
        self.pump();
        if let Some(port) = self.ports.get_mut(uid) {
            port.present = false;
        }
        self.pump();
    }

    pub(crate) fn has_routes(&self) -> bool {
        !self.bindings.is_empty()
    }

    pub(crate) fn now(&self) -> u64 {
        self.clock.now()
    }

    pub(super) fn clock(&self) -> Arc<ExternalMidiClock> {
        Arc::clone(&self.clock)
    }

    pub(crate) fn prepare(
        &self,
        manifest: &Value,
        ids: impl Iterator<Item = i32>,
        renderer: &mut Renderer,
    ) -> Prepared {
        prepare_bindings(
            &self.bindings,
            manifest,
            ids,
            renderer,
            RenderTime::Sample {
                clock: self.clock(),
                origin: self.origin,
            },
        )
    }

    pub(crate) fn commit(&mut self, prepared: Prepared) {
        self.pump();
        let now = self.now();
        for (&id, old) in &self.bindings {
            let next = prepared
                .0
                .get(&id)
                .filter(|new| Arc::ptr_eq(&old.route, &new.route));
            if let Some(endpoint) = self
                .endpoints
                .iter_mut()
                .find(|endpoint| Arc::ptr_eq(&endpoint.route, &old.route))
            {
                if next.is_none_or(|new| !new.audible) && old.audible {
                    endpoint.route.flush();
                    endpoint.release(self.ports.get(&endpoint.route.uid), now);
                }
                if let Some(next) = next {
                    if old.sources != next.sources
                        && let Some(port) = self
                            .ports
                            .get(&endpoint.route.uid)
                            .filter(|port| port.present)
                    {
                        endpoint
                            .wire
                            .disconnect_sources(&next.sources, |value| deliver(port, now, value));
                    }
                } else {
                    endpoint.route.status.store(2, Relaxed);
                    if endpoint.recover && endpoint.wire.book.has_pending_reset() {
                        self.orphans
                            .entry(endpoint.route.uid.clone())
                            .or_default()
                            .merge(std::mem::take(&mut endpoint.wire.book));
                    }
                }
            }
        }
        self.endpoints.retain(|entry| {
            prepared
                .0
                .values()
                .any(|next| Arc::ptr_eq(&entry.route, &next.route))
        });
        for next in prepared.0.values() {
            if !self
                .endpoints
                .iter()
                .any(|entry| Arc::ptr_eq(&next.route, &entry.route))
            {
                self.endpoints.push(Endpoint::new(Arc::clone(&next.route)));
            }
        }
        self.bindings = prepared.0;
        self.pump();
    }

    pub(crate) fn flush(&self) {
        for binding in self.bindings.values() {
            binding.route.flush();
        }
    }

    pub(super) fn status(&self, track: i32, settings: &Value) -> Option<i32> {
        let uid = settings["outputUid"].as_str()?;
        self.bindings
            .get(&track)
            .filter(|binding| binding.route.matches_settings(settings))
            .and_then(|binding| self.ports.get(&binding.route.uid))
            .or_else(|| self.ports.get(uid))
            .map(|port| if port.present { 1 } else { 2 })
    }

    pub(super) fn dropped(&self, track: i32, settings: &Value) -> u32 {
        self.bindings
            .get(&track)
            .filter(|binding| binding.route.matches_settings(settings))
            .map_or(0, |binding| binding.route.dropped.load(Relaxed))
    }

    pub(crate) fn pump(&mut self) {
        let now = self.now();
        for entry in &mut self.endpoints {
            if self
                .ports
                .get(&entry.route.uid)
                .is_none_or(|port| !port.present)
            {
                if entry.route.status.swap(2, Relaxed) == 1 {
                    entry.route.flush();
                    entry.recover = true;
                }
            } else if !entry.recover {
                entry.route.status.store(1, Relaxed);
            }
        }
        let returning: BTreeSet<_> = self
            .endpoints
            .iter()
            .filter(|entry| entry.recover)
            .map(|entry| entry.route.uid.as_str())
            .chain(self.orphans.keys().map(String::as_str))
            .filter(|uid| self.ports.get(*uid).is_some_and(|port| port.present))
            .map(str::to_owned)
            .collect();
        for uid in returning {
            let port = &self.ports[&uid];
            let mut books = Vec::new();
            let mut protected = 0;
            if let Some(orphan) = self.orphans.get_mut(&uid) {
                books.push(orphan);
            }
            for entry in self
                .endpoints
                .iter_mut()
                .filter(|entry| entry.route.uid == uid)
            {
                if entry.recover {
                    entry.pending = None;
                    while entry.route.queue.pop().is_some() {}
                    books.push(&mut entry.wire.book);
                } else {
                    protected |= entry.wire.book.held_channels();
                }
            }
            if wire::reconnect(&mut books, protected, |value| deliver(port, now, value)) {
                self.orphans.remove(&uid);
                for entry in self
                    .endpoints
                    .iter_mut()
                    .filter(|entry| entry.route.uid == uid && entry.recover)
                {
                    entry.wire.finish_reconnect();
                    entry.recover = false;
                    entry.route.status.store(1, Relaxed);
                }
            }
        }

        for entry in &mut self.endpoints {
            let epoch = entry.route.epoch.load(Acquire);
            if entry.epoch != epoch && !entry.recover {
                entry.release(self.ports.get(&entry.route.uid), now);
                entry.epoch = epoch;
            }
            entry.fill_pending();
        }
        while let Some(entry) = self
            .endpoints
            .iter_mut()
            .filter(|entry| {
                entry
                    .pending
                    .is_some_and(|message| message.epoch == entry.epoch)
            })
            .min_by_key(|entry| entry.pending.unwrap().due)
        {
            let message = entry.pending.take().unwrap();
            if !entry.recover
                && let Some(port) = self.ports.get(&entry.route.uid).filter(|port| port.present)
            {
                let due = message.due.duration_since(self.origin).as_nanos() as u64;
                match message.payload {
                    Payload::Flush => entry.release(Some(port), due),
                    Payload::Event(event) => {
                        entry.wire.event(event, |value| deliver(port, due, value));
                    }
                }
            }
            entry.fill_pending();
        }
        for entry in &mut self.endpoints {
            if entry.route.emergency_release.swap(false, AcqRel) {
                entry.release(self.ports.get(&entry.route.uid), now);
            }
        }
    }
}

struct Endpoint {
    route: Arc<Route>,
    pending: Option<TimedMessage>,
    epoch: u64,
    wire: WireState,
    recover: bool,
}

impl Endpoint {
    fn new(route: Arc<Route>) -> Self {
        Self {
            epoch: route.epoch.load(Acquire),
            wire: WireState::new(route.channel),
            route,
            pending: None,
            recover: false,
        }
    }

    fn fill_pending(&mut self) {
        if self
            .pending
            .is_some_and(|message| message.epoch < self.epoch)
        {
            self.pending = None;
        }
        while self.pending.is_none() {
            let Some(message) = self.route.queue.pop() else {
                break;
            };
            if message.epoch >= self.epoch {
                self.pending = Some(message);
            }
        }
    }

    fn release(&mut self, port: Option<&Port>, due: u64) {
        if let Some(port) = port.filter(|port| port.present) {
            self.wire.release(|value| deliver(port, due, value));
        }
    }
}

fn deliver(port: &Port, due: u64, value: u32) -> bool {
    let [_, status, first, second] = value.to_be_bytes();
    let bytes = [status, first, second];
    let len = if matches!(status & 0xf0, 0xc0 | 0xd0) {
        2
    } else {
        3
    };
    port.log.lock().is_ok_and(|mut log| {
        log.send(due, &bytes[..len]);
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        NotaEngine,
        NotaResult::Ok,
        access, live_midi, nota_engine_create, nota_engine_destroy, nota_engine_render_offline_at,
        nota_engine_set_offline_render, nota_transport_play, nota_transport_set_bpm,
        track_instrument::external_midi::{nota_external_midi_set, nota_external_midi_status},
    };
    use serde_json::json;
    use std::{ffi::c_char, ptr::null};

    unsafe extern "C" {
        fn nota_track_group_devices(
            handle: *mut NotaEngine,
            track: i32,
            midi_first: i32,
            midi_count: i32,
            with_instrument: i32,
            fx_first: i32,
            fx_count: i32,
        ) -> i32;
        fn nota_midi_test_port_add(handle: *mut NotaEngine, name: *const c_char) -> i32;
        fn nota_midi_test_port_remove(
            handle: *mut NotaEngine,
            name: *const c_char,
        ) -> crate::NotaResult;
        fn nota_midi_test_inject(
            handle: *mut NotaEngine,
            source: i32,
            bytes: *const u8,
            len: i32,
        ) -> crate::NotaResult;
        fn nota_track_set_midi_sources(
            handle: *mut NotaEngine,
            track: i32,
            sources: *const i32,
            count: i32,
        ) -> crate::NotaResult;
        fn nota_track_set_midi_inputs(
            handle: *mut NotaEngine,
            track: i32,
            all: i32,
            all_channels: u16,
            uids: *const *const c_char,
            names: *const *const c_char,
            masks: *const u16,
            count: i32,
        ) -> crate::NotaResult;
        fn nota_midi_test_output_read(
            handle: *mut NotaEngine,
            name: *const c_char,
            bytes: *mut u8,
            capacity: i32,
            due: *mut u64,
            lengths: *mut i32,
            max_messages: i32,
        ) -> i32;
    }

    struct Engine(*mut NotaEngine);

    impl Engine {
        fn new() -> Self {
            let engine = nota_engine_create();
            assert!(!engine.is_null());
            assert_eq!(nota_engine_set_offline_render(engine, 1, 48_000.0), Ok);
            assert_eq!(nota_transport_set_bpm(engine, 120.0), Ok);
            Self(engine)
        }

        fn add(&self) -> i32 {
            let source = unsafe { nota_midi_test_port_add(self.0, c"capture".as_ptr()) };
            assert!(source >= 0);
            source
        }

        fn track(&self, channel: u8, clips: Value) -> i32 {
            access(self.0, 0, 0, |engine| {
                engine.add_track_row(json!({
                    "type":1, "name":"external",
                    "instrument":{"kind":19,"externalMidi":{"outputUid":"test:capture","channel":channel}},
                    "midiClips":clips
                })).unwrap()
            })
        }

        fn render(&self) {
            let mut pcm = [0.0; 1024];
            assert_eq!(
                unsafe { nota_engine_render_offline_at(self.0, pcm.as_mut_ptr(), 512, 48_000.0) },
                Ok
            );
            assert!(pcm.iter().all(|&sample| sample == 0.0));
        }

        fn read(&self) -> Vec<(u64, [u8; 3])> {
            let mut bytes = [[0; 3]; 16];
            let mut due = [0; 16];
            let mut lengths = [0; 16];
            let count = unsafe {
                nota_midi_test_output_read(
                    self.0,
                    c"capture".as_ptr(),
                    bytes.as_mut_ptr().cast(),
                    48,
                    due.as_mut_ptr(),
                    lengths.as_mut_ptr(),
                    16,
                )
            } as usize;
            assert!(lengths[..count].iter().all(|&length| length == 3));
            due.into_iter().zip(bytes).take(count).collect()
        }
    }

    impl Drop for Engine {
        fn drop(&mut self) {
            nota_engine_destroy(self.0);
        }
    }

    #[test]
    fn synthetic_output_uses_ordered_sample_times_across_renderer_spans() {
        let engine = Engine::new();
        engine.add();
        assert!(
            access(engine.0, 0, 0, |engine| engine
                .add_track_row(json!({
                    "type":1, "name":"silent source", "instrument":{"kind":0}, "midiClips":[]
                }))
                .unwrap())
                > 0
        );
        for (channel, pitch, frame) in [(2, 62, 300), (5, 65, 60)] {
            let track = engine.track(channel, json!([{
                "startBeat":0.0, "lengthBeats":4.0, "active":true,
                "notes":[{"pitch":pitch,"start":f64::from(frame)/24_000.0,"length":1.0,"velocity":1.0}]
            }]));
            assert!(track > 0);
            if channel == 2 {
                access(engine.0, (), (), |engine| {
                    let index = engine.track_index(track).unwrap();
                    engine
                        .edit_manifest(|manifest| {
                            manifest["tracks"][index]["midiFromTracks"] = json!([0]);
                            Result::Ok(())
                        })
                        .unwrap();
                });
            }
        }
        assert_eq!(nota_transport_play(engine.0), Ok);
        engine.render();
        assert_eq!(
            engine.read(),
            [(1_250_000, [0x94, 65, 127]), (6_250_000, [0x91, 62, 127])],
        );
    }

    #[test]
    fn synthetic_port_releases_each_route_and_resets_a_shared_channel_once() {
        let engine = Engine::new();
        let source = engine.add();
        let other_engine = Engine::new();
        other_engine.add();
        let a = engine.track(2, json!([]));
        let b = engine.track(2, json!([]));
        for (track, pitch) in [(a, 60), (b, 64)] {
            assert_eq!(
                live_midi::nota_track_note_on(engine.0, track, pitch, 1.0),
                Ok
            );
        }
        engine.render();
        assert_eq!(engine.read().len(), 2);
        assert!(other_engine.read().is_empty());

        assert_eq!(
            unsafe { nota_midi_test_port_remove(engine.0, c"capture".as_ptr()) },
            Ok
        );
        assert_eq!(nota_external_midi_status(engine.0, a), 2);
        assert_eq!(live_midi::nota_track_note_on(engine.0, a, 67, 1.0), Ok);
        engine.render();
        assert!(engine.read().is_empty());
        assert_eq!(engine.add(), source);
        let released: Vec<_> = engine.read().into_iter().map(|(_, bytes)| bytes).collect();
        assert_eq!(
            released,
            [[0x81, 60, 0], [0x81, 64, 0], [0xb1, 64, 0], [0xb1, 123, 0]]
        );
        assert_eq!(nota_external_midi_status(engine.0, a), 1);

        assert_eq!(live_midi::nota_track_note_on(engine.0, a, 69, 1.0), Ok);
        engine.render();
        assert_eq!(engine.read()[0].1, [0x91, 69, 127]);
        assert_eq!(
            unsafe {
                nota_external_midi_set(engine.0, a, c"test:missing".as_ptr(), null(), null(), 2)
            },
            Ok
        );
        engine.render();
        assert_eq!(engine.read()[0].1, [0x81, 69, 0]);
    }
    #[test]
    fn synthetic_input_filters_release_the_last_owner_and_keep_other_keys_sounding() {
        let engine = Engine::new();
        engine.add();
        let a = unsafe { nota_midi_test_port_add(engine.0, c"a".as_ptr()) };
        let b = unsafe { nota_midi_test_port_add(engine.0, c"b".as_ptr()) };
        let track = engine.track(1, json!([]));
        assert_eq!(
            crate::track_clip::nota_track_set_armed(engine.0, track, 1),
            Ok
        );
        let inputs = [c"test:a".as_ptr(), c"test:b".as_ptr()];
        let mask = [u16::MAX; 2];
        let set_inputs = |uids: &[*const c_char]| {
            assert_eq!(
                unsafe {
                    nota_track_set_midi_inputs(
                        engine.0,
                        track,
                        0,
                        0,
                        uids.as_ptr(),
                        null(),
                        mask.as_ptr(),
                        uids.len() as i32,
                    )
                },
                Ok
            )
        };
        let inject = |source, message: [u8; 3]| {
            assert_eq!(
                unsafe { nota_midi_test_inject(engine.0, source, message.as_ptr(), 3) },
                Ok
            )
        };
        set_inputs(&inputs);
        inject(a, [0x93, 60, 100]);
        inject(b, [0x95, 60, 120]);
        inject(a, [0x93, 62, 100]);
        engine.render();
        let wires = |messages: Vec<(u64, [u8; 3])>| {
            messages
                .into_iter()
                .map(|(_, bytes)| bytes)
                .collect::<Vec<_>>()
        };
        assert_eq!(wires(engine.read()), [[0x90, 60, 100], [0x90, 62, 100]]);

        set_inputs(&inputs[1..]);
        engine.render();
        assert_eq!(wires(engine.read()), [[0x80, 62, 0]]);

        inject(a, [0x83, 60, 0]);
        inject(b, [0x85, 60, 0]);
        engine.render();
        assert_eq!(wires(engine.read()), [[0x80, 60, 0]]);
    }
    fn fan_in() -> (Engine, i32, i32, i32) {
        let engine = Engine::new();
        engine.add();
        let a = crate::track_instrument::nota_engine_add_instrument_track(engine.0);
        let b = crate::track_instrument::nota_engine_add_instrument_track(engine.0);
        assert_eq!(crate::nota_track_set_mute(engine.0, a, 1), Ok);
        assert_eq!(crate::nota_track_set_mute(engine.0, b, 1), Ok);
        let receiver = engine.track(3, json!([]));
        assert_eq!(
            unsafe { nota_track_set_midi_sources(engine.0, receiver, [a, b].as_ptr(), 2) },
            Ok
        );
        (engine, a, b, receiver)
    }

    fn hold_fan_in(engine: &Engine, a: i32, b: i32) {
        for (source, pitch) in [(a, 60), (b, 64)] {
            assert_eq!(
                live_midi::nota_track_note_on(engine.0, source, pitch, 1.0),
                Ok
            );
        }
        engine.render();
        assert_eq!(
            engine
                .read()
                .into_iter()
                .map(|(_, bytes)| bytes)
                .collect::<Vec<_>>(),
            [[0x92, 60, 127], [0x92, 64, 127]],
        );
    }

    #[test]
    fn external_fan_in_reorder_keeps_held_voices_without_replaying_them() {
        let (engine, a, b, receiver) = fan_in();
        hold_fan_in(&engine, a, b);
        assert_eq!(
            unsafe { nota_track_set_midi_sources(engine.0, receiver, [b, a].as_ptr(), 2) },
            Ok
        );
        engine.render();
        assert!(engine.read().is_empty());
        assert_eq!(live_midi::nota_track_note_off(engine.0, b, 64), Ok);
        engine.render();
        assert_eq!(
            engine
                .read()
                .into_iter()
                .map(|(_, bytes)| bytes)
                .collect::<Vec<_>>(),
            [[0x82, 64, 0]],
        );
    }

    #[test]
    fn external_fan_in_disconnect_and_disarm_release_only_their_owners() {
        let (engine, a, b, receiver) = fan_in();
        assert_eq!(crate::track_clip::nota_track_set_armed(engine.0, b, 1), Ok);
        hold_fan_in(&engine, a, b);
        assert_eq!(
            unsafe { nota_track_set_midi_sources(engine.0, receiver, [b].as_ptr(), 1) },
            Ok
        );
        engine.render();
        assert_eq!(
            engine
                .read()
                .into_iter()
                .map(|(_, bytes)| bytes)
                .collect::<Vec<_>>(),
            [[0x82, 60, 0]],
        );
        assert_eq!(crate::track_clip::nota_track_set_armed(engine.0, b, 0), Ok);
        engine.render();
        assert_eq!(
            engine
                .read()
                .into_iter()
                .map(|(_, bytes)| bytes)
                .collect::<Vec<_>>(),
            [[0x82, 64, 0]],
        );
    }
    #[test]
    fn external_fan_in_keeps_a_shared_pitch_until_the_remaining_source_releases() {
        let (engine, a, b, receiver) = fan_in();
        for source in [a, b] {
            assert_eq!(live_midi::nota_track_note_on(engine.0, source, 60, 1.0), Ok);
        }
        engine.render();
        let wires = |messages: Vec<(u64, [u8; 3])>| {
            messages
                .into_iter()
                .map(|(_, bytes)| bytes)
                .collect::<Vec<_>>()
        };
        assert_eq!(wires(engine.read()), [[0x92, 60, 127]; 2]);
        assert_eq!(
            unsafe { nota_track_set_midi_sources(engine.0, receiver, [b].as_ptr(), 1) },
            Ok
        );
        engine.render();
        assert!(engine.read().is_empty());
        assert_eq!(live_midi::nota_track_note_off(engine.0, b, 60), Ok);
        engine.render();
        assert_eq!(wires(engine.read()), [[0x82, 60, 0]; 2]);
    }
    #[test]
    fn external_fan_in_replay_preserves_velocity_fx_and_delayed_chord_voice_ownership() {
        replay_releases_strummed_chord(false);
        replay_releases_strummed_chord(true);
    }

    fn replay_releases_strummed_chord(grouped: bool) {
        use crate::devices::midi::{nota_midi_effect_set_param, nota_track_add_midi_effect};
        let (engine, a, b, receiver) = fan_in();
        assert_eq!(nota_track_add_midi_effect(engine.0, a, 4), 0);
        // A fixed Velocity takes the rendered note away from the raw input value.
        assert_eq!(nota_midi_effect_set_param(engine.0, a, 0, 4, 2.0), Ok);
        assert_eq!(nota_midi_effect_set_param(engine.0, a, 0, 1, 0.5), Ok);
        assert_eq!(nota_track_add_midi_effect(engine.0, b, 1), 0);
        // Strum pushes Chord derivatives past the render block holding the raw replay.
        assert_eq!(nota_midi_effect_set_param(engine.0, b, 0, 6, 14.0), Ok);
        if grouped {
            let rack = || unsafe { nota_track_group_devices(engine.0, b, 0, 1, 0, -1, 0) };
            assert_eq!(rack(), ndms_racks::grouping::MIDI_BASE);
            assert_eq!(rack(), -4);
            crate::midi_rack::nota_midirack_set_chain_transpose(engine.0, b, 0, 0, 12);
        }
        assert_eq!(live_midi::nota_track_note_on(engine.0, a, 48, 1.0), Ok);
        assert_eq!(live_midi::nota_track_note_on(engine.0, b, 60, 1.0), Ok);
        for _ in 0..12 {
            engine.render();
        }
        let initial: Vec<_> = engine.read().into_iter().map(|(_, bytes)| bytes).collect();
        assert_eq!(initial[0], [0x92, 48, 64]);
        let chords: Vec<_> = initial[1..].iter().map(|bytes| bytes[1]).collect();
        assert!(chords.len() > 1);
        assert_eq!(
            unsafe { nota_track_set_midi_sources(engine.0, receiver, [b, a].as_ptr(), 2) },
            Ok
        );
        engine.render();
        assert!(engine.read().is_empty());

        // Release before the replacement Chord could re-create the delayed voices.
        assert_eq!(live_midi::nota_track_note_off(engine.0, b, 60), Ok);
        assert_eq!(live_midi::nota_track_note_on(engine.0, a, 50, 1.0), Ok);
        for _ in 0..12 {
            engine.render();
        }
        let next: Vec<_> = engine.read().into_iter().map(|(_, bytes)| bytes).collect();
        assert_eq!(
            next.iter()
                .filter(|bytes| **bytes == [0x92, 50, 64])
                .count(),
            1
        );
        assert_eq!(
            next.iter().filter(|bytes| bytes[0] == 0x82).count(),
            chords.len()
        );
        assert!(
            chords
                .into_iter()
                .all(|pitch| next.contains(&[0x82, pitch, 0]))
        );
    }
    #[test]
    fn external_arp_resumes_new_pulses_without_retriggering_a_replayed_hold() {
        let (engine, a, b, receiver) = fan_in();
        assert_eq!(
            crate::devices::midi::nota_track_add_midi_effect(engine.0, a, 0),
            0
        );
        assert_eq!(live_midi::nota_track_note_on(engine.0, a, 48, 1.0), Ok);
        engine.render();
        let first = engine.read();
        assert!(
            first
                .iter()
                .any(|(_, bytes)| bytes[0] == 0x92 && bytes[1] == 48)
        );
        assert_eq!(
            unsafe { nota_track_set_midi_sources(engine.0, receiver, [b, a].as_ptr(), 2) },
            Ok
        );
        engine.render();
        assert!(!engine.read().iter().any(|(_, bytes)| bytes[0] == 0x92));
        for _ in 0..32 {
            engine.render();
        }
        let continued = engine.read();
        let off = continued
            .iter()
            .position(|(_, bytes)| bytes[0] == 0x82 && bytes[1] == 48)
            .unwrap();
        assert!(
            continued[off + 1..]
                .iter()
                .any(|(_, bytes)| bytes[0] == 0x92 && bytes[1] == 48)
        );
    }
    #[test]
    fn external_fan_in_disconnecting_one_source_lifts_only_its_unshared_default_pedal() {
        let (engine, a, b, receiver) = fan_in();
        assert_eq!(nota_transport_play(engine.0), Ok);
        for (source, cc) in [(a, 64), (a, 66), (b, 64)] {
            assert_eq!(
                live_midi::nota_track_controller(engine.0, source, cc, 1.0),
                Ok
            );
        }
        engine.render();
        let wires = |messages: Vec<(u64, [u8; 3])>| {
            messages
                .into_iter()
                .map(|(_, bytes)| bytes)
                .collect::<Vec<_>>()
        };
        assert_eq!(wires(engine.read()), [[0xb2, 64, 127], [0xb2, 66, 127]]);
        assert_eq!(
            unsafe { nota_track_set_midi_sources(engine.0, receiver, [b].as_ptr(), 1) },
            Ok
        );
        engine.render();
        assert_eq!(wires(engine.read()), [[0xb2, 66, 0]]);
        assert_eq!(live_midi::nota_track_controller(engine.0, b, 64, 0.0), Ok);
        engine.render();
        assert_eq!(wires(engine.read()), [[0xb2, 64, 0]]);
    }
}
