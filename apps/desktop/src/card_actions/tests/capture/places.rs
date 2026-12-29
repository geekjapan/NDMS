// SPDX-License-Identifier: AGPL-3.0-only

use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{StrataLayerEdit, StrataStateInfo, StrataTarget, TrackId};

use super::*;

const SLOT: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Master,
    MasterRack,
    AudioRack,
    InstrumentRack,
    DrumRack,
    NestedDrumRack,
}

fn rack(kind: RackKind, bypassed: bool) -> RackState {
    let mut rack = RackState::empty(kind);
    rack.chains.push(Chain {
        trigger: 60,
        instrument: Child {
            kind: if kind == RackKind::Audio { -1 } else { 0 },
            ..Child::default()
        },
        effects: vec![
            Child {
                kind: 4,
                bypassed: true,
                ..Child::default()
            },
            Child {
                kind: 15,
                bypassed,
                params: vec![100.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                ..Child::default()
            },
        ],
        ..Chain::default()
    });
    rack
}

impl Place {
    fn document(self, bypassed: bool) -> ndms_project::ProjectDocument {
        let root = match self {
            Self::Master => None,
            Self::MasterRack | Self::AudioRack => Some(rack(RackKind::Audio, bypassed)),
            Self::InstrumentRack => Some(rack(RackKind::Instrument, bypassed)),
            Self::DrumRack => Some(rack(RackKind::Drum, bypassed)),
            Self::NestedDrumRack => {
                let mut root = RackState::empty(RackKind::Instrument);
                root.chains.push(Chain {
                    instrument: Child {
                        kind: 4,
                        payload: Payload::Rack(Box::new(rack(RackKind::Drum, bypassed))),
                        ..Child::default()
                    },
                    ..Chain::default()
                });
                Some(root)
            }
        };
        let mut document = ndms_project::ProjectDocument::new();
        let state = root.map(|rack| {
            let (next, state) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
            document = next;
            state
        });
        let mut track = serde_json::json!({
            "type":1, "name":"Tone", "instrument":{"kind":0},
            "midiClips":[{"startBeat":0,"lengthBeats":64,"notes":[
                {"pitch":60,"start":0,"length":32,"velocity":0.8}
            ]}]
        });
        let mut master = serde_json::json!({});
        let utility = serde_json::json!({"builtinKind":4,"bypassed":true});
        let host = serde_json::json!({"builtinKind":5,"state":state});
        match self {
            Self::Master => {
                let strata = serde_json::json!({
                    "builtinKind":15, "bypassed":bypassed, "params":[100,0,1,0,0,1,0,0]
                });
                master["devices"] = serde_json::json!([utility, strata]);
            }
            Self::MasterRack => master["devices"] = serde_json::json!([utility, host]),
            Self::AudioRack => track["devices"] = serde_json::json!([utility, host]),
            Self::DrumRack => {
                track["instrument"] = serde_json::json!({"kind":4,"state":state});
            }
            Self::InstrumentRack | Self::NestedDrumRack => {
                track["instrument"] = serde_json::json!({"kind":3,"state":state});
            }
        }
        document
            .with_manifest(serde_json::json!({
                "formatVersion":39,
                "transport":{"bpm":120,"timeSigNumerator":3,"timeSigDenominator":4},
                "tracks":[track], "master":master
            }))
            .unwrap()
    }

    fn device(self, session: &ProjectSession) -> (TrackId, ndms_session::DeviceId, usize) {
        let first = session.track_id(0).unwrap();
        let (track, stage, slot) = match self {
            Self::Master | Self::MasterRack => (TrackId::MASTER, DeviceKind::Audio, SLOT),
            Self::AudioRack => (first, DeviceKind::Audio, SLOT),
            _ => (first, DeviceKind::Instrument, 0),
        };
        (track, session.device_id(track, stage, slot).unwrap(), slot)
    }

    fn outer_chain(self) -> Option<usize> {
        (self == Self::NestedDrumRack).then_some(0)
    }

    fn target(self, session: &ProjectSession) -> StrataTarget {
        let (_, device, _) = self.device(session);
        if self == Self::Master {
            return device.into();
        }
        StrataTarget::Rack {
            rack: device,
            outer_chain: self.outer_chain(),
            chain: 0,
            slot: SLOT,
        }
    }

    fn request(self, app: &Desktop, bypassed: bool, id: u32, value: f32) -> EffectTarget {
        let session = &app.workspace.as_ref().unwrap().session;
        let (track, device, slot) = self.device(session);
        let action = ndms_effects::DeviceAction {
            id,
            index: 0,
            value,
        };
        let request = match self.address(slot) {
            None => EffectRequest::DeviceAction(action),
            Some(rack) => EffectRequest::RackStrata {
                target: self.target(session),
                rack,
                bypassed,
                action,
            },
        };
        EffectTarget {
            stamp: session.stamp(),
            track,
            device,
            slot,
            request,
        }
    }

    fn address(self, slot: usize) -> Option<ndms_engine::RackAddress> {
        use ndms_engine::RackAddress;
        match self {
            Self::Master => None,
            Self::MasterRack | Self::AudioRack => Some(RackAddress::Audio(slot)),
            Self::InstrumentRack | Self::DrumRack => Some(RackAddress::Instrument),
            Self::NestedDrumRack => Some(RackAddress::Drum(0)),
        }
    }

    fn scope(self, app: &Desktop) -> Option<[f32; 35]> {
        let session = &app.workspace.as_ref().unwrap().session;
        let (track, _, slot) = self.device(session);
        let meters = app.playback.device_meters(session)?;
        let observer = match self.address(slot) {
            None => meters.effect(session, track, slot)?.1,
            Some(address) => {
                let effect = meters.rack_effect(session, track, address, 0, SLOT)?;
                effect.observer
            }
        };
        let mut scope = [0.0; 35];
        // A read gives up while the audio thread is suspended in the middle of a write.
        let deadline = Instant::now() + Duration::from_secs(5);
        while observer.read_scope(&mut scope) != scope.len() {
            if Instant::now() > deadline {
                return None;
            }
            std::thread::yield_now();
        }
        Some(scope)
    }
}

/// Records a loop at one place, edits it, and takes it through undo, redo and a saved project.
fn records_edits_and_reopens(place: Place) {
    let ctx = Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(place.document(false), &ctx, false));
    let session = &app.workspace.as_ref().unwrap().session;
    let original = session.document().manifest().clone();
    let target = place.target(session);
    app.playback
        .prepare_test_output(&ctx, session, Some(0.0))
        .unwrap();
    wait(&mut app, &ctx, |app| {
        ready(app) && app.playback.beat > 0.0 && place.scope(app).is_some()
    });
    let instance = place.scope(&app).unwrap()[34];
    let mode = |app: &Desktop| place.scope(app).map(|scope| scope[0]);
    let send = |app: &mut Desktop, id, value| {
        let request = place.request(app, false, id, value);
        app.card_request(&ctx, request).unwrap();
    };

    send(&mut app, 0, 0.0);
    wait(&mut app, &ctx, |app| mode(app) == Some(1.0));
    let start = app.playback.beat;
    wait(&mut app, &ctx, |app| app.playback.beat > start + 2.05);
    assert!(app.strata_busy(), "{place:?}");
    send(&mut app, 2, 0.0);
    wait(&mut app, &ctx, |app| {
        ready(app) && place.scope(app).is_some_and(|scope| scope[0] == 2.0)
    });
    let playing = place.scope(&app).unwrap();
    assert_eq!((playing[3], playing[34]), (1.0, instance), "{place:?}");

    let session = &app.workspace.as_ref().unwrap().session;
    let take = session.strata_state(target).unwrap().unwrap();
    let info = StrataStateInfo::read(&mut take.as_slice(), take.len() as u64).unwrap();
    assert_eq!(info.layers.len(), 1, "{place:?}");
    let bpm = session.document().manifest()["transport"]["bpm"]
        .as_f64()
        .unwrap();
    let from_loop = (18_000.0 * f64::from(info.sample_rate) / info.frames as f64).round() / 100.0;
    let expected = if place == Place::Master {
        120.0
    } else {
        from_loop
    };
    assert!((90.0..200.0).contains(&from_loop), "{place:?} {from_loop}");
    assert_eq!(bpm, expected, "{place:?}");

    send(&mut app, 7, -6.0);
    wait(&mut app, &ctx, ready);
    let edited = place.scope(&app).unwrap();
    assert_eq!(
        (edited[0], edited[7], edited[34]),
        (2.0, -6.0, instance),
        "{place:?}"
    );
    let session = &mut app.workspace.as_mut().unwrap().session;
    let quieter = session.strata_state(target).unwrap().unwrap();
    assert_eq!(quieter[20..24], (-6.0_f32).to_le_bytes(), "{place:?}");
    assert_eq!(quieter[24..], take[24..], "{place:?}");

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("loop.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ndms_project::ProjectDocument::open(&path).unwrap());
    let stored = reopened.strata_state(place.target(&reopened)).unwrap();
    assert_eq!(stored.as_ref(), Some(&quieter), "{place:?}");

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.strata_state(target).unwrap(), Some(take));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original, "{place:?}");
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.strata_state(target).unwrap(), Some(quieter));
}

#[test]
fn strata_on_the_master_records_and_leaves_the_song_tempo_alone() {
    records_edits_and_reopens(Place::Master);
}

#[test]
fn strata_in_an_audio_rack_records_on_tracks_and_the_master() {
    for place in [Place::AudioRack, Place::MasterRack] {
        records_edits_and_reopens(place);
    }
}

#[test]
fn strata_in_an_instrument_rack_chain_records() {
    records_edits_and_reopens(Place::InstrumentRack);
}

#[test]
fn strata_in_drum_rack_pads_records() {
    for place in [Place::DrumRack, Place::NestedDrumRack] {
        records_edits_and_reopens(place);
    }
}

#[test]
fn a_saved_rack_loop_is_edited_without_output_and_only_at_its_current_address() {
    for place in [Place::MasterRack, Place::NestedDrumRack] {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(place.document(true), &ctx, false));
        let mut take = Vec::new();
        for word in [1, 48_000, 2, 1, 1_i32] {
            take.extend(word.to_le_bytes());
        }
        take.extend([0; 28]);
        let session = &mut app.workspace.as_mut().unwrap().session;
        let target = place.target(session);
        session
            .set_strata_state(session.stamp(), target, Some(&take))
            .unwrap();

        let record = place.request(&app, true, 0, 0.0);
        assert!(app.card_request(&ctx, record).is_err());
        let mut stale = place.request(&app, true, 6, 1.0);
        stale.device = app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .device_id(
                app.workspace.as_ref().unwrap().session.track_id(0).unwrap(),
                DeviceKind::Instrument,
                0,
            )
            .filter(|_| place == Place::MasterRack)
            .unwrap_or(stale.device);
        stale.slot += usize::from(place != Place::MasterRack);
        assert!(app.card_request(&ctx, stale).is_err());
        assert!(!app.strata_busy());

        let mute = place.request(&app, true, 6, 1.0);
        app.card_request(&ctx, mute).unwrap();
        finish(&mut app, &ctx, false);
        let session = &app.workspace.as_ref().unwrap().session;
        let mut muted = take.clone();
        muted[24..28].copy_from_slice(&1_i32.to_le_bytes());
        assert_eq!(session.strata_state(target).unwrap(), Some(muted));

        let clear = place.request(&app, true, 5, 0.0);
        app.card_request(&ctx, clear).unwrap();
        finish(&mut app, &ctx, false);
        let session = &mut app.workspace.as_mut().unwrap().session;
        assert_eq!(session.strata_state(target).unwrap(), None);
        session.undo(session.stamp()).unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.strata_state(target).unwrap(), Some(take));
        assert!(
            session
                .set_strata_layer(session.stamp(), target, 1, StrataLayerEdit::Muted(true))
                .is_err()
        );
    }
}

#[test]
fn a_rack_loop_still_takes_commands_after_edits_that_keep_the_running_devices() {
    use crate::GraphChange;
    for place in [
        Place::AudioRack,
        Place::InstrumentRack,
        Place::NestedDrumRack,
    ] {
        for change in [GraphChange::MidiNotes, GraphChange::SessionGates] {
            let ctx = Context::default();
            let mut app = Desktop::empty(None, vec![]);
            app.workspace = Some(Workspace::new(place.document(false), &ctx, false));
            let session = &app.workspace.as_ref().unwrap().session;
            app.playback
                .prepare_test_output(&ctx, session, Some(0.0))
                .unwrap();
            wait(&mut app, &ctx, |app| {
                ready(app) && app.playback.beat > 0.0 && place.scope(app).is_some()
            });
            let session = &mut app.workspace.as_mut().unwrap().session;
            let track = session.track_id(0).unwrap();
            let name = "Renamed".into();
            session
                .apply(session.stamp(), &[Command::RenameTrack { track, name }])
                .unwrap();
            app.playback.update_graph_for_change(&ctx, session, change);
            wait(&mut app, &ctx, |app| {
                ready(app) && place.scope(app).is_some()
            });

            app.card_request(&ctx, place.request(&app, false, 0, 0.0))
                .unwrap();
            wait(&mut app, &ctx, |app| {
                place.scope(app).is_some_and(|scope| scope[0] == 1.0)
            });
        }
    }
}
