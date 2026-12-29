// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, channel};

const REPLY: [u32; 6] = [
    0x3016_7e7f,
    0x0602_0020,
    0x3026_6b02,
    0x0004_0001,
    0x3033_0203,
    0x0400_0000,
];

struct Rig {
    _files: tempfile::TempDir,
    catalog: Catalog,
    controller: Controller,
    session: ProjectSession,
    sent: Receiver<Vec<u8>>,
    start: Instant,
}

impl Rig {
    fn new(profiles: &[Value]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let paths = profiles
            .iter()
            .enumerate()
            .map(|(index, profile)| {
                let path = directory.path().join(format!("{index}.json"));
                std::fs::write(&path, profile.to_string()).unwrap();
                path
            })
            .collect();
        let mut files = ProfileFiles::default();
        files.select(paths);
        let catalog = Catalog::load(&files);
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let mut controller = Controller {
            input: Some(Subscription::synthetic_for_test()),
            ..Controller::default()
        };
        controller.preferences.source = Some(Port {
            id: 1,
            name: "Stage Keys".into(),
        });
        controller.rematch_profile(&catalog);
        let (copy, sent) = channel();
        // The controller polls with the real clock, which never reaches this deadline.
        let start = Instant::now() + Duration::from_secs(3600);
        controller.start_feedback(
            FeedbackOutput::Synthetic(TestOutput {
                present: true,
                fail_at: None,
                packets: Vec::new(),
                copy: Some(copy),
            }),
            start,
        );
        let rig = Self {
            _files: directory,
            catalog,
            controller,
            session: ProjectSession::new(
                ndms_project::ProjectDocument::new()
                    .with_manifest(json!({"formatVersion":39,"tracks":[{"type":0}]}))
                    .unwrap(),
            ),
            sent,
            start,
        };
        assert_eq!(rig.sent(), [[0xf0, 0x7e, 0x7f, 6, 1, 0xf7]]);
        rig
    }

    fn sent(&self) -> Vec<Vec<u8>> {
        self.sent.try_iter().collect()
    }

    fn reply(&mut self) {
        for words in REPLY.chunks_exact(2) {
            let packet = MidiEvent::new(midi_host_time(), words).unwrap();
            self.controller
                .input
                .as_ref()
                .unwrap()
                .queue_packet_for_test(packet);
        }
        self.controller.poll(
            &Context::default(),
            Some(&self.session),
            None,
            true,
            &mut |_, _, _, _| panic!("an identity reply was played"),
        );
        if self.controller.take_identity_change() {
            self.controller.rematch_profile(&self.catalog);
        }
    }

    fn after(&mut self, milliseconds: u64) -> Vec<Vec<u8>> {
        self.controller
            .sync_setup(self.start + Duration::from_millis(milliseconds));
        self.sent()
    }

    fn active(&self) -> &str {
        &self.controller.profile.active.as_ref().unwrap().id
    }
}

fn profile(id: &str, matches: Value, init: u8) -> Value {
    json!({
        "format": 1, "id": id, "name": id, "match": matches,
        "init": [format!("9F 0C {init:02X}"), "F0,00,20,6B,01,F7"],
        "release": [format!("8F 0C {init:02X}")],
        "controls": [{"role":"fader","index":1,"message":"cc","channel":1,"number":3}],
    })
}

fn named() -> Value {
    profile("user.named", json!({"portNames":["^stage keys"]}), 1)
}

fn identified() -> Value {
    let identity = json!({"manufacturer":"00 20 6B","family":"02 00"});
    profile("user.identified", json!({"identity": identity}), 2)
}

#[test]
fn f1055_the_device_says_what_it_is_before_its_setup_is_sent() {
    let mut rig = Rig::new(&[named(), identified()]);
    assert_eq!(rig.active(), "user.named");
    assert!(rig.after(499).is_empty());

    rig.reply();

    assert_eq!(rig.active(), "user.identified");
    let init = [vec![0x9f, 0x0c, 2], vec![0xf0, 0, 0x20, 0x6b, 1, 0xf7]];
    assert_eq!(rig.after(10), init);
    assert!(rig.after(20).is_empty());
    rig.controller.listening_paused = true;
    assert_eq!(rig.after(30), [[0x8f, 0x0c, 2]]);
    rig.controller.listening_paused = false;
    assert_eq!(rig.after(40), init);
    rig.controller.stop_feedback();
    assert_eq!(rig.sent(), [[0x8f, 0x0c, 2]]);
}

#[test]
fn f1055_the_port_name_decides_when_the_device_does_not_answer() {
    let mut rig = Rig::new(&[identified(), named()]);
    assert!(rig.after(499).is_empty());
    assert_eq!(rig.after(500)[0], [0x9f, 0x0c, 1]);

    rig.reply();

    assert_eq!(rig.active(), "user.named", "a late answer changes nothing");
    rig.controller.profile.choice = Some("user.identified".into());
    rig.controller.rematch_profile(&rig.catalog);
    let sent = rig.after(600);
    assert_eq!(sent[..2], [[0x8f, 0x0c, 1], [0x9f, 0x0c, 2]]);
    rig.controller.disconnect();
    assert_eq!(rig.sent(), [[0x8f, 0x0c, 2]]);
}

#[test]
fn f1055_remote_cannot_send_a_setup_that_was_not_approved() {
    use ndms_mcp::ControllerAction::SetController;
    let Rig {
        catalog,
        controller,
        session,
        sent,
        ..
    } = Rig::new(&[named(), identified()]);
    let mut monitor = super::super::super::Monitor {
        profiles: catalog,
        controller,
        ..Default::default()
    };
    let port = monitor.controller.preferences.source.clone();
    monitor.controller.verified_profile_port = port;
    monitor.controller.profile.choice = Some("none".into());
    monitor.controller.rematch_profile(&monitor.profiles);
    let uid = super::super::super::mcp::physical_uid(&monitor.controller, &session).unwrap();
    for profile in ["user.identified", "auto"] {
        let change = SetController {
            uid: uid.clone(),
            profile: Some(profile.into()),
            enabled: None,
            pickup: None,
        };
        assert!(monitor.mcp(&change, &session, Some(&uid)).is_err());
    }
    monitor
        .controller
        .sync_setup(Instant::now() + Duration::from_secs(7200));
    assert_eq!(sent.try_iter().count(), 0);
}

#[test]
fn f1055_a_profile_can_keep_every_message_on_its_port_from_playing() {
    let mut claiming = named();
    claiming["claimAll"] = json!(true);
    for (profile, plays) in [(named(), true), (claiming, false)] {
        let mut rig = Rig::new(&[profile]);
        let input = rig.controller.input.as_ref().unwrap();
        assert_eq!(!input.surface_claimed(), plays);
        let mut instrument = input.musical_peer_for_test();
        input.queue_packet_for_test(MidiEvent::new(midi_host_time(), &[0x2090_3c70]).unwrap());
        assert_eq!(matches!(instrument.poll(), MidiInputPoll::Event(_)), plays);
        rig.controller.listening_paused = true;
        rig.controller.sync_surface_claim();
        assert!(!rig.controller.input.as_ref().unwrap().surface_claimed());
    }
}
