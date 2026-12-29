// SPDX-License-Identifier: AGPL-3.0-only

use ndms_custom::{Approval, Program, ProgramDigest, SavedState, compiler::compile};
use ndms_engine::custom::{
    CustomPrograms, CustomSample, CustomTelemetry, DIGEST_FIELD, INSTANCE_FIELD,
};
use ndms_engine::{MIX_FRAMES, Renderer};
use ndms_project::ProjectDocument;
use serde_json::json;
use std::sync::Arc;

fn reviewed(source: &str) -> (Program, Approval) {
    let bytes = compile(source).unwrap();
    let grant = Approval::for_reviewed_digest(ProgramDigest::of(&bytes));
    (Program::load(&bytes, Some(grant.clone())).unwrap(), grant)
}

#[test]
fn f2392_f2356_partial_sample_bank_feeds_a_large_approved_insert_live_and_offline() {
    let (voice, voice_grant) = reviewed(
        "const a = sample(); const b = sample();
        export default device({kind:'instrument',voices:64,voice:{process(){
            return [a.play(1,1), b.play(1,1)];
        }}});",
    );
    let (fx, fx_grant) = reviewed(
        "export default device({process(l,r){
            for(let i=0;i<200;i++){l = tanh(l * 0.999 + 0.001);}
            return [l,r*0.5];
        }});",
    );
    let mut wanted = [[0; 32]; 8];
    wanted[0] = [1; 32];
    wanted[1] = [2; 32];
    let state = SavedState::from_parts(*voice.source_fingerprint(), vec![], Some(wanted)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("slots.nota");
    std::fs::create_dir(&root).unwrap();
    let manifest = json!({"formatVersion":39,"tracks":[{
        "type":1,"volume":1.0,"pan":0.0,
        "instrument":{"kind":20,INSTANCE_FIELD:1,DIGEST_FIELD:voice.digest().to_string(),"state":"state.bin"},
        "devices":[{"builtinKind":28,INSTANCE_FIELD:2,DIGEST_FIELD:fx.digest().to_string()}],
        "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":0.25,"velocity":1.0}]}]
    }]});
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    std::fs::write(root.join("state.bin"), state.to_bytes()).unwrap();
    let doc = ProjectDocument::open(&root).unwrap();
    let mut programs = CustomPrograms::default();
    let voices = Arc::new(CustomTelemetry::default());
    let effect = Arc::new(CustomTelemetry::default());
    programs
        .register(2, fx, Default::default(), effect.clone())
        .unwrap();
    let sample = |fingerprint| CustomSample {
        rate: 48_000,
        channels: 1,
        data: Arc::from([0.25, 0.25]),
        fingerprint,
    };
    let mut slots = std::array::from_fn(|_| None);
    slots[0] = Some(sample(wanted[0]));
    let prepare = |grants: &CustomPrograms| Renderer::prepare_with_custom(&doc, 48_000, grants);
    let mut render = |second| {
        slots[1] = second;
        programs
            .register_verified(1, voice.clone(), slots.clone(), voices.clone())
            .unwrap();
        prepare(&programs)
    };
    assert!(render(Some(sample([3; 32]))).is_err());
    let mut live = render(None).unwrap();
    let mut offline = prepare(&programs.for_offline()).unwrap();
    let mut block = [[0.0; 2]; MIX_FRAMES];
    let mut copy = block;
    live.process(&mut block);
    offline.process(&mut copy);
    assert_eq!(block, copy);
    assert_eq!(voices.active_voices(), 1);
    assert_eq!(voices.fault().0, 0);
    assert_eq!(effect.fault().0, 0);
    let pan = std::f32::consts::FRAC_1_SQRT_2;
    let wet = (0..200).fold(0.25_f64, |x, _| (x * 0.999 + 0.001).tanh()) as f32;
    assert_eq!(block, [[wet * pan, 0.0]; MIX_FRAMES]);
    fx_grant.revoke();
    live.process(&mut block);
    assert_eq!(block, [[0.25 * pan, 0.0]; MIX_FRAMES]);
    assert_eq!(effect.fault().0, 3);
    voice_grant.revoke();
    live.process(&mut block);
    assert_eq!(block, [[0.0; 2]; MIX_FRAMES]);
    assert_eq!(voices.fault().0, 3);
    assert_eq!(
        std::fs::read(root.join("state.bin")).unwrap(),
        state.to_bytes()
    );
}
