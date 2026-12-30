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

mod refused;

use refused::refused;
use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::{ProjectSession, twin::TwinPart};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 1, "instrument": {"kind": 18}},
        {"type": 1, "instrument": {"kind": 18, "pluginId": "synthetic.hosted"}},
        {"type": 0},
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn execute(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    let run = host.prepare(session, source, json!({})).unwrap();
    host.execute(run, cancel)
}

#[test]
fn pattern_and_route_tools_follow_staged_order_and_commit_one_undo() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session();
    let original = session.document().manifest().clone();
    let twin = session.track_id(0).unwrap();
    let staged = execute(&host, &session, r#"
        tool({can: 'change', run() {
            const [twin, hosted] = nota.get_overview().tracks;
            const trackId = twin.id;
            const before = nota.get_twin_pattern({trackId});
            nota.move_track({trackId, toIndex: 2});
            const set = nota.set_twin_pattern({trackId, pattern: 8, rows: 'C4 Eb4:96:tie | . | G4'});
            const read = nota.get_twin_pattern({trackId, pattern: 8});
            const other = nota.get_twin_pattern({trackId, pattern: 1});
            const route = {trackId, source: 'lfo 1', destination: 'Pitch', depthA: -25};
            const first = nota.set_twin_route(route);
            const second = nota.set_twin_route({...route, depthB: 75});
            const cleared = nota.set_twin_route({trackId, slot: 7, remove: true});
            const reused = nota.set_twin_route({...route, source: 'Key'});
            const part = nota.copy_twin_part({trackId, edit: 'lower_to_upper'});
            const otherRoute = nota.set_twin_route({...route, part: 'up', slot: 64});
            const next = nota.set_twin_route({...route, part: 'up'});
            const morph = nota.set_twin_morph_side({trackId, side: 'a', part: 'up', values: 'ldcut=.25, o1coarse=.5, sync=1'});
            const side = nota.copy_twin_side({trackId, edit: 'a_to_b', part: 'up'});
            const fields = Object.keys(nota.describe('set_twin_route').properties);
            const safety = Object.fromEntries(nota.list().filter(t => t.name.includes('twin'))
                .map(({name, safety}) => [name, safety]));
            const unavailable = nota.get_twin_pattern({trackId: hosted.id});
            return {before: before.sequencerOn, set, read, other: other.sequencerOn,
                unavailable, first, second, cleared, reused, part, otherRoute, next, side, morph, fields, safety,
                exposed: ['twins', 'state', 'patterns'].some(key => key in twin)};
        }});
    "#, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(staged.destructive_operations().is_empty());
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "before": false,
            "set": "pattern 8: 3 steps",
            "read": {
                "pattern": 8, "length": 3, "rows": ["C4 D#4:96:tie", ".", "G4:100:50%"],
                "motionLanes": [], "sequencerOn": true, "kind": "sequencer",
            },
            "other": true,
            "unavailable": null,
            "first": "slot 7: LFO 1 → Pitch (A -25%, B -25%)",
            "second": "slot 8: LFO 1 → Pitch (A -25%, B 75%)",
            "cleared": "slot 7: removed",
            "reused": "slot 7: Key → Pitch (A -25%, B -25%)",
            "part": "lower_to_upper: 490 params",
            "otherRoute": "slot 64: LFO 1 → Pitch (A -25%, B -25%)",
            "next": "slot 9: LFO 1 → Pitch (A -25%, B -25%)",
            "side": "a_to_b: 173 params",
            "morph": "side A: ldcut=25%, o1coarse=25, sync=2",
            "fields": ["depthA", "depthB", "destination", "part", "remove", "slot", "source", "trackId"],
            "safety": {
                "get_twin_pattern": "read", "set_twin_pattern": "change", "twin_pattern_to_clip": "change",
                "set_twin_route": "change", "copy_twin_side": "change", "copy_twin_part": "change",
                "set_twin_morph_side": "change",
            },
            "exposed": false,
        })
    );
    assert_eq!(session.track_id(2), Some(twin));
    assert_eq!(
        session.twin_pattern(twin, 7).unwrap().steps[0].notes,
        [60, 63]
    );
    assert_eq!(
        session
            .twin_routes(twin, TwinPart::Upper)
            .unwrap()
            .iter()
            .map(|route| route.slot)
            .collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6, 7, 8, 9, 64],
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
fn conversion_returns_the_appended_clip_index_and_rejects_stale_reads() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session();
    let set = execute(
        &host,
        &session,
        r#"
        tool({can: 'change', run() {
            const trackId = nota.get_overview().tracks[0].id;
            nota.set_twin_pattern({trackId, rows: 'C4:127:tie | C4:90:50% | .'});
        }});
    "#,
        &cancel,
    )
    .unwrap();
    host.commit(&mut session, set, &cancel).unwrap();
    let original = session.document().manifest().clone();
    let staged = execute(
        &host,
        &session,
        r#"
        tool({can: 'change', run() {
            const trackId = nota.get_overview().tracks[0].id;
            const first = nota.add_midi_clip({trackId, startBeat: 0, lengthBeats: 1});
            const clipIndex = nota.twin_pattern_to_clip({trackId, startBar: 3});
            const unavailable = nota.twin_pattern_to_clip({trackId, pattern: 0});
            const sequencerOn = nota.get_twin_pattern({trackId}).sequencerOn;
            const stale = [];
            for (const [name, args] of [
                ['get_clip_notes', {trackId, clipIndex}],
                ['list_automation', {trackId}],
                ['get_device_state', {device: {track: trackId, chain: 'instrument'}, raw: true}],
            ]) {
                try { nota[name](args); } catch (e) { stale.push(e.tool); }
            }
            return {first, clipIndex, unavailable, sequencerOn, stale};
        }});
    "#,
        &cancel,
    )
    .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "first": 0, "clipIndex": 1, "unavailable": -1, "sequencerOn": false,
            "stale": ["get_clip_notes", "list_automation", "get_device_state"],
        })
    );
    let clip = &session.document().manifest()["tracks"][0]["midiClips"][1];
    assert_eq!(clip["startBeat"], 8.0);
    assert_eq!(clip["lengthBeats"], 0.75);
    assert_eq!(
        clip["notes"],
        json!([{"pitch":60,"start":0.0,"length":0.375,"velocity":1.0}])
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn caught_rejections_abort_the_batch_without_changing_the_project() {
    let host = host();
    let cancel = Cancellation::default();
    let session = session();
    let initial = session.document().manifest().clone();
    for (access, call, error) in [
        (
            "read",
            "nota.set_twin_pattern({trackId, rows:'C4'})",
            "edit needs change capability",
        ),
        (
            "change",
            "nota.set_twin_pattern({trackId, rows:'Bogus'})",
            "invalid Twin edit",
        ),
        (
            "change",
            "nota.set_twin_pattern({trackId, rows:'C4', rack: 0})",
            "invalid Twin edit",
        ),
        (
            "change",
            "nota.set_twin_pattern({trackId: hosted, rows:'C4'})",
            "Twin changes require a top-level built-in Twin",
        ),
        (
            "change",
            "nota.set_twin_route({trackId, source:'Key', destination:'Pitch', depthA:Infinity})",
            "invalid Twin edit",
        ),
        (
            "change",
            "nota.set_device_params({device:{track:trackId, chain:'instrument'}, raw:[{id:'seq.on', value:1}]}); nota.twin_pattern_to_clip({trackId})",
            "Twin changes need a new script run after raw parameter edits",
        ),
        (
            "change",
            "nota.set_twin_route({trackId, source:'Key', destination:'Pitch'}); nota.set_device_params({device:{track:trackId, chain:'instrument'}, raw:[{id:'seq.on', value:0}]})",
            "invalid built-in device parameter edit",
        ),
    ] {
        let source = format!(
            r#"
            tool({{can: '{access}', run() {{
                const tracks = nota.get_overview().tracks;
                const trackId = tracks[0].id, hosted = tracks[1].id;
                try {{ {call}; }} catch (e) {{ if (e.name !== 'NotaError') throw e; }}
                return 'caught';
            }}}});
        "#
        );
        if access != "read" {
            let reason = refused(&source, |source| execute(&host, &session, source, &cancel));
            assert_eq!(reason, error, "{call}");
            continue;
        }
        match execute(&host, &session, &source, &cancel) {
            Err(ScriptError::Rejected(reason)) => assert_eq!(reason, error, "{call}"),
            Err(other) => panic!("{call}: {other:?}"),
            Ok(_) => panic!("{call}: unexpectedly staged"),
        }
        assert_eq!(session.document().manifest(), &initial);
        assert!(!session.can_undo());
    }
}

#[test]
fn new_twins_and_replaced_patterns_convert_in_one_run_across_tracks() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session();
    let original = session.document().manifest().clone();
    let staged = execute(&host, &session, r#"
        tool({can: 'change', run() {
            const first = nota.add_instrument_track({kind: 18});
            const second = nota.add_instrument_track({kind: 18});
            const trackId = first;
            const defaults = nota.get_twin_pattern({trackId});
            nota.set_twin_pattern({trackId, rows:'C4:127:tie | C4:96:50%'});
            nota.set_twin_pattern({trackId:second, pattern:2, rows:'G3:127:100%'});
            return {
                defaults: [defaults.length, defaults.rows.every(row => row === '.'), defaults.sequencerOn],
                clips: [nota.twin_pattern_to_clip({trackId, startBar:2}),
                    nota.twin_pattern_to_clip({trackId:second, pattern:2, startBar:3}),
                    nota.twin_pattern_to_clip({trackId, startBar:4})],
                playing: [nota.get_twin_pattern({trackId}).sequencerOn,
                    nota.get_twin_pattern({trackId:second, pattern:2}).sequencerOn]
            };
        }});
    "#, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &original);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "defaults":[16,true,false], "clips":[0,0,1], "playing":[false,false]
        })
    );
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 5);
    assert_eq!(tracks[3]["midiClips"][0]["startBeat"], 4.0);
    assert_eq!(tracks[3]["midiClips"][1]["startBeat"], 12.0);
    assert_eq!(
        tracks[3]["midiClips"][1]["notes"],
        json!([{"pitch":60,"start":0.0,"length":0.375,"velocity":1.0}])
    );
    assert_eq!(tracks[4]["midiClips"][0]["startBeat"], 8.0);
    assert_eq!(
        tracks[4]["midiClips"][0]["notes"],
        json!([{"pitch":55,"start":0.0,"length":0.25,"velocity":1.0}])
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
fn same_run_conversion_uses_the_replacement_notes_for_saved_split_layout() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session();
    let configure = execute(
        &host,
        &session,
        r#"
        tool({can:'change', run() {
            const track = nota.get_overview().tracks[0].id;
            nota.set_device_params({device:{track, chain:'instrument'}, raw:[{id:'mode',value:1}]});
        }});
    "#,
        &cancel,
    )
    .unwrap();
    host.commit(&mut session, configure, &cancel).unwrap();
    let staged = execute(
        &host,
        &session,
        r#"
        tool({can:'change', run() {
            const trackId = nota.get_overview().tracks[0].id;
            nota.set_twin_pattern({trackId, rows:'C4'});
            const blocked = nota.twin_pattern_to_clip({trackId});
            nota.set_twin_pattern({trackId, rows:'B3'});
            const converted = nota.twin_pattern_to_clip({trackId});
            const values = 'ldcut=.1, missing=1';
            return [blocked, converted, nota.set_twin_morph_side({trackId, side: 'b', values})];
        }});
    "#,
        &cancel,
    )
    .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    // The values that Nota understands stay (TwinTools.cs:109).
    let partial = "error: unknown or malformed: missing (set ldcut=10%)";
    assert_eq!(result.result, json!([-1, 0, partial]));
    let clips = session.document().manifest()["tracks"][0]["midiClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0]["notes"][0]["pitch"], 59);
}

#[test]
fn full_twin_matrix_returns_the_domain_result_and_keeps_valid_edits() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session();
    let original = session.document().manifest().clone();
    let twin = session.track_id(0).unwrap();
    let staged = execute(
        &host,
        &session,
        r#"
        tool({can:'change', run() {
            const trackId = nota.get_overview().tracks[0].id;
            const route = {trackId, source:'Key', destination:'Pitch'};
            for (let slot = 7; slot <= 64; ++slot) nota.set_twin_route({...route, slot});
            const full = nota.set_twin_route(route);
            nota.set_twin_pattern({trackId, rows:'D4', play:false});
            return full;
        }});
    "#,
        &cancel,
    )
    .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        "error: matrix full (64 routes) — remove one first"
    );
    assert_eq!(
        session.twin_routes(twin, TwinPart::Lower).unwrap().len(),
        64
    );
    assert_eq!(session.twin_pattern(twin, 0).unwrap().steps[0].notes, [62]);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
fn copied_part_state_is_available_when_setting_the_layout_in_the_same_run() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let configure = execute(
        &host,
        &session,
        r#"
        tool({can:'change', run() {
            const track = nota.get_overview().tracks[0].id;
            nota.set_device_params({device:{track, chain:'instrument'},
                raw:[{id:'lo.a.ldcut',value:.25},{id:'up.a.ldcut',value:.75}]});
        }});
    "#,
        &cancel,
    )
    .unwrap();
    host.commit(&mut session, configure, &cancel).unwrap();
    let original = session.document().manifest().clone();
    let staged = execute(
        &host,
        &session,
        r#"
        tool({can:'change', run() {
            const track = nota.get_overview().tracks[0].id;
            const device = {track, chain:'instrument'};
            const copied = nota.copy_twin_part({trackId:track, edit:'lower_to_upper'});
            const updated = nota.set_device_params({device, raw:[{id:'mode',value:.5}]});
            const value = id => updated.parameters.find(parameter => parameter.id === id).value;
            return [copied, value('mode'), value('up.a.ldcut')];
        }});
    "#,
        &cancel,
    )
    .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!(["lower_to_upper: 490 params", 0.5, 0.25])
    );
    let snapshot = session.twin_parameters(track).unwrap();
    assert_eq!(snapshot[0], 0.5);
    let cutoff = ndms_session::builtin_instrument_parameter_index(18, "up.a.ldcut").unwrap();
    assert_eq!(snapshot[cutoff], 0.25);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
}
