// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_realtime::{GraphStamp, SessionOutcome, connect};
use serde_json::json;

#[test]
fn newly_recorded_slot_relaunches_now_and_follows_at_its_own_quantum() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 2,
            "transport": {"bpm":120},
            "session": {"launchQuant":4},
            "tracks": [{
                "type":1,"instrument":{"kind":0},
                "sessionSlots":[{"scene":0,"lengthBeats":4,"notes":[]}]
            },{
                "type":1,"instrument":{"kind":0},
                "sessionSlots":[{"scene":1,"lengthBeats":4,"notes":[]}]
            }]
        }))
        .unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut audio) = connect(Renderer::prepare(&project, 48_000).unwrap(), stamp);
    let mut block = [[0.0; 2]; 128];
    control.play();
    audio.process(&mut block);

    let launch = control.queue_slot_immediate(stamp, 0, 0).unwrap();
    audio.process(&mut block);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, launch);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 0,
            frame: 128
        }
    );

    let follow = control.queue_landing_scene(stamp, 1, Some(8.0)).unwrap();
    audio.process(&mut block);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, follow);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::Queued {
            scene: 1,
            frame: 192_000
        }
    );
    while control.snapshot().position < 192_000 {
        audio.process(&mut block);
    }
    assert_eq!(control.snapshot().pending_scene, Some(1));
    audio.process(&mut block);
    assert_eq!(control.snapshot().active_scene, Some(1));
    assert_eq!(control.snapshot().pending_scene, None);
}
