// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;
use crate::Desktop;
use crate::mcp_host::appearance::http_tests::{
    assert_declined, assert_disabled, call, publishes, result, start,
};

#[test]
fn scan_sample_packs_http_requires_two_grants_and_owner_approval() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let samples = root.join("Samples");
    let pack = samples.join("Downloaded/Synthetic Pack");
    let presets = root.join("Mosaic Packs");
    fs::create_dir_all(&pack).unwrap();
    fs::create_dir(&presets).unwrap();
    fs::write(pack.join(".nota-pack"), "synthetic-pack").unwrap();
    fs::write(pack.join("main.sfz"), "<region> sample=Key.wav key=60\n").unwrap();
    let wave = pack.join("Key.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, 0.25]; 2048],
    }
    .write_wav_with_channels(&wave, 1)
    .unwrap();
    let wave_bytes = fs::read(&wave).unwrap();
    let output = presets.join("Synthetic Pack/Synthetic Pack.notapreset");
    let ctx = Context::default();
    let document = ProjectDocument::new();
    let manifest = document.manifest().clone();
    let mut app = start(&ctx, &root, "instruments", document);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let tool = "scan_sample_packs";
    let no_review = |app: &mut Desktop| assert!(app.mcp.host.mosaic.pending.is_none());

    app.mcp.host.mosaic.samples = Some(Arc::new(Directory::open(&samples).unwrap()));
    app.mcp.host.mosaic.presets = Some(Arc::new(Directory::open(&presets).unwrap()));
    assert!(!publishes(&mut app, tool));
    app.mcp.host.mosaic.share = true;
    app.mcp.host.mosaic.samples = None;
    assert!(!publishes(&mut app, tool));
    assert_disabled(&call(&mut app, &ctx, tool, json!({}), no_review));
    app.mcp.host.mosaic.samples = Some(Arc::new(Directory::open(&samples).unwrap()));
    assert!(publishes(&mut app, tool));

    let scan = |app: &mut Desktop, approve| {
        let mut reviewed = false;
        let reply = call(app, &ctx, tool, json!({}), |app| {
            let mosaic = &mut app.mcp.host.mosaic;
            let session = &mut app.workspace.as_mut().unwrap().session;
            if let Some(request) = mosaic.pending.take() {
                assert!(!reviewed);
                reviewed = true;
                assert_eq!(
                    request.action(),
                    &HostAction::MosaicPack(MosaicPackAction::Scan)
                );
                if approve {
                    mosaic.approve(&ctx, request, session, None);
                } else {
                    request.finish(Err(HostRequestError::Denied), stamp);
                }
            }
            if mosaic.work.is_some() {
                assert!(!mosaic.show(&ctx, session, false).1);
            }
        });
        assert!(reviewed);
        reply
    };
    assert_declined(&scan(&mut app, false));
    assert!(!output.exists());
    assert_eq!(result(&scan(&mut app, true)), 1);
    let persisted = fs::read_to_string(&output).unwrap();
    assert!(persisted.contains("samples:Downloaded/Synthetic%20Pack/Key.wav"));
    assert!(!persisted.contains(root.to_str().unwrap()));
    assert_eq!(result(&scan(&mut app, true)), 0);
    assert_eq!(fs::read_to_string(&output).unwrap(), persisted);
    assert_eq!(fs::read(&wave).unwrap(), wave_bytes);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
}

impl Desktop {
    pub(crate) fn share_script_pack_folders(&mut self, root: &std::path::Path) {
        let mosaic = &mut self.mcp.host.mosaic;
        mosaic.samples = Some(Arc::new(Directory::open(&root.join("Samples")).unwrap()));
        mosaic.presets = Some(Arc::new(
            Directory::open(&root.join("Mosaic Packs")).unwrap(),
        ));
        mosaic.share = true;
    }
}
