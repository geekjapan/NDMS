// SPDX-License-Identifier: AGPL-3.0-only
// The key that Auto Shift follows by itself, for a saved song. See AutoShift.cpp:757-770.

use ndms_effects::{EffectObserver, auto_shift_followed_key};
use ndms_engine::RackAddress;
use ndms_racks::RackState;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, RackEdit, TrackId};

use crate::song::array;

const AUTO_SHIFT: i32 = 10;
const FOLLOW_SCALE: usize = 9;

struct Followed<'a> {
    session: &'a ProjectSession,
    meters: super::DeviceMeters,
    /// A Scale device leads every Auto Shift that follows one.
    scale_leads: bool,
    edits: Vec<Command>,
}

impl super::Playback {
    /// Edits that store the keys which the Auto Shifts of this revision hold now.
    pub(crate) fn followed_keys(&self, session: &ProjectSession) -> Vec<Command> {
        let Some(meters) = self.device_meters(session) else {
            return Vec::new();
        };
        let manifest = session.document().manifest();
        let mut followed = Followed {
            session,
            meters,
            scale_leads: ndms_engine::auto_shift_scale_source(manifest, None, None).is_some(),
            edits: Vec::new(),
        };
        let tracks = array(&manifest["tracks"]).iter().enumerate();
        for (track, bus) in tracks
            .filter_map(|(index, bus)| Some((session.track_id(index)?, bus)))
            .chain([(TrackId::MASTER, &manifest["master"])])
        {
            for (slot, device) in array(&bus["devices"]).iter().enumerate() {
                let Some(id) = session.device_id(track, DeviceKind::Audio, slot) else {
                    continue;
                };
                match device["builtinKind"].as_i64() {
                    Some(10) => {
                        let saved: Vec<_> = array(&device["params"])
                            .iter()
                            .map(|value| value.as_f64().unwrap_or(0.) as f32)
                            .collect();
                        let observer = followed.meters.effect(session, track, slot);
                        let key = observer.and_then(|(_, live)| followed.key(&saved, live));
                        let values = key.into_iter().flatten().enumerate();
                        followed.edits.extend(values.map(|(index, value)| {
                            Command::SetDeviceParameter {
                                device: id,
                                index,
                                value: value.into(),
                            }
                        }));
                    }
                    Some(5) => followed.rack(track, id, RackAddress::Audio(slot)),
                    _ => {}
                }
            }
            if let Some(id) = session.device_id(track, DeviceKind::Instrument, 0) {
                followed.rack(track, id, RackAddress::Instrument);
            }
        }
        followed.edits
    }
}

impl Followed<'_> {
    fn key(&self, saved: &[f32], live: &EffectObserver) -> Option<[f32; 2]> {
        let follows = saved.get(FOLLOW_SCALE).is_some_and(|&value| value >= 0.5);
        if follows && self.scale_leads {
            return None;
        }
        auto_shift_followed_key(saved, live)
    }

    fn rack(&mut self, track: TrackId, rack: DeviceId, address: RackAddress) {
        let Ok(state) = self.session.rack_state(rack) else {
            return;
        };
        self.chains(track, rack, address, None, &state);
        for (outer, chain) in state.chains.iter().enumerate() {
            if let Some(drum) = chain.instrument.payload.rack() {
                self.chains(track, rack, RackAddress::Drum(outer), Some(outer), drum);
            }
        }
    }

    fn chains(
        &mut self,
        track: TrackId,
        rack: DeviceId,
        address: RackAddress,
        outer: Option<usize>,
        state: &RackState,
    ) {
        for (chain, row) in state.chains.iter().enumerate() {
            for (slot, child) in row.effects.iter().enumerate() {
                if child.kind != AUTO_SHIFT {
                    continue;
                }
                let live = (self.meters).rack_effect(self.session, track, address, chain, slot);
                let key = live.and_then(|live| self.key(&child.params, live.observer));
                let Some([key, scale]) = key else { continue };
                let edit = RackEdit::SetDeviceParameters {
                    chain,
                    kind: DeviceKind::Audio,
                    slot,
                    values: vec![(0, key), (1, scale)],
                };
                self.edits.push(match outer {
                    Some(outer_chain) => Command::EditNestedDrumRack {
                        rack,
                        outer_chain,
                        edit,
                    },
                    None => Command::EditRack { rack, edit },
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use eframe::egui::Context;
    use ndms_project::ProjectDocument;
    use ndms_racks::{Chain, Child, RackKind, RackState};
    use serde_json::{Value, json};

    use crate::{Desktop, SaveDestination, Workspace};

    /// C Major and Auto. The song plays an A, so Auto follows another key.
    const AUTO: [f32; 10] = [0., 0.25, 1., 0.15, 0.5, 0., 0.36, 0., 0., 0.];

    fn keys(document: &ProjectDocument) -> [Vec<f64>; 3] {
        let devices = &document.manifest()["tracks"][0]["devices"];
        let row = |device: &Value| {
            let params = device["params"].as_array().unwrap();
            params[..2].iter().map(|v| v.as_f64().unwrap()).collect()
        };
        let session = ndms_session::ProjectSession::new(document.clone());
        let rack = session
            .device_id_at_track_index(0, ndms_session::DeviceKind::Audio, 2)
            .unwrap();
        let child = &session.rack_state(rack).unwrap().chains[0].effects[0];
        [
            row(&devices[0]),
            row(&devices[1]),
            child.params[..2].iter().map(|&v| f64::from(v)).collect(),
        ]
    }

    #[test]
    fn f1387_a_save_keeps_the_key_that_auto_follows_without_an_undo_step() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sung.nota");
        std::fs::create_dir(&root).unwrap();
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: (0..960_000)
                .map(|i| {
                    let phase = std::f64::consts::TAU * 440. * f64::from(i) / 48_000.;
                    [(0.4 * phase.sin()) as f32; 2]
                })
                .collect(),
        }
        .write_wav(&root.join("a.wav"))
        .unwrap();
        std::fs::write(
            root.join("project.json"),
            r#"{"formatVersion":39,"tracks":[]}"#,
        )
        .unwrap();
        let mut rack = RackState::empty(RackKind::Audio);
        rack.chains.push(Chain {
            effects: vec![Child {
                kind: 10,
                params: AUTO.to_vec(),
                ..Child::default()
            }],
            ..Chain::default()
        });
        let (doc, state, _) = ProjectDocument::open(&root)
            .unwrap()
            .with_retained_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut manual = AUTO;
        manual[8] = 0.5;
        let doc = doc
            .with_manifest(json!({"formatVersion":39,"tracks":[{
            "type":0,"audioClips":[{"sample":"a.wav","startBeat":0}],"devices":[
                {"builtinKind":10,"params":AUTO},
                {"builtinKind":10,"params":manual},
                {"builtinKind":5,"state":state}
            ]}]}))
            .unwrap();
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let saved = keys(session.document());
        app.playback
            .prepare_test_output(&ctx, session, Some(0.))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let workspace = app.workspace.as_mut().unwrap();
            let end = workspace.end_beat();
            app.playback.tick(
                &ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                end,
                Default::default(),
                |_| {},
            );
            // Both Autos have heard enough. Each writes two values, and the rack takes one edit.
            if app.playback.followed_keys(&workspace.session).len() == 3 {
                break;
            }
            assert!(Instant::now() < deadline, "{:?}", app.playback.error);
            std::thread::sleep(Duration::from_millis(5));
        }

        let path = dir.path().join("Copy.nota");
        let to = SaveDestination::Copy {
            path: path.clone(),
            version: false,
        };
        assert!(app.begin_project_save(&ctx, to, None, None));
        let session = &app.workspace.as_ref().unwrap().session;
        assert!(!session.can_undo() && !session.is_dirty());
        let kept = keys(&ProjectDocument::open(&path).unwrap());
        assert_eq!(kept, keys(session.document()));
        assert_ne!(kept[0], saved[0]);
        assert_eq!(kept[1], saved[1], "Manual keeps its own key");
        for (a, b) in kept[0].iter().zip(&kept[2]) {
            assert!((a - b).abs() < 1e-6, "{kept:?}");
        }
        // The key was in the running effect already, so the song plays on.
        assert!(app.playback.followed_keys(session).is_empty());
    }
}
