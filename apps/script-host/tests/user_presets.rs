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
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::{Command, DeviceKind, ProjectSession, SessionError, preset::PresetPatch};
use serde_json::json;

const APPLY: &str = r#"
    tool({can:"change",run() {
        const [keys, fx, chord] = nota.list_user_presets();
        const audioTrack = nota.get_overview().tracks[0].id;
        const apply = (path, targetTrackId) => nota.apply_user_preset({path,targetTrackId});
        const warnings = [
            apply('preset-24-0',audioTrack), apply('/synthetic/foreign.notapreset',audioTrack),
            apply(fx.path, 0), apply(chord.path, audioTrack)
        ];
        const replies = [apply(keys.path,-1)];
        const {id:trackId,name} = nota.get_overview().tracks.at(-1);
        replies.push(apply(fx.path,trackId),apply(chord.path,trackId));
        const device = {track:trackId,chain:"audio",index:0};
        const gain = () => nota.get_device_state({device,raw:true})
            .parameters.find(p=>p.name==="Gain").value;
        const before = gain();
        nota.set_device_params({device,raw:[{index:0,value:3}]});
        nota.set_track_volume({trackId,volume:0.5});
        return {name,trackId,warnings,replies,gains:[before,gain()],
            keys:Object.keys(keys).sort(),
            schema:Object.keys(nota.describe("apply_user_preset").properties).sort(),
            safety:nota.list().find(item=>item.name==="apply_user_preset").safety,
            save:typeof nota.save_preset};
    }});
"#;

fn fixture() -> (ScriptHost, ProjectSession) {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"name":"Existing Audio"}]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    (host, session)
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    grant: bool,
    resolver: bool,
    current: Arc<AtomicBool>,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    let patch = |kind: DeviceKind, index, first| {
        let mut values = kind.builtin_parameter_defaults(index).unwrap();
        if let Some(first) = first {
            values[0] = first;
        }
        PresetPatch::from_values(kind, index, &values).unwrap()
    };
    let patches = BTreeMap::from([
        ("preset-25-0", patch(DeviceKind::Instrument, 0, None)),
        ("preset-25-1", patch(DeviceKind::Audio, 4, Some(6.))),
        ("preset-25-2", patch(DeviceKind::Midi, 1, Some(3.))),
    ]);
    let mut live = json!({"presets": [
        {"path":"preset-25-0","displayName":"Fixture Keys","type":"builtin-instrument"},
        {"path":"preset-25-1","displayName":"Fixture Utility","type":"builtin-effect"},
        {"path":"preset-25-2","displayName":"Fixture Chord","type":"builtin-midi-effect"}
    ]});
    if grant {
        live["user_preset_edits"] = json!(patches);
    }
    host.approve(Fingerprint::of(source).unwrap());
    let mut run = host
        .prepare(session, source, json!({}))?
        .with_shared_live(live.to_string(), move |_| current.load(Ordering::Acquire))?;
    if resolver {
        run = run.with_user_preset_edits(move |reference| patches.get(reference).cloned())?;
    }
    host.execute(run, cancel)
}

#[test]
fn user_presets_stage_immediately_and_join_following_edits_in_one_undo() {
    let (host, mut session) = fixture();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let staged = stage(
        &host,
        &session,
        APPLY,
        true,
        true,
        Arc::new(AtomicBool::new(true)),
        &cancel,
    )
    .unwrap();
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);

    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let track = session.track_id(1).unwrap();
    assert_eq!(
        result.result,
        json!({
            "name":"synth", "trackId":track, "replies":["","",""], "gains":[6,3],
            "warnings":["Unknown approved preset reference.","Unknown approved preset reference.",
                "Select a track first.","MIDI effects and instruments require an instrument track"],
            "keys":["displayName","path","type"],"schema":["path","targetTrackId"],
            "safety":"change","save":"undefined"
        })
    );
    let after = session.document().manifest().clone();
    assert_eq!(after["tracks"][0], before["tracks"][0]);
    assert_eq!(after["tracks"][1]["instrument"]["kind"], 0);
    assert_eq!(after["tracks"][1]["volume"], 0.5);
    assert_eq!(after["tracks"][1]["devices"][0]["params"][0], 3.);
    assert_eq!(after["tracks"][1]["midiEffects"][0]["params"][0], 3.);
    let undone = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(session.track_id(1), Some(track));
}

#[test]
fn user_presets_require_current_explicit_host_authority() {
    let (host, mut session) = fixture();
    let before = session.document().manifest().clone();
    let current = || Arc::new(AtomicBool::new(true));
    let cancel = Cancellation::default();
    let discover = r#"
        tool({can:"change",run() {
            let described=false;
            try { nota.describe("apply_user_preset"); described=true; } catch {}
            return [nota.list_user_presets().length,typeof nota.apply_user_preset,
                nota.list().some(t=>t.name==="apply_user_preset"),described];
        }});
    "#;
    let staged = stage(&host, &session, discover, false, false, current(), &cancel).unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        json!([3, "undefined", false, false])
    );
    assert!(matches!(
        stage(&host, &session, APPLY, true, false, current(), &cancel),
        Err(ScriptError::Input("user preset edits are not approved"))
    ));
    for (can, extra) in [("read", ""), ("change", ", values:[999]")] {
        let source = format!(
            r#"
            tool({{can:"{can}",run() {{
                try {{nota.apply_user_preset({{
                    path:"preset-25-0",targetTrackId:-1{extra}
                }});}} catch {{}}
            }}}});
        "#
        );
        refused(&source, |source| {
            stage(&host, &session, source, true, true, current(), &cancel)
        });
    }
    let lease = current();
    let staged = stage(&host, &session, APPLY, true, true, lease.clone(), &cancel).unwrap();
    lease.store(false, Ordering::Release);
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    let staged = stage(&host, &session, APPLY, true, true, current(), &cancel).unwrap();
    session
        .apply(session.stamp(), &[Command::SetMasterVolume { volume: 0.6 }])
        .unwrap();
    let intervening = session.document().manifest().clone();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.document().manifest(), &intervening);
}
