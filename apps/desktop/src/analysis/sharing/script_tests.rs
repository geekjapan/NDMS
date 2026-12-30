// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    sync::atomic::{AtomicBool, Ordering},
};

use ndms_mcp::Timbre;
use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, ScriptError, ScriptHost, review_bundle_script};
use ndms_session::ProjectSession;
use serde_json::json;

use super::*;

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn local_sample_script_uses_scoped_mcp_metadata_and_restores_edits() {
    let profiles = [
        ("private-anchor.wav", 1.1, 0.50),
        ("private-neighbor.wav", 1.2, 0.51),
        ("private-distant.wav", 1.3, 0.99),
    ]
    .map(|(name, duration_sec, magnitude)| SampleProfile {
        name: name.into(),
        duration_sec,
        timbre: Timbre::from_values([magnitude; 16]).unwrap(),
        audio: Some(Arc::new(SampleCandidate {
            audio: Arc::new(Audio {
                sample_rate: 48_000,
                frames: vec![[0.777, 0.777]],
            }),
            right_input: None,
            channels: 2,
            name: name.into(),
            detected_root: Some(60),
        })),
    });
    let (catalog, _) = sample_catalog(&profiles).unwrap();
    let encoded = catalog.encode_script_snapshot().unwrap();
    for private in ["private-", ".wav", "0.777", "detected_root", "sample_rate"] {
        assert!(!encoded.contains(private));
    }

    let directory = tempfile::tempdir().unwrap();
    fs::create_dir(directory.path().join("scripting")).unwrap();
    fs::write(
        directory.path().join("scripting/samples.js"),
        r#"
        const search = () => nota.search_samples({text:'Sample 1',limit:1});
        const gate = () => {
            try { nota.describe('find_similar_samples'); }
            catch (error) { return [typeof nota.find_similar_samples, error.name, error.tool]; }
        };
        on('beat', () => {
            const anchor = search().samples[0];
            nota.set_tempo({bpm: Math.round(anchor.durationSec * 110)});
            log(anchor);
        });
        tool({name:'Scoped samples',can:'change',run() {
            if (!nota.find_similar_samples) return {gate:gate(), search:search()};
            const {samples:[anchor], stillAnalysing} = search();
            const {id:trackId} = nota.get_overview().tracks[0];
            nota.rename_track({trackId, name:anchor.name});
            nota.set_tempo({bpm:Math.round(anchor.durationSec * 110)});
            const reject = (call) => {
                try { call(); }
                catch (error) { return [error.name,error.tool,error.message]; }
            };
            return {
                anchor, stillAnalysing,
                info:nota.get_sample_info({path:anchor.path}),
                similar:nota.find_similar_samples({path:anchor.path,count:2}),
                listed:nota.list().filter(({name}) => ['search_samples','find_similar_samples',
                    'get_sample_info'].includes(name)).map(({safety}) => safety),
                schema:nota.describe('find_similar_samples').required,
                denied:[
                    reject(() => nota.get_sample_info({path:'/private-host/sample.wav'})),
                    reject(() => nota.find_similar_samples({path:'ndms-sample:foreign'})),
                    reject(() => nota.search_samples({text:'a'.repeat(513)}))
                ],
                access:[typeof nota.preview_file, typeof nota.load_sampler_sample,
                    typeof nota.scan_sample_packs, typeof globalThis.fetch],
            };
        }});
    "#,
    )
    .unwrap();
    fs::write(directory.path().join("project.json"), json!({
        "formatVersion":39,"tracks":[{"type":0,"name":"Before"}],
        "scripting":{"items":[{"kind":"script","id":"synthetic","file":"scripting/samples.js","name":"Samples"}]}
    }).to_string()).unwrap();

    let mut session = ProjectSession::new(ProjectDocument::open(directory.path()).unwrap());
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let review = review_bundle_script(session.document(), 0).unwrap();
    let host = ScriptHost::new(&crate::scripting::installed_worker().unwrap()).unwrap();
    host.verify_sandbox().unwrap();
    assert!(host.prepare_bundle(&session, &review, json!({})).is_err());
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();

    let run = host.prepare_bundle(&session, &review, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let local = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        local.result,
        json!({
            "gate":["undefined","NotaError","find_similar_samples"],
            "search":{"samples":[],"stillAnalysing":0},
        })
    );
    assert_eq!(session.stamp(), stamp);

    let inspect = host.prepare_bundle_inspection(&session, &review).unwrap();
    assert!(
        inspect
            .with_shared_samples(encoded.clone(), || true)
            .is_err()
    );
    let inspect = host.prepare_bundle_inspection(&session, &review).unwrap();
    let staged = host.execute(inspect, &cancel).unwrap();
    let inspection = host.finish_inspection(staged, &cancel).unwrap();
    let declaration = inspection.tool.as_ref().unwrap();
    let published = host
        .prepare_published_tool(&session, &review, declaration, json!({}))
        .unwrap();
    assert!(
        published
            .with_shared_samples(encoded.clone(), || true)
            .is_err()
    );

    let active = Arc::new(AtomicBool::new(true));
    let scope = || {
        let active = Arc::clone(&active);
        move || active.load(Ordering::Acquire)
    };
    let mut listener = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();
    let event = listener
        .prepare_event(&host, &session, "beat", json!({"beat":1}))
        .unwrap()
        .unwrap();
    assert!(matches!(
        host.execute(event, listener.cancellation()),
        Err(ScriptError::Rejected(_))
    ));
    let event = listener
        .prepare_event(&host, &session, "beat", json!({"beat":1}))
        .unwrap()
        .unwrap();
    let event = event.with_shared_samples(encoded.clone(), scope()).unwrap();
    let staged = host.execute(event, listener.cancellation()).unwrap();
    let outcome = listener.apply_event(&host, &mut session, staged).unwrap();
    assert!(outcome.log[0].contains("Sample 1"));
    assert_eq!(
        listener.preview(&session).unwrap().manifest()["transport"]["bpm"],
        121.0
    );
    assert_eq!(session.document().manifest(), &before);
    active.store(false, Ordering::Release);
    assert!(listener.preview(&session).is_none());
    listener.stop();
    assert!(!session.can_undo());

    active.store(true, Ordering::Release);
    let run = host
        .prepare_bundle(&session, &review, json!({}))
        .unwrap()
        .with_shared_samples(encoded.clone(), scope())
        .unwrap();
    active.store(false, Ordering::Release);
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Input(
            "sample catalog is no longer shared with this script"
        ))
    ));
    active.store(true, Ordering::Release);
    let run = host
        .prepare_bundle(&session, &review, json!({}))
        .unwrap()
        .with_shared_samples(encoded.clone(), scope())
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    active.store(false, Ordering::Release);
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Input(
            "sample catalog is no longer shared with this script"
        ))
    ));
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    active.store(true, Ordering::Release);
    let run = host
        .prepare_bundle(&session, &review, json!({}))
        .unwrap()
        .with_shared_samples(encoded.clone(), scope())
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap().result;
    let path = result["anchor"]["path"].as_str().unwrap();
    assert!(path.starts_with("ndms-sample:") && !path.contains('/'));
    assert_eq!(
        result["anchor"],
        json!({"path":path,"name":"Sample 1","kind":"unknown","bpm":0,
        "key":null,"durationSec":1.1,"bpmSource":"unknown"})
    );
    assert_eq!(result["info"], result["anchor"]);
    assert_eq!(result["stillAnalysing"], 0);
    assert_eq!(result["similar"][0]["name"], "Sample 2");
    assert_eq!(result["similar"][1]["name"], "Sample 3");
    assert_eq!(result["listed"], json!(["read", "read", "read"]));
    assert_eq!(result["schema"], json!(["path"]));
    assert_eq!(
        result["denied"],
        json!([
            [
                "NotaError",
                "get_sample_info",
                "Unknown approved sample reference"
            ],
            [
                "NotaError",
                "find_similar_samples",
                "Unknown approved sample reference"
            ],
            [
                "NotaError",
                "search_samples",
                "Sample search text must be at most 512 bytes"
            ],
        ])
    );
    assert_eq!(result["access"], json!(vec!["undefined"; 4]));
    assert!(!result.to_string().contains("timbre"));
    assert!(!result.to_string().contains("private-"));
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Sample 1"
    );
    assert_eq!(session.document().manifest()["transport"]["bpm"], 121.0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}
