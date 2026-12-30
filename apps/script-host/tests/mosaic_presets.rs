// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

mod common;
mod refused;

use refused::refused;
use std::{fs, path::Path};

use ndms_project::ProjectDocument;
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun, review_bundle_script,
};
use ndms_session::{Command, ProjectSession, SessionError, TrackKind};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    host.execute(host.prepare(session, source, json!({})).unwrap(), cancel)
}

#[test]
fn mosaic_catalog_is_builtin_only_and_matches_the_nota_order_and_shape() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let start = session.stamp();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'read', run() {
            const names = ['list_mosaic_presets', 'load_mosaic_preset', 'scan_sample_packs',
                'set_loop_record_mode', 'import_sfz', 'import_sf2'];
            const catalog = nota.list();
            let badArgument;
            try { nota.list_mosaic_presets({path: 'synthetic.wav'}); }
            catch (error) { badArgument = [error.name, error.tool]; }
            return {
                rows: nota.list_mosaic_presets(),
                safety: names.map(name => catalog.find(row => row.name === name)?.safety ?? typeof nota[name]),
                ids: Object.keys(nota.describe('load_mosaic_preset').properties).sort(),
                badArgument,
            };
        }});
    "#;
    assert!(matches!(
        host.prepare(&session, source, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    let run = stage(&host, &session, source, &cancel).unwrap();
    let result = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(result.stamp, start);
    assert!(!session.can_undo());
    let rows = [
        ("Init", ""),
        ("Felt Piano", "Keys"),
        ("Felt Piano Soft", "Keys"),
        ("Felt Piano Bright", "Keys"),
        ("Music Box", "Keys"),
        ("Glass Mallets", "Mallets & Plucks"),
        ("Nylon Guitar", "Mallets & Plucks"),
        ("Brass Pluck", "Mallets & Plucks"),
        ("Brass Lead", "Mallets & Plucks"),
        ("Warm Pad", "Pads"),
        ("Warm Pad Filtered", "Pads"),
    ]
    .map(|(name, folder)| json!({"name":name,"kind":"factory","folder":folder}));
    assert_eq!(
        result.result,
        json!({
            "rows": rows,
            "safety": ["read", "change", "undefined", "undefined", "undefined", "undefined"],
            "ids": ["chain", "folder", "name", "trackId"],
            "badArgument": ["NotaError", "list_mosaic_presets"],
        }),
    );
}

#[test]
fn mosaic_factory_loads_top_level_and_rack_targets_in_one_undo_step() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run() {
            const audio = nota.add_audio_track();
            const track = nota.load_mosaic_preset({
                name: 'mUsIc BoX', trackId: audio, folder: 'ignored for factory',
            });
            const device = {track, chain: 'instrument'};
            const release = () => Math.round(100 * nota.get_device_state({device, raw:true})
                .parameters.find(row => row.id === 'release').value);
            const before = release();
            const init = nota.load_mosaic_preset({name: 'Init', trackId: track});
            const summary = nota.set_mosaic_group({trackId:track, group:0, name:'Synthetic edit'});
            const rack = nota.add_instrument_track({kind:3});
            const empty = nota.load_mosaic_preset({name:'Warm Pad', trackId:rack, chain:0});
            nota.add_rack_chain({trackId:rack, instrumentKind:17});
            const chain = nota.load_mosaic_preset({name:'Warm Pad', trackId:rack, chain:0});
            const missing = [
                nota.load_mosaic_preset({name:'Missing', trackId:track}),
                nota.load_mosaic_preset({name:'/synthetic/not-a-preset.sfz'}),
                nota.load_mosaic_preset({name:'Init', trackId:rack, chain:1}),
                nota.load_mosaic_preset({name:'Init', trackId:track, chain:0}),
            ];
            return {
                kinds: nota.get_overview().tracks.map(row => row.instrumentKind),
                ids: [audio, track, rack],
                matched: [init === track, chain === rack],
                before, after:release(), summary, empty, missing,
            };
        }});
    "#;
    let run = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.document().sample_files().count(), 0);
    let result = host.commit(&mut session, run, &cancel).unwrap();
    let ids: Vec<_> = (0..3).map(|i| session.track_id(i).unwrap()).collect();
    assert_eq!(result.result["ids"], json!(ids));
    assert_eq!(result.result["matched"], json!([true, true]));
    assert_eq!(result.result["kinds"], json!([-1, 17, 3]));
    assert_eq!(result.result["before"], 78);
    assert_ne!(result.result["after"], 78);
    assert_eq!(result.result["summary"], "10 roots · rr 2");
    assert_eq!(result.result["empty"], -1);
    assert_eq!(result.result["missing"], json!([-1, -1, -1, -1]));

    let after = session.document().manifest().clone();
    let mut private_assets = Vec::new();
    for (index, expected) in [(1, 20), (2, 5)] {
        let assets = after["tracks"][index]["instrument"]["mosaicSamples"]
            .as_array()
            .unwrap();
        assert_eq!(assets.len(), expected);
        for asset in assets {
            let path = session
                .document()
                .resolve_sample(asset["sample"].as_str().unwrap())
                .unwrap();
            assert!(path.is_file());
            private_assets.push(path);
        }
    }
    let undone = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.document().sample_files().count(), 0);
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(session.track_id(1), Some(ids[1]));
    assert!(private_assets.iter().all(|path| path.is_file()));
}

// The ids follow FactoryPresetCatalog.cs:1063-1080 of Nota at ea4778c2.
#[test]
fn factory_preset_ids_apply_mosaic_sounds_with_their_samples() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run() {
            const sounds = nota.list_factory_presets().filter(row => row.id.startsWith('mosaic/'));
            const replies = [nota.apply_factory_preset({id:'mosaic/Music Box'})];
            const trackId = nota.get_overview().tracks.at(-1).id;
            const device = {track:trackId, chain:'instrument'};
            const release = () => Math.round(100 * nota.get_device_state({device, raw:true})
                .parameters.find(row => row.id === 'release').value);
            const tag = () => nota.read_preset_state({trackId, deviceIndex:-1});
            const added = [release(), tag().id];
            replies.push(nota.apply_factory_preset_in_place(
                {id:'mosaic/Warm Pad', trackId, deviceIndex:-1}));
            const other = nota.add_instrument_track({kind:2});
            replies.push(nota.apply_factory_preset_in_place(
                {id:'mosaic/Warm Pad', trackId:other, deviceIndex:-1}));
            replies.push(nota.apply_factory_preset({id:'mosaic/Missing'}));
            const summary = nota.set_mosaic_group({trackId, group:0, name:'Pad'});
            return {sounds:sounds.length, replies, added, replaced:release(), tag:tag(), summary};
        }});
    "#;
    let run = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, run, &cancel).unwrap();
    let value = &result.result;
    assert_eq!(value["sounds"], 11);
    assert_eq!(
        value["replies"],
        json!([
            "",
            "",
            "Preset needs a matching built-in device.",
            "Unknown factory preset."
        ])
    );
    assert_eq!(value["added"], json!([78, ""]));
    assert_ne!(value["replaced"], 78);
    assert_eq!(
        value["tag"],
        json!({"id":"mosaic/Warm Pad","name":"Warm Pad","modified":false})
    );
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(track["name"], "mosaic");
    assert_eq!(track["instrument"]["kind"], 17);
    let samples = track["instrument"]["mosaicSamples"].as_array().unwrap();
    assert_eq!(samples.len(), 5);
    for sample in samples {
        let path = session
            .document()
            .resolve_sample(sample["sample"].as_str().unwrap())
            .unwrap();
        assert!(path.is_file());
    }
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);

    let direct = "nota.apply_factory_preset({id:'mosaic/Warm Pad'});";
    assert!(stage(&host, &session, direct, &cancel).is_err());
}

#[test]
fn mosaic_factory_errors_cancellation_and_stale_runs_leave_no_partial_edit() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();

    for source in [
        r#"tool({can:'read', run(){
            try { nota.load_mosaic_preset({name:'Music Box'}); } catch {}
        }});"#,
        r#"tool({can:'change', run(){
            nota.load_mosaic_preset({name:'Warm Pad'});
            try { nota.load_mosaic_preset({name:'Init', trackId: NaN}); } catch {}
        }});"#,
        r#"tool({can:'change', run(){
            nota.load_mosaic_preset({name:'Warm Pad'});
            try { nota.load_mosaic_preset({name:'Init', path:'synthetic.wav'}); } catch {}
        }});"#,
        r#"tool({can:'change', run(){
            for (let i = 0; i < 3; i++) nota.load_mosaic_preset({name:'Warm Pad'});
        }});"#,
    ] {
        if source.contains("try") {
            refused(source, |source| stage(&host, &session, source, &cancel));
            continue;
        }
        assert!(matches!(
            stage(&host, &session, source, &cancel),
            Err(ScriptError::Rejected(_))
        ));
    }
    let mixed = r#"tool({can:'change', run(){
        nota.load_mosaic_preset({name:'Warm Pad'});
        nota.set_loop({enabled:true,startBeat:5,endBeat:4});
    }});"#;
    // The script can handle this error (CatalogBridge.cs 176-186).
    assert!(matches!(
        stage(&host, &session, mixed, &cancel),
        Err(ScriptError::Rejected(_))
    ));

    const LOAD: &str =
        "tool({can:'change',run(){return nota.load_mosaic_preset({name:'Warm Pad'});}});";
    let cancelled = Cancellation::default();
    let run = stage(&host, &session, LOAD, &cancelled).unwrap();
    cancelled.cancel();
    assert!(matches!(
        host.commit(&mut session, run, &cancelled),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.document().sample_files().count(), 0);
    assert!(!session.can_undo());

    let run = stage(&host, &session, LOAD, &cancel).unwrap();
    let intervening = session
        .apply(
            stamp,
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Concurrent synthetic edit".into(),
            }],
        )
        .unwrap();
    let current = session.document().manifest().clone();
    assert!(matches!(
        host.commit(&mut session, run, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.stamp(), intervening);
    assert_eq!(session.document().manifest(), &current);
    assert_eq!(session.document().sample_files().count(), 0);
}

#[test]
fn discarded_factory_tracks_release_new_project_assets() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let cancel = Cancellation::default();
    let run = stage(
        &host,
        &session,
        r#"tool({can:'destroy', run(){
            const trackId = nota.load_mosaic_preset({name:'Warm Pad'});
            nota.remove_track({trackId});
            nota.set_tempo({bpm:112});
        }});"#,
        &cancel,
    )
    .unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, run, &cancel)
        .unwrap();
    assert_eq!(session.stamp(), result.stamp);
    assert_eq!(session.document().manifest()["transport"]["bpm"], 112.);
    assert!(session.track_id(0).is_none());
    assert_eq!(session.document().sample_files().count(), 0);
    assert_eq!(session.document().staged_plugin_states().count(), 0);
}

#[test]
fn published_runs_and_listeners_get_the_catalog_without_the_loader() {
    let host = host();
    let cancel = Cancellation::default();
    let bundle = tempfile::tempdir().unwrap();
    fs::create_dir(bundle.path().join("scripting")).unwrap();
    fs::write(
        bundle.path().join("scripting/item.js"),
        r#"
        function available() {
            let hidden;
            try { nota.describe('load_mosaic_preset'); }
            catch (error) { hidden = error.tool === 'load_mosaic_preset'; }
            return hidden && typeof nota.load_mosaic_preset === 'undefined'
                && !nota.list().some(row => row.name === 'load_mosaic_preset')
                && nota.list_mosaic_presets().some(row => row.name === 'Felt Piano');
        }
        on('beat', () => log(available()));
        tool({name:'Mosaic catalog check', can:'change', run:available});
        "#,
    )
    .unwrap();
    fs::write(
        bundle.path().join("project.json"),
        json!({"formatVersion":39,"tracks":[],
            "scripting":{"items":[{"kind":"script","id":"synthetic","file":"scripting/item.js",
                "name":"Synthetic","enabled":true}]}})
        .to_string(),
    )
    .unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(bundle.path()).unwrap());
    let stamp = session.stamp();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let inspected = host.prepare_bundle_inspection(&session, &review).unwrap();
    let inspected = host
        .finish_inspection(host.execute(inspected, &cancel).unwrap(), &cancel)
        .unwrap();
    let published = host
        .prepare_published_tool(
            &session,
            &review,
            inspected.tool.as_ref().unwrap(),
            json!({}),
        )
        .unwrap();
    let published = host.execute(published, &cancel).unwrap();
    let result = host.commit(&mut session, published, &cancel).unwrap();
    assert_eq!(result.result, json!(true));

    let mut listener = host.start_listeners(&session, &review, &inspected).unwrap();
    let staged = common::in_time(|| {
        let event = listener
            .prepare_event(&host, &session, "beat", json!({"beat":1}))
            .unwrap()
            .unwrap();
        host.execute(event, listener.cancellation())
    })
    .unwrap();
    let result = listener.apply_event(&host, &mut session, staged).unwrap();
    assert_eq!(result.log, ["true"]);
    assert_eq!(session.stamp(), stamp);
    assert!(session.track_id(0).is_none());
}

fn stage_selected(
    host: &ScriptHost,
    session: &ProjectSession,
    operation: &'static str,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source)?);
    let run = host
        .prepare(session, source, json!({}))?
        .with_mosaic_import(operation, "0:4".into(), |cancelled| {
            let preset = ndms_session::factory_mosaic_presets()
                .iter()
                .find(|p| p.name == "Music Box")
                .unwrap();
            Ok((
                ndms_session::PreparedFactoryMosaicPreset::prepare(preset, cancelled)?,
                json!({"groups":1, "imported":20}),
            ))
        })?;
    host.execute(run, cancel)
}

#[test]
fn selected_instrument_is_direct_one_shot_confirmed_and_undoable_with_followup_edits() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"tool({can:'change',run(){
        if (typeof nota.import_sfz !== 'undefined' || nota.list().some(r => r.name === 'import_sfz'))
            throw Error("unselected import");
        const desc = nota.describe('import_sf2');
        const report = nota.import_sf2({path:'ndms-mosaic:selection',preset:'0:4'});
        const trackId = report.trackId;
        const edited = nota.set_mosaic_group({trackId, group:0, name:'Synthetic edit'});
        const volume = nota.get_device_state({device:{track:trackId, chain:'instrument'},raw:true})
            .parameters.find(row => row.id === 'release').value;
        return [report, edited, Math.round(volume * 100), desc.properties.path.description.includes('ndms-mosaic:selection')];
    }});"#;
    assert!(stage(&host, &session, source, &cancel).is_err());
    let run = stage_selected(&host, &session, "import_sf2", source, &cancel).unwrap();
    assert!(run.mosaic_destination().is_some());
    assert!(host.commit(&mut session, run, &cancel).is_err());
    assert_eq!(session.document().manifest(), &before);
    let run = stage_selected(&host, &session, "import_sf2", source, &cancel).unwrap();
    let (target, zones) = run.mosaic_destination().unwrap();
    assert_eq!(zones, 20);
    assert!(session.track_index(target).is_none());
    let track = u64::from(target);
    let result = host
        .commit_with_destroy_confirmation(&mut session, run, &cancel)
        .unwrap();
    assert_eq!(
        result.result,
        json!([{"trackId":track,"groups":1,"imported":20},"10 roots · rr 2",78,true])
    );
    let after = session.document().manifest().clone();
    assert_eq!(session.document().sample_files().count(), 20);
    let undo = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(undo).unwrap();
    assert_eq!(session.document().manifest(), &after);
    let replace = format!(
        r#"tool({{can:'change',run(){{
        return nota.import_sfz({{path:'ndms-mosaic:selection',trackId:{track}}}).trackId;
    }}}});"#
    );
    let run = stage_selected(&host, &session, "import_sfz", &replace, &cancel).unwrap();
    assert_eq!(run.mosaic_destination(), Some((target, 20)));
    let result = host
        .commit_with_destroy_confirmation(&mut session, run, &cancel)
        .unwrap();
    assert_eq!(result.result, json!(track));
    assert!(session.track_id(1).is_none());
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn selected_instrument_rejects_foreign_paths_selection_and_second_use_without_partial_edits() {
    let host = host();
    let session = ProjectSession::new(ProjectDocument::new());
    let before = session.document().manifest().clone();
    for body in [
        "nota.import_sf2({path:'/synthetic/path.sf2'});",
        "nota.import_sf2({path:'ndms-mosaic:selection',preset:'1:5'});",
        "nota.import_sf2({path:'ndms-mosaic:selection',trackId:nota.add_audio_track()});",
        "nota.import_sf2({path:'ndms-mosaic:selection'});nota.import_sf2({path:'ndms-mosaic:selection'});",
    ] {
        let source = format!("tool({{can:'change',run(){{nota.set_tempo({{bpm:119}});{body}}}}});");
        assert!(
            stage_selected(
                &host,
                &session,
                "import_sf2",
                &source,
                &Cancellation::default()
            )
            .is_err(),
            "{body}"
        );
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

#[test]
fn selected_instrument_also_supports_owner_run_plain_scripts_but_not_read_tools() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let cancel = Cancellation::default();
    let source = "nota.import_sfz({path:'ndms-mosaic:selection'});";
    let read = format!("tool({{can:'read',run(){{ {source} }}}});");
    assert!(stage_selected(&host, &session, "import_sfz", &read, &cancel).is_err());
    assert!(stage(&host, &session, source, &cancel).is_err());
    let run = stage_selected(&host, &session, "import_sfz", source, &cancel).unwrap();
    let (target, _) = run.mosaic_destination().unwrap();
    assert!(session.track_id(0).is_none());
    let result = host
        .commit_with_destroy_confirmation(&mut session, run, &cancel)
        .unwrap();
    assert_eq!(session.track_id(0), Some(target));
    session.undo(result.stamp).unwrap();
    assert!(session.track_id(0).is_none());
}

#[test]
fn f1273_scripts_cannot_pass_an_outside_preset_path_to_preset_loaders() {
    let dir = tempfile::tempdir().unwrap();
    let outside_wav = dir.path().join("secret.wav");
    std::fs::write(&outside_wav, b"RIFF").unwrap();
    let preset_path = dir.path().join("outside.notapreset");
    std::fs::write(
        &preset_path,
        serde_json::json!({
            "FormatVersion": 1,
            "DisplayName": "Outside",
            "Type": "builtin-instrument",
            "BuiltinKind": 17,
            "MosaicProgram": format!(
                "mosaic 1\nfile {}\ngroup\nzone f=0 root=60 klo=0 khi=127\n",
                outside_wav.display()
            ),
        })
        .to_string(),
    )
    .unwrap();
    let path_json = serde_json::to_string(&preset_path.to_string_lossy()).unwrap();

    let host = host();
    let session = ProjectSession::new(ProjectDocument::new());
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();

    for source in [
        format!("nota.apply_user_preset({{path:{path_json},targetTrackId:0}});"),
        format!("nota.load_mosaic_preset({{name:{path_json}}});"),
        format!("nota.load_mosaic_preset({{name:'Outside',folder:{path_json}}});"),
    ] {
        assert!(
            stage(&host, &session, &source, &cancel).is_err(),
            "script should not load outside preset: {source}"
        );
    }
    assert_eq!(session.document().manifest(), &before);
}
