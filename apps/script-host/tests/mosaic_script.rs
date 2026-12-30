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
use std::{io::Write, path::Path};

use ndms_project::{ProjectDocument, StreamedAudio};
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::{Command, ProjectSession, SessionError, TrackId};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn execute(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    host.execute(host.prepare(session, source, json!({})).unwrap(), cancel)
}

fn project() -> (ProjectSession, TrackId) {
    let mut wav = tempfile::tempfile().unwrap();
    wav.write_all(b"RIFF\x2c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\x08\0\0\0\x00\x10\x00\x20\x00\x10\x00\x00")
        .unwrap();
    let sample = StreamedAudio::stage_wav(wav).unwrap().decode().unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":17}},
        {"type":1,"instrument":{"kind":17,"pluginId":"synthetic.hosted"}},
        {"type":0}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let id = session.track_id(0).unwrap();
    let (preview, _) = session
        .preview_mosaic_program(
            session.stamp(),
            Some(id),
            "Mosaic fixture",
            "mosaic 1\nsource sfz synthetic-source.sfz\nfile bundleSample:0\ngroup name=Original seq=2\nzone f=0 root=60 vlo=20 vhi=80\nzone f=0 root=65 klo=45 khi=62\n",
            vec![sample],
            &[("volume", 0.75)],
        )
        .unwrap();
    session.commit_preview(preview).unwrap();
    (session, id)
}

fn summary(session: &ProjectSession, track: TrackId) -> String {
    session
        .preview(session.stamp(), &[])
        .unwrap()
        .mosaic_program_summary(track)
        .unwrap()
}

#[test]
fn edits_use_staged_ordinals_and_keep_native_state_and_samples_together() {
    let host = host();
    let cancel = Cancellation::default();
    let (mut session, track) = project();
    let before = session.document().manifest().clone();
    let before_stamp = session.stamp();
    let snapshot = session.script_mosaic_snapshot(track, 128 * 1024).unwrap();
    for reference in ["synthetic-source.sfz", "bundleSample:", "Original"] {
        assert!(!snapshot.contains(reference));
    }
    let staged = execute(
        &host,
        &session,
        r#"
        tool({can: 'change', run() {
            const trackId = nota.get_overview().tracks[0].id;
            const device = {track: trackId, chain: 'instrument'};
            nota.move_track({trackId, toIndex: 2});
            const added = nota.set_mosaic_group({
                trackId, group: -1, name: 'Layer = 2', tuneCents: 2400,
                gainDb: -90, roundRobin: 999, roundRobinMode: ' No Repeat '
            });
            const removed = nota.set_mosaic_zone({trackId, zone: 0, remove: true});
            const fromNewOrdinal = nota.set_mosaic_zone({
                trackId, zone: 0, root: 'D♭4', keyLo: 'B5', keyHi: '48',
                velLo: 200, velHi: -4, group: 1, step: -2, loop: ' pInG ',
                release: true, tuneCents: -3000, gainDb: 50, pan: 3, crossfadeMs: 150,
                sampleFile: null, remove: null
            });
            const nulls = nota.set_mosaic_group({
                trackId, group: 1, name: null, gainDb: null, tuneCents: null,
                roundRobin: null, roundRobinMode: null
            });
            const read = () => nota.get_device_state({device, raw: true}).parameters[0].value;
            const rawBefore = read();
            nota.set_device_params({device, raw: [{index:0,value:0.5}]});
            const afterRaw = nota.set_mosaic_zone({trackId, zone:0, root:null, release:null});
            const targets = nota.list().filter(({name}) => name.startsWith('set_mosaic_'));
            const schema = nota.describe('set_mosaic_zone');
            return {added, removed, fromNewOrdinal, nulls, rawBefore, afterRaw, rawAfter:read(),
                contracts: targets.map(({name,safety}) => [name,safety]),
                types: [schema.properties.root.type, schema.properties.release.type],
                restricted: schema.properties.sampleFile.type === 'null' &&
                    schema.properties.sampleFile.description.includes('unavailable'),
                imports: [typeof nota.import_sfz, typeof nota.import_sf2]};
        }});
        "#,
        &cancel,
    )
    .unwrap();
    assert_eq!(session.stamp(), before_stamp);
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({
            "added":"2 roots × 2 velocity layers · rr 16",
            "removed":"1 root · rr 16",
            "fromNewOrdinal":"0 roots · rr 16 · release 1",
            "nulls":"0 roots · rr 16 · release 1",
            "afterRaw":"0 roots · rr 16 · release 1",
            "rawBefore":0.75,"rawAfter":0.5,
            "contracts":[["set_mosaic_group","change"],["set_mosaic_zone","change"]],
            "types":[["string","null"],["boolean","null"]],"restricted":true,"imports":["undefined","undefined"]
        })
    );
    assert_eq!(session.track_id(2), Some(track));
    assert_eq!(summary(&session, track), "0 roots · rr 16 · release 1");
    let instrument = &session.document().manifest()["tracks"][2]["instrument"];
    assert_eq!(
        instrument["mosaicSamples"],
        before["tracks"][0]["instrument"]["mosaicSamples"]
    );
    let path = session
        .document()
        .resolve_bundle_file(instrument["state"].as_str().unwrap())
        .unwrap();
    let bytes = std::fs::read(path).unwrap();
    let parameter_count = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    assert_eq!(f32::from_le_bytes(bytes[12..16].try_into().unwrap()), 0.5);
    let program = std::str::from_utf8(&bytes[(16 + parameter_count * 4)..]).unwrap();
    assert!(program.contains("source sfz synthetic-source.sfz\nfile bundleSample:0\n"));
    assert!(program.contains("group name=Layer%20%3D%202 gain=-60 tune=1200 seq=16 rr=2"));
    let zone = program
        .lines()
        .filter(|line| line.starts_with("zone "))
        .collect::<Vec<_>>();
    assert_eq!(zone.len(), 1);
    for field in [
        "f=0",
        "root=61",
        "klo=48",
        "khi=83",
        "vlo=0",
        "vhi=127",
        "g=1",
        "seq=1",
        "lm=2",
        "xf=0.15",
        "trig=1",
        "tune=-1200",
        "gain=24",
        "pan=1",
    ] {
        assert!(
            zone[0]
                .split_ascii_whitespace()
                .any(|actual| actual == field),
            "{field}"
        );
    }
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(
        summary(&session, track),
        "2 roots × 2 velocity layers · rr 2"
    );
}

#[test]
fn invalid_requests_discard_the_batch_even_when_caught() {
    let host = host();
    let cancel = Cancellation::default();
    let (session, _) = project();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    for (request, expected) in [
        (
            "nota.set_mosaic_zone({trackId, zone:0, sampleFile:'/synthetic.wav', release:true})",
            "sampleFile",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:0, sampleFile:()=>null, remove:true})",
            "sampleFile",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:0, toJSON(){return {trackId,zone:0,sampleFile:'samples:fixture'}}})",
            "sampleFile",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:-1, sampleFile:null})",
            "sampleFile",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:0, sampleRoot:'/synthetic'})",
            "invalid Mosaic edit arguments",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:0, root:60})",
            "invalid Mosaic edit arguments",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:0, step:2.5})",
            "invalid Mosaic edit arguments",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:0, release:'true'})",
            "invalid Mosaic edit arguments",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:0, remove:0})",
            "invalid Mosaic edit arguments",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:0, loop:'Forward'})",
            "use Off, Fwd or Ping",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:0, keyHi:'C99'})",
            "MIDI note",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:0, tuneCents:NaN})",
            "plain edit arguments",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:0, group:99})",
            "invalid Mosaic edit",
        ),
        (
            "nota.set_mosaic_zone({trackId, zone:2})",
            "invalid Mosaic edit",
        ),
        (
            "nota.set_mosaic_group({trackId,group:2})",
            "invalid Mosaic edit",
        ),
        (
            "nota.set_mosaic_group({trackId,group:0,roundRobinMode:'Shuffle'})",
            "roundRobinMode",
        ),
        (
            "nota.set_mosaic_group({trackId,group:0,name:'x'.repeat(513)})",
            "invalid Mosaic edit",
        ),
        (
            "nota.group_devices({trackId,withInstrument:true}); nota.set_mosaic_group({trackId,group:-1})",
            "invalid Mosaic edit",
        ),
        (
            "nota.set_mosaic_group({trackId:hosted.id,group:-1})",
            "invalid Mosaic edit",
        ),
        (
            "nota.set_mosaic_group({trackId:audio.id,group:-1})",
            "invalid Mosaic edit",
        ),
        (
            "nota.set_mosaic_group({trackId:0,group:-1})",
            "invalid Mosaic edit",
        ),
    ] {
        let source = format!(
            r#"
            tool({{can:'change', run() {{
                const [native, hosted, audio] = nota.get_overview().tracks;
                const trackId = native.id;
                nota.set_mosaic_group({{trackId,group:0,name:'Discarded'}});
                try {{ {request}; }} catch (err) {{ if (err.tool === undefined) throw err; }}
                return true;
            }}}});
        "#
        );
        let reason = refused(&source, |source| execute(&host, &session, source, &cancel));
        assert!(reason.contains(expected), "{request}: {reason}");
    }
    let readonly = "tool({can:'read',run(){nota.set_mosaic_group({trackId:1,group:-1});}});";
    assert!(
        matches!(execute(&host, &session, readonly, &cancel), Err(ScriptError::Rejected(reason)) if reason.contains("capability"))
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn new_mosaic_and_patch_graph_edits_use_the_same_checked_path() {
    use ndms_scripts::{read_nota_tool, validate_tool_patch};

    let host = host();
    let cancel = Cancellation::default();
    let (mut session, track) = project();
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"group","type":"op.set_mosaic_group","params":{"trackId":track,"group":0,"roundRobin":4}},
            {"id":"zone","type":"op.set_mosaic_zone","params":{"trackId":track,"zone":1,"release":true}}
        ],
        "wires":[{"from":"start.fired","to":"group.run"},{"from":"group.done","to":"zone.run"}]
    });
    let exchange = json!({
        "format":"nota.tool","formatVersion":1,"id":"11111111-2222-4333-8444-555555555555",
        "kind":"toolPatch","source":patch.to_string()
    });
    let imported = read_nota_tool(&exchange.to_string()).unwrap();
    host.approve(imported.fingerprint());
    let run = host
        .prepare_imported(&session, &imported, json!({}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let committed = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(summary(&session, track), "1 root · rr 4 · release 1");
    session.undo(committed.stamp).unwrap();
    assert_eq!(
        summary(&session, track),
        "2 roots × 2 velocity layers · rr 2"
    );
    patch["blocks"][0]["type"] = json!("event.beat");
    assert!(
        matches!(validate_tool_patch(&patch.to_string()), Err(ScriptError::Rejected(reason)) if reason.contains("On run"))
    );

    let staged = execute(
        &host,
        &session,
        "tool({can:'change',run(){const trackId=nota.add_instrument_track({kind:17}); return nota.set_mosaic_group({trackId,group:-1});}});",
        &cancel,
    )
    .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, "no zones");
    let new_track = session.track_id(3).unwrap();
    assert_eq!(summary(&session, new_track), "no zones");
}

#[test]
fn stale_mosaic_run_cannot_overwrite_a_new_revision() {
    let host = host();
    let cancel = Cancellation::default();
    let (mut session, track) = project();
    let source = "tool({can:'change',run(){nota.set_mosaic_zone({trackId:nota.get_overview().tracks[0].id,zone:0,release:true});}});";
    let staged = execute(&host, &session, source, &cancel).unwrap();
    let stamp = session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Changed".into(),
            }],
        )
        .unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(
        summary(&session, track),
        "2 roots × 2 velocity layers · rr 2"
    );
}

// Nota.Mcp/Tools/MosaicTools.cs 148-174 (F2315-9): zone -1 adds a zone using the owner-shared
// sampleFile (defaulting root/keyLo/keyHi to detected root or 60) and refuses unshared paths.
#[test]
fn f2315_set_mosaic_zone_adds_a_zone_for_a_shared_sample_only() {
    let host = host();
    let cancel = Cancellation::default();
    let (mut session, track) = project();
    let before = session.document().manifest().clone();
    let catalog = json!([[{
        "id": "a1",
        "name": "Sample 1",
        "kind": "Unknown",
        "bpm": 0.0,
        "key": null,
        "duration_sec": 0.1,
        "bpm_source": "Unknown",
        "timbre": null
    }], 0])
    .to_string();
    let sample = || {
        let mut wav = tempfile::tempfile().unwrap();
        wav.write_all(b"RIFF\x2c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\x08\0\0\0\x00\x10\x00\x20\x00\x10\x00\x00")
            .unwrap();
        Ok(StreamedAudio::stage_wav(wav).unwrap().decode().unwrap())
    };
    let source = r#"
        tool({can:'change', run() {
            const trackId = nota.get_overview().tracks[0].id;
            const summary = nota.set_mosaic_zone({
                trackId,
                zone: -1,
                sampleFile: 'ndms-sample:a1',
                keyHi: 'G4',
                velLo: 10,
                velHi: 120
            });
            return summary;
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let run = host
        .prepare(&session, source, json!({}))
        .unwrap()
        .with_shared_samples(catalog.clone(), || true)
        .unwrap()
        .with_sample_import("ndms-sample:a1".into(), Some(64), sample)
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, "3 roots × 3 velocity layers · rr 2");
    assert_eq!(
        summary(&session, track),
        "3 roots × 3 velocity layers · rr 2"
    );
    let zones = session.mosaic_zone_layout(track).unwrap();
    let added = zones.last().unwrap();
    assert_eq!(
        (added.root, added.keys, added.velocities),
        (64, [64, 67], [10, 120])
    );

    // Undo restores the whole run cleanly.
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);

    // An unshared path cannot be used even when a sample is shared, and cannot be caught.
    let bad = source.replace("ndms-sample:a1", "/etc/passwd");
    let bad_caught = "tool({can:'change', run() { try { nota.set_mosaic_zone({trackId:nota.get_overview().tracks[0].id,zone:-1,sampleFile:'/etc/passwd'}); } catch (e) { return 'caught'; } }});".to_owned();
    for source in [bad, bad_caught] {
        host.approve(Fingerprint::of(&source).unwrap());
        let run = host
            .prepare(&session, &source, json!({}))
            .unwrap()
            .with_shared_samples(catalog.clone(), || true)
            .unwrap()
            .with_sample_import("ndms-sample:a1".into(), Some(64), sample)
            .unwrap();
        assert!(host.execute(run, &cancel).is_err());
    }
}
