// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::*;
use crate::mcp_host::appearance::http_tests::{
    assert_declined, assert_disabled, call, result, start,
};

#[test]
fn desktop_preset_save_http_requires_review_and_persists_the_preset() {
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"name":"Fixture","instrument":{"kind":0}}]);
    let document = document.with_manifest(manifest).unwrap();
    let manifest = document.manifest().clone();
    let mut app = start(&ctx, fixture.path(), "library", document);
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let path = fixture.path().join("browser/settings.json");
    let args = json!({"trackId":track,"deviceIndex":-1,"displayName":"Synthetic Preset"});
    let no_review = |app: &mut crate::Desktop| assert!(app.mcp.host.presets.pending.is_none());
    assert_disabled(&call(
        &mut app,
        &ctx,
        "save_preset",
        args.clone(),
        no_review,
    ));
    app.mcp.host.presets.review = true;
    assert_declined(&call(&mut app, &ctx, "save_preset", args.clone(), |app| {
        if let Some(request) = app.mcp.host.presets.pending.take() {
            request.finish(Err(HostRequestError::Denied), stamp);
        }
    }));
    assert!(!path.exists());

    let accepted = |app: &mut crate::Desktop, args| {
        call(app, &ctx, "save_preset", args, |app| {
            if let Some(request) = app.mcp.host.presets.pending.take() {
                let session = &app.workspace.as_ref().unwrap().session;
                approve(request, session, &mut app.browser, &[]);
            }
        })
    };
    assert_eq!(result(&accepted(&mut app, args)), true);
    assert_disabled(&call(
        &mut app,
        &ctx,
        "list_user_presets",
        json!({}),
        no_review,
    ));

    let original = fs::read(&path).unwrap();
    let stored: Value = serde_json::from_slice(&original).unwrap();
    assert_eq!(stored["presets"][0]["name"], "Synthetic Preset");
    assert_eq!(stored["presets"][0]["kind"], 0);
    assert_declined(&accepted(
        &mut app,
        json!({"trackId":track,"deviceIndex":-1,"displayName":"synthetic preset"}),
    ));
    assert_eq!(fs::read(&path).unwrap(), original);

    app.browser = BrowserState::default();
    app.browser.configure(Some(fixture.path().to_owned()));
    app.mcp.host.presets.share = true;
    let listed = result(&call(
        &mut app,
        &ctx,
        "list_user_presets",
        json!({}),
        no_review,
    ));
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["displayName"], "Synthetic Preset");
    assert_eq!(listed[0]["type"], "builtin-instrument");
    assert!(listed[0]["path"].as_str().unwrap().starts_with("preset-"));
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
}

impl crate::Desktop {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn review_script_preset_saves(&mut self, enabled: bool) {
        self.mcp.host.presets.review = enabled;
    }
}

use crate::mcp_host::appearance::http_tests::click_review;
use ndms_session::{Command, DeviceKind, SampleInstrumentKind};
use std::sync::Arc;

fn save(app: &mut crate::Desktop, ctx: &Context, index: i32, name: &str, decision: &str) -> Value {
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let args = json!({"trackId":track,"deviceIndex":index,"displayName":name});
    call(app, ctx, "save_preset", args, |app| {
        if app.mcp.host.presets.pending.is_some() {
            click_review(app, ctx, decision);
        }
    })
}

fn list(app: &mut crate::Desktop, ctx: &Context) -> Value {
    result(&call(app, ctx, "list_user_presets", json!({}), |_| {}))
}

fn apply(app: &mut crate::Desktop, ctx: &Context, path: &Value, track: Value) -> Value {
    result(&call(
        app,
        ctx,
        "apply_user_preset",
        json!({"path":path,"targetTrackId":track}),
        |_| {},
    ))
}

fn reopen(app: &mut crate::Desktop, root: &std::path::Path) {
    app.browser = BrowserState::default();
    app.browser.configure(Some(root.to_owned()));
}

#[test]
fn f2254_instrument_presets_restore_samples_tables_and_controls_in_one_edit() {
    use ndms_instruments::aurora_authoring::{ImportedTable, TableEdit, read_previews};
    use ndms_project::PreparedAudio;

    for (kind, name) in [(10, "Embedded Grain"), (5, "Dual Aurora")] {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = start(
            &ctx,
            root.path(),
            "library,scripting",
            ProjectDocument::new(),
        );
        let session = &mut app.workspace.as_mut().unwrap().session;
        session
            .apply(session.stamp(), &[Command::CreateInstrumentTrack { kind }])
            .unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let mut edits = vec![Command::SetDeviceParameter {
            device,
            index: 1,
            value: 0.75,
        }];
        if kind == 10 {
            let audio = ndms_media::Audio {
                sample_rate: 48_000,
                frames: (0..4096)
                    .map(|i| [((i % 87) as f32 - 43.) / 80., -0.25])
                    .collect(),
            };
            let asset = PreparedAudio::stage(Arc::new(audio), 2).unwrap();
            edits.push(Command::load_instrument_sample(
                track,
                SampleInstrumentKind::Grain,
                asset,
                43,
                "Sample 8".into(),
            ));
        } else {
            for (osc, sign) in [(0, 0.5), (1, -1.)] {
                let samples = (0..2048)
                    .map(|i| if i < 1024 { sign } else { -sign })
                    .collect();
                let table =
                    ImportedTable::new(format!("Private table {osc}"), samples, 1, false, false)
                        .unwrap();
                edits.push(Command::EditAuroraWavetable {
                    device,
                    osc,
                    edit: TableEdit::Install(Arc::new(table)),
                });
            }
        }
        session.apply(session.stamp(), &edits).unwrap();
        let original = session.document().manifest().clone();
        let stamp = session.stamp();
        let file = root.path().join("browser/settings.json");
        app.mcp.host.presets.review = true;
        assert_declined(&save(&mut app, &ctx, -1, name, "Deny"));
        assert!(!file.exists());
        assert_eq!(result(&save(&mut app, &ctx, -1, name, "Save preset")), true);
        let data = fs::read(&file).unwrap();
        assert_declined(&save(
            &mut app,
            &ctx,
            -1,
            &name.to_uppercase(),
            "Save preset",
        ));
        assert_eq!(fs::read(&file).unwrap(), data);
        assert_disabled(&call(
            &mut app,
            &ctx,
            "list_user_presets",
            json!({}),
            |_| {},
        ));
        reopen(&mut app, root.path());
        app.mcp.host.presets.share = true;
        assert_eq!(list(&mut app, &ctx), json!([]));
        app.mcp.host.presets.include_data = true;
        let listed = list(&mut app, &ctx);
        let path = &listed[0]["path"];
        assert!(path.as_str().unwrap().starts_with("preset-"));
        assert_eq!(
            listed,
            json!([{"path":path,"displayName":name,"type":"builtin-instrument"}])
        );
        app.mcp.host.script_catalogs = true;
        app.mcp.host.presets.scripts = true;
        app.sync_mcp_grants().unwrap();
        let session = &app.workspace.as_ref().unwrap().session;
        let publication = app
            .mcp
            .server
            .as_ref()
            .unwrap()
            .script_live_publication(session)
            .unwrap();
        let (snapshot, offered) = publication
            .snapshot_with_catalog_project_edits(usize::MAX)
            .unwrap();
        assert!(offered);
        assert!(!snapshot.contains(name));
        assert!(
            publication
                .user_preset_patch(path.as_str().unwrap())
                .is_none()
        );
        app.mcp.host.presets.include_data = false;
        assert_ne!(apply(&mut app, &ctx, path, json!(0)), "");
        app.mcp.host.presets.include_data = true;
        let new_path = list(&mut app, &ctx)[0]["path"].clone();
        assert_ne!(new_path, *path);
        assert_ne!(apply(&mut app, &ctx, path, json!(0)), "");
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        assert_eq!(apply(&mut app, &ctx, &new_path, json!(0)), "");
        let session = &mut app.workspace.as_mut().unwrap().session;
        let after = session.document().manifest().clone();
        assert_eq!(after["tracks"][0], original["tracks"][0]);
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        let check = |doc: &ProjectDocument| {
            let target = &doc.manifest()["tracks"][1]["instrument"];
            assert_eq!(target["kind"], kind);
            assert_eq!(
                ndms_instruments::read_parameter_values(doc, target).unwrap()[1],
                0.75
            );
            if kind == 10 {
                let source = &doc.manifest()["tracks"][0]["instrument"]["sampler"];
                assert_eq!(target["sampler"]["rootNote"], 43);
                let [saved, restored] =
                    [source, &target["sampler"]].map(|sampler| &sampler["ndmsPreparedSample"]);
                assert!(saved["digest"].is_array());
                for field in ["digest", "frames", "channels", "sampleRate"] {
                    assert_eq!(restored[field], saved[field], "{field}");
                }
            } else {
                let [a, b] = read_previews(doc, target).unwrap();
                assert_eq!((a.plots(0)[0][0], b.plots(0)[0][0]), (0.5, -1.));
                assert!(a.active && b.active);
            }
        };
        check(session.document());
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        let bundle = root.path().join("reloaded.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        check(&ProjectDocument::open(&bundle).unwrap());
        assert_eq!(fs::read(&file).unwrap(), data);
    }
}

fn rack_document(kind: ndms_racks::RackKind) -> ProjectDocument {
    use ndms_racks::{Chain, Child, EmbeddedSample, Payload, RackKind, RackState};
    use ndms_session::PluginId;

    let hosted = |plugin| Child {
        plugin_id: PluginId::Vst2(plugin).to_string(),
        payload: Payload::Bytes(vec![7, 0, 255]),
        preview: b"/synthetic/source-only.vst".to_vec(),
        bypassed: true,
        ..Child::default()
    };
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 38,
        instrument: Child {
            kind: 1,
            ..Child::default()
        },
        sampler: Some(EmbeddedSample {
            root: 60,
            loop_enabled: true,
            channels: 1,
            frames: 2,
            sample_rate: 48_000.,
            samples: vec![0.25, -0.5],
        }),
        ..Chain::default()
    });
    drum.chains.push(Chain {
        trigger: 40,
        instrument: Child {
            kind: 10,
            ..Child::default()
        },
        ..Chain::default()
    });
    let mut rack = if kind == RackKind::Drum {
        drum
    } else {
        let mut chain = Chain {
            name: "Layer".into(),
            gain: 0.75,
            ..Chain::default()
        };
        match kind {
            RackKind::Instrument => {
                chain.instrument = Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(drum)),
                    ..Child::default()
                };
                chain.effects.push(hosted(42));
            }
            RackKind::Audio => chain.effects.push(hosted(43)),
            _ => chain.midi.push(Child {
                kind: 2,
                ..Child::default()
            }),
        }
        let mut rack = RackState::empty(kind);
        rack.chains.push(chain);
        rack
    };
    rack.macro_names[0] = "Texture".into();
    rack.macro_values[0] = 0.625;
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = match kind {
        RackKind::Instrument => json!([{"type":1,"instrument":{"kind":3,"state":state}}]),
        RackKind::Drum => json!([{"type":1,"instrument":{"kind":4,"state":state}}]),
        RackKind::Audio => json!([{"type":0,"devices":[{"builtinKind":5,"state":state}]}]),
        RackKind::Midi => json!([{"type":1,"midiEffects":[{"kind":6,"state":state}]}]),
    };
    doc.with_manifest(manifest).unwrap()
}

#[test]
fn f2254_rack_presets_restore_children_and_samples_without_carrying_plugin_approval() {
    use ndms_racks::RackKind;
    use ndms_session::{RackEdit, RackHostedAddress, preset::GrainSource};

    for (rack_kind, kind, code, index, label) in [
        (
            RackKind::Instrument,
            DeviceKind::Instrument,
            3,
            -1,
            "builtin-instrument",
        ),
        (
            RackKind::Drum,
            DeviceKind::Instrument,
            4,
            -1,
            "builtin-instrument",
        ),
        (RackKind::Audio, DeviceKind::Audio, 5, 0, "builtin-effect"),
        (
            RackKind::Midi,
            DeviceKind::Midi,
            6,
            -1000,
            "builtin-midi-effect",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = start(&ctx, root.path(), "library", rack_document(rack_kind));
        let session = &mut app.workspace.as_mut().unwrap().session;
        let track = session.track_id(0).unwrap();
        let source = session.device_id(track, kind, 0).unwrap();
        let edit = RackEdit::LoadGrainSource {
            chain: 1,
            source: GrainSource::Bits,
        };
        let load = match rack_kind {
            RackKind::Instrument => Some(Command::EditNestedDrumRack {
                rack: source,
                outer_chain: 0,
                edit,
            }),
            RackKind::Drum => Some(Command::EditRack { rack: source, edit }),
            _ => None,
        };
        if let Some(load) = load {
            session.apply(session.stamp(), &[load]).unwrap();
        }
        let saved = session.rack_state(source).unwrap();
        let original = session.document().manifest().clone();
        let stamp = session.stamp();
        let file = root.path().join("browser/settings.json");
        app.mcp.host.presets.review = true;
        assert_declined(&save(&mut app, &ctx, index, "Layered rack", "Deny"));
        assert!(!file.exists());
        assert_eq!(
            result(&save(&mut app, &ctx, index, "Layered rack", "Save preset")),
            true,
            "{rack_kind:?}"
        );
        let data = fs::read(&file).unwrap();
        reopen(&mut app, root.path());
        app.mcp.host.presets.share = true;
        assert_eq!(list(&mut app, &ctx), json!([]));
        app.mcp.host.presets.include_data = true;
        let listed = list(&mut app, &ctx);
        let path = &listed[0]["path"];
        assert_eq!(
            listed,
            json!([{"path":path,"displayName":"Layered rack","type":label}])
        );
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);

        if kind == DeviceKind::Midi {
            assert_ne!(apply(&mut app, &ctx, path, json!(0)), "");
            assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        }
        // The published ID of the Master names it (PresetStore.cs:19, PresetService.cs:448-462).
        if kind == DeviceKind::Audio {
            assert_eq!(apply(&mut app, &ctx, path, json!(0)), "");
            let session = &mut app.workspace.as_mut().unwrap().session;
            assert_eq!(session.stamp().revision, stamp.revision + 1);
            let manifest = session.document().manifest();
            assert_eq!(manifest["tracks"], original["tracks"]);
            let devices = manifest["master"]["devices"].as_array().unwrap();
            assert_eq!(devices.len(), 1);
            assert_eq!(devices[0]["builtinKind"], code);
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &original);
        }
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        assert_eq!(apply(&mut app, &ctx, path, json!(track)), "");
        let session = &mut app.workspace.as_mut().unwrap().session;
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        let after = session.document().manifest().clone();
        let (at, slot) = if kind == DeviceKind::Instrument {
            assert_eq!(after["tracks"][0], original["tracks"][0]);
            (1, 0)
        } else {
            (0, 1)
        };
        let check = |session: &ProjectSession| {
            let track = session.track_id(at).unwrap();
            let device = session.device_id(track, kind, slot).unwrap();
            let mut expected = saved.clone();
            for child in expected
                .chains
                .iter_mut()
                .flat_map(|chain| &mut chain.effects)
            {
                child.preview.clear();
            }
            assert_eq!(session.rack_state(device).unwrap(), expected);
            let address = RackHostedAddress {
                drum: None,
                chain: 0,
                slot: Some(0),
            };
            assert_eq!(session.rack_hosted_id(device, address), None);
            let manifest = session.document().manifest();
            let samples =
                |track: usize| &manifest["tracks"][track]["instrument"]["rackGrainSamples"];
            if kind == DeviceKind::Instrument {
                assert_eq!(manifest["tracks"][at]["instrument"]["kind"], code);
                assert!(samples(0).is_array());
                assert_eq!(
                    samples(at)[0]["ndmsPreparedSample"]["digest"],
                    samples(0)[0]["ndmsPreparedSample"]["digest"]
                );
            }
        };
        check(session);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        let bundle = root.path().join("reloaded.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        check(&ProjectSession::new(
            ProjectDocument::open(&bundle).unwrap(),
        ));
        assert_eq!(fs::read(&file).unwrap(), data);
        app.stop_mcp();
    }
}

#[test]
fn f2254_withdrawn_reviews_and_damaged_racks_change_neither_library_nor_project() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = rack_document(ndms_racks::RackKind::Audio);
    let mut app = start(&ctx, root.path(), "library", document);
    let track = json!(app.workspace.as_ref().unwrap().session.track_id(0).unwrap());
    let file = root.path().join("browser/settings.json");
    let args = json!({"trackId":track,"deviceIndex":0,"displayName":"Synthetic rack"});
    let withdraw = |app: &mut crate::Desktop, step: &dyn Fn(&mut crate::Desktop)| {
        app.mcp.host.presets.review = true;
        let reply = call(app, &ctx, "save_preset", args.clone(), |app| {
            if app.mcp.host.presets.pending.is_some() {
                step(app);
                let _ = ctx.run(egui::RawInput::default(), |ctx| app.mcp_reviews(ctx));
                assert!(app.mcp.host.presets.pending.is_none());
            }
        });
        assert_eq!(reply["result"]["isError"], true, "{reply}");
    };
    withdraw(&mut app, &|app| app.mcp.host.presets.review = false);
    withdraw(&mut app, &|app| {
        let session = &mut app.workspace.as_mut().unwrap().session;
        let create = Command::CreateInstrumentTrack { kind: 9 };
        session.apply(session.stamp(), &[create]).unwrap();
    });
    assert!(!file.exists());

    assert_eq!(
        result(&save(&mut app, &ctx, 0, "Synthetic rack", "Save preset")),
        true
    );
    let mut stored: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let intact = stored["presets"][0].clone();
    for (name, state) in [("Truncated", "TlJL"), ("Not a rack", "AAAA")] {
        let mut damaged = intact.clone();
        damaged["name"] = json!(name);
        damaged["rack"]["state"] = json!(state);
        stored["presets"].as_array_mut().unwrap().push(damaged);
    }
    let bytes = serde_json::to_vec(&stored).unwrap();
    fs::write(&file, &bytes).unwrap();
    reopen(&mut app, root.path());
    app.mcp.host.presets.share = true;
    app.mcp.host.presets.include_data = true;
    let listed = list(&mut app, &ctx);
    assert_eq!(listed.as_array().unwrap().len(), 3);
    let session = &app.workspace.as_ref().unwrap().session;
    let (stamp, manifest) = (session.stamp(), session.document().manifest().clone());
    for damaged in [1, 2] {
        let warning = apply(&mut app, &ctx, &listed[damaged]["path"], track.clone());
        assert_ne!(warning, "");
    }
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(apply(&mut app, &ctx, &listed[0]["path"], track.clone()), "");
    assert_eq!(fs::read(&file).unwrap(), bytes);

    app.mcp.host.presets.share = false;
    assert_disabled(&call(
        &mut app,
        &ctx,
        "apply_user_preset",
        json!({"path":listed[0]["path"],"targetTrackId":track}),
        |_| {},
    ));
}

#[test]
fn f2254_hosted_presets_save_the_project_state_and_wait_for_plugin_approval() {
    use ndms_session::{PluginId, TrackKind};

    let synth = PluginId::Vst3(*b"NDMSTESTNOTEV3T1");
    for (kind, index, plugin_id, label) in [
        (
            DeviceKind::Audio,
            Some(0),
            PluginId::Vst2(0x4e44_4732),
            "plugin-effect",
        ),
        (DeviceKind::Instrument, None, synth, "plugin-instrument"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = start(&ctx, root.path(), "library,plugins", ProjectDocument::new());
        let session = &mut app.workspace.as_mut().unwrap().session;
        let reservation = session.reserve_track();
        let track = reservation.id();
        let instrument = kind == DeviceKind::Instrument;
        let create = Command::CreateReservedTrack {
            reservation,
            kind: if instrument {
                TrackKind::Instrument
            } else {
                TrackKind::Audio
            },
            name: "Hosted".into(),
        };
        let insert = Command::ApplyHostedPreset {
            track,
            index,
            existing: None,
            plugin_id,
            plugin_name: "Fixture".into(),
            preset_name: "Loaded".into(),
            bytes: vec![0, 128, 254],
        };
        session.apply(session.stamp(), &[create, insert]).unwrap();
        let (stamp, manifest) = (session.stamp(), session.document().manifest().clone());
        let file = root.path().join("browser/settings.json");
        let address = if instrument { -1 } else { 0 };
        app.mcp.host.presets.review = true;
        assert_declined(&save(&mut app, &ctx, address, "Hosted sound", "Deny"));
        assert!(!file.exists());
        let saved = save(&mut app, &ctx, address, "Hosted sound", "Save preset");
        assert_eq!(result(&saved), true);
        reopen(&mut app, root.path());
        let (name, state) = app.browser.plugin_presets(plugin_id, kind).next().unwrap();
        assert_eq!(
            (name, state.as_bytes()),
            ("Hosted sound", &[0, 128, 254][..])
        );
        app.mcp.host.presets.share = true;
        assert_eq!(list(&mut app, &ctx), json!([]));
        app.mcp.host.presets.include_data = true;
        let listed = list(&mut app, &ctx);
        let path = &listed[0]["path"];
        assert_eq!(
            listed,
            json!([{"path":path,"displayName":"Hosted sound","type":label}])
        );
        let refused = apply(&mut app, &ctx, path, json!(track));
        assert!(
            refused.as_str().unwrap().contains("has not shared"),
            "{refused}"
        );
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &manifest);
    }
}

#[test]
fn f2254_sampler_and_twin_presets_restore_the_source_and_patterns() {
    use ndms_project::PreparedAudio;
    use ndms_session::twin::{TwinEdit, TwinStep};

    for kind in [1, 18] {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = start(&ctx, root.path(), "library", ProjectDocument::new());
        let session = &mut app.workspace.as_mut().unwrap().session;
        let create = Command::CreateInstrumentTrack { kind };
        session.apply(session.stamp(), &[create]).unwrap();
        let track = session.track_id(0).unwrap();
        let edit = if kind == 1 {
            let audio = ndms_media::Audio {
                sample_rate: 44_100,
                frames: (0..4096)
                    .map(|i| [((i % 73) as f32 - 36.) / 50., -0.25])
                    .collect(),
            };
            let asset = PreparedAudio::stage(Arc::new(audio), 2).unwrap();
            let sampler = SampleInstrumentKind::Sampler;
            Command::load_instrument_sample(track, sampler, asset, 43, "Sample 8".into())
        } else {
            Command::EditTwin {
                track,
                edit: TwinEdit::ReplacePattern {
                    pattern: 7,
                    steps: vec![TwinStep {
                        notes: vec![1],
                        velocity: 12,
                        gate: 20,
                    }],
                    play: true,
                },
            }
        };
        session.apply(session.stamp(), &[edit]).unwrap();
        let original = session.document().manifest().clone();
        app.mcp.host.presets.review = true;
        let saved = save(&mut app, &ctx, -1, "Own sound", "Save preset");
        assert_eq!(result(&saved), true, "{kind}");
        reopen(&mut app, root.path());
        app.mcp.host.presets.share = true;
        assert_eq!(list(&mut app, &ctx), json!([]));
        app.mcp.host.presets.include_data = true;
        let listed = list(&mut app, &ctx);
        assert_eq!(listed[0]["type"], "builtin-instrument");
        assert_eq!(apply(&mut app, &ctx, &listed[0]["path"], json!(0)), "");
        let session = &mut app.workspace.as_mut().unwrap().session;
        let check = |session: &ProjectSession| {
            let [from, to] = [0, 1].map(|index| session.track_id(index).unwrap());
            if kind == 1 {
                let read = |track| {
                    let info = session
                        .sample_instrument_info(track, SampleInstrumentKind::Sampler)
                        .unwrap()
                        .unwrap();
                    (
                        info.name.clone(),
                        info.frames,
                        info.channels,
                        info.sample_rate,
                    )
                };
                assert_eq!(read(to), read(from));
                assert_eq!(
                    session.sampler_editor_program(to).unwrap(),
                    session.sampler_editor_program(from).unwrap()
                );
                let tracks = &session.document().manifest()["tracks"];
                assert_eq!(tracks[1]["instrument"]["sampler"]["rootNote"], 43);
                let digest = |index: usize| {
                    let sampler = &tracks[index]["instrument"]["sampler"];
                    sampler["ndmsPreparedSample"]["digest"].clone()
                };
                assert!(digest(0).is_array());
                assert_eq!(digest(1), digest(0));
            } else {
                let pattern = session.twin_pattern(from, 7).unwrap();
                assert_eq!(session.twin_pattern(to, 7).unwrap(), pattern);
                assert_ne!(session.twin_pattern(to, 6).unwrap(), pattern);
            }
        };
        check(session);
        let after = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        let bundle = root.path().join("reloaded.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        check(&ProjectSession::new(
            ProjectDocument::open(&bundle).unwrap(),
        ));
    }
}

/// The band names of an EQ, a Fusion state, a Mosaic program or a Custom device on track `at`.
fn device_data(session: &ProjectSession, kind: DeviceKind, builtin: i32, at: usize) -> Value {
    use ndms_session::preset::{CustomPreset, MosaicPreset, capture_effect_state};
    let track = session.track_id(0).unwrap();
    let (track, index) = if kind == DeviceKind::Instrument {
        (session.track_id(at).unwrap(), 0)
    } else {
        (track, at)
    };
    if matches!((kind, builtin), (_, 28 | 7 | 20)) {
        let custom = CustomPreset::capture(session, track, kind, index).unwrap();
        json!([custom.state, custom.scripts, custom.samples])
    } else if builtin == 17 {
        let mosaic = MosaicPreset::capture(session, track).unwrap().unwrap();
        json!([mosaic.program, mosaic.samples])
    } else {
        json!(
            capture_effect_state(session, track, index)
                .unwrap()
                .to_vec()
        )
    }
}

#[test]
fn state_presets_need_data_consent_and_restore_in_one_edit() {
    use ndms_project::PreparedAudio;

    let mut labels = b"NEQ1".to_vec();
    labels.extend([3, 0, b'M', b'u', b'd', 0, 0]);
    labels.resize(4 + 7 + 7 * 4, 0);
    let audio = "export default device({params:{g:percent(25)},process(l,r){return [l*g,r*g];}});";
    let midi = "export default device({kind:'midi',onNote(n){send(n);}});";
    let synth = "export default device({kind:'instrument',params:{g:percent(25)},voice:{process(){return [g,g];}}});";
    let bands = "The preset includes the band names and notes.";
    let script = "The preset includes the Custom script and samples.";
    for (kind, builtin, wire, review, source) in [
        (DeviceKind::Audio, 0, "builtin-effect", bands, ""),
        (DeviceKind::Audio, 13, "builtin-effect", bands, ""),
        (
            DeviceKind::Audio,
            29,
            "builtin-effect",
            "The preset includes the Fusion state.",
            "",
        ),
        (
            DeviceKind::Instrument,
            17,
            "builtin-instrument",
            "The preset includes the Mosaic program and samples.",
            "",
        ),
        (DeviceKind::Audio, 28, "builtin-effect", script, audio),
        (DeviceKind::Midi, 7, "builtin-midi-effect", script, midi),
        (
            DeviceKind::Instrument,
            20,
            "builtin-instrument",
            script,
            synth,
        ),
    ] {
        let label = format!("{kind:?} {builtin}");
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut document = ProjectDocument::new();
        if matches!(builtin, 0 | 13 | 29) {
            let state = if builtin == 29 {
                b"fusion"
            } else {
                &labels[..]
            };
            let (next, reference) = document.with_plugin_state(state).unwrap();
            document = next
                .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,
                    "devices":[{"builtinKind":builtin,"state":reference}]}]}))
                .unwrap();
        }
        let mut app = start(&ctx, root.path(), "library", document);
        let session = &mut app.workspace.as_mut().unwrap().session;
        if session.track_id(0).is_none() {
            let create = Command::CreateInstrumentTrack {
                kind: if builtin == 17 { 17 } else { 0 },
            };
            session.apply(session.stamp(), &[create]).unwrap();
        }
        let track = session.track_id(0).unwrap();
        if builtin == 17 {
            let tone = ndms_media::Audio {
                sample_rate: 48_000,
                frames: (0..480).map(|i| [(i % 96) as f32 / 200.; 2]).collect(),
            };
            let sample = PreparedAudio::stage(Arc::new(tone), 1).unwrap();
            let program =
                "mosaic 1\nname Synthetic\nfile bundleSample:0\ngroup\nzone f=0 root=60\n";
            let preset = ndms_session::PreparedFactoryMosaicPreset::from_import(
                program.into(),
                vec![sample],
                vec![],
            )
            .unwrap();
            let load = Command::LoadFactoryMosaicPreset {
                track,
                chain: None,
                preset,
            };
            session.apply(session.stamp(), &[load]).unwrap();
        } else if !source.is_empty() {
            let remove = Command::RemoveDevice {
                device: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
            };
            let insert = Command::InsertCustomDevice {
                track: Some(track),
                kind,
                index: 0,
                source: source.into(),
                samples: vec![],
            };
            let edits = [remove, insert];
            let edits = &edits[usize::from(kind != DeviceKind::Instrument)..];
            session.apply(session.stamp(), edits).unwrap();
        }
        let original = session.document().manifest().clone();
        let index = match kind {
            DeviceKind::Audio => 0,
            DeviceKind::Midi => -1000,
            DeviceKind::Instrument => -1,
        };
        let request = ndms_mcp::PresetSave {
            track,
            kind,
            index: 0,
            display_name: "Own state".into(),
        };
        assert_eq!(
            BrowserState::mcp_preset_data(session, &request),
            Some(review),
            "{label}"
        );
        app.mcp.host.presets.review = true;
        assert_declined(&save(&mut app, &ctx, index, "Own state", "Deny"));
        let saved = save(&mut app, &ctx, index, "Own state", "Save preset");
        assert_eq!(result(&saved), true, "{label}");
        reopen(&mut app, root.path());
        app.mcp.host.presets.share = true;
        assert_eq!(list(&mut app, &ctx), json!([]), "{label}");
        app.mcp.host.presets.include_data = true;
        let listed = list(&mut app, &ctx);
        assert_eq!(listed[0]["type"], wire, "{label}");
        let target = if kind == DeviceKind::Instrument {
            json!(0)
        } else {
            json!(track)
        };
        assert_eq!(
            apply(&mut app, &ctx, &listed[0]["path"], target),
            "",
            "{label}"
        );
        let session = &mut app.workspace.as_mut().unwrap().session;
        let mut expected = device_data(session, kind, builtin, 0);
        assert_ne!(expected, json!([]), "{label}");
        if builtin == 29 {
            // Like Nota's engine, an applied preset leaves no Fusion state on the device.
            expected = json!([]);
        }
        assert_eq!(device_data(session, kind, builtin, 1), expected, "{label}");
        let after = session.document().manifest().clone();
        // A Custom script from a preset stays off until the owner approves it.
        assert!(!after.to_string().contains("ndmsCustomProgram"), "{label}");
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original, "{label}");
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after, "{label}");
        let bundle = root.path().join("reloaded.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        assert_eq!(
            device_data(&reopened, kind, builtin, 1),
            expected,
            "{label}"
        );
    }
}

#[test]
fn f2254_the_owner_review_names_the_master_and_the_preset_applies_there() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = start(&ctx, root.path(), "library", ProjectDocument::new());
    let session = &mut app.workspace.as_mut().unwrap().session;
    let insert = Command::AppendMasterBuiltinEffect {
        kind: 4,
        preset: None,
    };
    session.apply(session.stamp(), &[insert]).unwrap();
    let value = Command::SetDeviceParameter {
        device: session.master_audio_device_id(0).unwrap(),
        index: 0,
        value: 6.0,
    };
    session.apply(session.stamp(), &[value]).unwrap();
    app.mcp.host.presets.review = true;
    let args = |index: i32| json!({"trackId":0,"deviceIndex":index,"displayName":"Master sound"});
    let review = |app: &mut crate::Desktop, index, decision: &str| {
        let mut named = false;
        let reply = call(app, &ctx, "save_preset", args(index), |app| {
            if app.mcp.host.presets.pending.is_none() {
                return;
            }
            ctx.enable_accesskit();
            let frame = ctx.run(Default::default(), |ctx| app.mcp_reviews(ctx));
            let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
            named |= nodes.iter().any(|(_, node)| {
                [node.label(), node.value()].contains(&Some("Audio effect 1 on Master"))
            });
            click_review(app, &ctx, decision);
        });
        (reply, named)
    };
    let (denied, named) = review(&mut app, 0, "Deny");
    assert_declined(&denied);
    assert!(named);
    // The Master has no instrument and no MIDI effects.
    for index in [-1, -1000, 1] {
        let (reply, _) = review(&mut app, index, "Save preset");
        assert_eq!(result(&reply), false);
    }
    let (saved, _) = review(&mut app, 0, "Save preset");
    assert_eq!(result(&saved), true);
    app.mcp.host.presets.share = true;
    let path = list(&mut app, &ctx)[0]["path"].clone();
    assert_eq!(apply(&mut app, &ctx, &path, json!(0)), "");
    let session = &app.workspace.as_ref().unwrap().session;
    let devices = session.document().manifest()["master"]["devices"]
        .as_array()
        .unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[1]["params"][0], 6.0);
}
