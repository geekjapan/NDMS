// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Context, Event, Pos2, RawInput, Rect,
    accesskit::{Action, ActionRequest, Node, NodeId, Role},
    vec2,
};
use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession};
use serde_json::{Value, json};

use crate::arrangement::Selection;
use crate::editor::Editor;
use crate::settings::Language;
use crate::song::{Assets, Song, Waveform};

const SAMPLE: &str = "samples/hits.wav";
const RATE: usize = 48_000;
/// Frames between hits at 100 BPM.
const BEAT: usize = 28_800;

struct Panel {
    temp: tempfile::TempDir,
    session: ProjectSession,
    assets: Assets,
    editor: Editor,
    ctx: Context,
}

impl Panel {
    /// Eight beats of hits at 100 BPM; the one on beat 3 comes 40 ms late.
    fn new(clip: Value) -> Self {
        let mut frames = vec![[0.0; 2]; BEAT * 8];
        for beat in 0..8 {
            let late = if beat == 3 { RATE / 25 } else { 0 };
            frames[beat * BEAT + late..][..960].fill([0.6; 2]);
        }
        Self::with_audio(clip, frames)
    }

    fn with_audio(mut clip: Value, frames: Vec<[f32; 2]>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("warp.nota");
        std::fs::create_dir_all(bundle.join("samples")).unwrap();
        clip["sample"] = json!(SAMPLE);
        clip["startBeat"] = json!(0);
        clip["lengthFrames"] = json!(frames.len());
        let audio = ndms_media::Audio {
            sample_rate: RATE as u32,
            frames,
        };
        audio.write_wav(&bundle.join(SAMPLE)).unwrap();
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type": 0, "audioClips": [clip, {
            "sample": SAMPLE, "startBeat": 32, "lengthFrames": 1000
        }]}]);
        std::fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
        let mut assets = Assets::empty(false);
        let wave = Ok(Arc::new(Waveform::from_audio(audio)));
        assets.waveforms.insert(SAMPLE.into(), wave);
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install(&ctx);
        let mut panel = Self {
            temp,
            session: ProjectSession::new(ProjectDocument::open(&bundle).unwrap()),
            assets,
            editor: Editor::default(),
            ctx,
        };
        let (nodes, _) = panel.frame(0, vec![]);
        if !nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Detect tempo"))
        {
            panel.click("Warp");
        }
        panel
    }

    fn frame(&mut self, clip: usize, events: Vec<Event>) -> (Vec<(NodeId, Node)>, Vec<Command>) {
        let song = Song::read(&self.session, &self.assets);
        let selection = Selection {
            track: self.session.track_id(0).unwrap(),
            clip: Some(clip),
        };
        let mut edits = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 500.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    edits = self.editor.show(
                        ui,
                        &self.session,
                        &song,
                        &self.assets,
                        Some(selection),
                        0.0,
                    );
                });
            },
        );
        let tree = output.platform_output.accesskit_update.unwrap();
        (tree.nodes, edits)
    }

    fn control(&mut self, label: &str) -> (NodeId, Node) {
        let (nodes, _) = self.frame(0, vec![]);
        nodes
            .into_iter()
            .filter(|(_, node)| node.label() == Some(label) && node.supports_action(Action::Click))
            // The open section's header has the same name as its switch.
            .max_by_key(|(_, node)| node.role() == Role::CheckBox)
            .unwrap_or_else(|| panic!("missing {label}"))
    }

    fn click(&mut self, label: &str) {
        let (target, _) = self.control(label);
        let request = ActionRequest {
            action: Action::Click,
            target,
            data: None,
        };
        let (_, edits) = self.frame(0, vec![Event::AccessKitActionRequest(request)]);
        assert!(edits.is_empty(), "{label} edits only once detection ends");
    }

    /// Draws until the detection started by a click leaves the buttons usable again.
    fn settle(&mut self) -> Vec<Command> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let (nodes, edits) = self.frame(0, vec![]);
            let ready = nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Detect tempo") && !node.is_disabled());
            if ready || !edits.is_empty() {
                return edits;
            }
            assert!(Instant::now() < deadline, "detection did not end");
            std::thread::yield_now();
        }
    }

    fn detected(&mut self) -> String {
        let (nodes, _) = self.frame(0, vec![]);
        let texts = || {
            nodes
                .iter()
                .filter(|(_, node)| node.role() == Role::Label)
                .filter_map(|(id, node)| Some((id, node, node.value()?)))
        };
        let (label, ..) = texts()
            .find(|(.., text)| *text == "Detected")
            .expect("Detected readout");
        let (.., value) = texts()
            .find(|(_, node, _)| node.labelled_by().contains(label))
            .expect("Detected value");
        value.to_owned()
    }

    fn clip(&self) -> Value {
        self.session.document().manifest()["tracks"][0]["audioClips"][0].clone()
    }

    fn apply(&mut self, edits: &[Command]) {
        let stamp = self.session.stamp();
        self.session.apply(stamp, edits).unwrap();
    }
}

#[test]
fn f0945_to_transients_pins_hits_to_quarter_beats_in_one_undo_step_and_survives_reload() {
    let mut panel = Panel::new(json!({"warpMode": 5}));
    assert_eq!(panel.detected(), "—");
    let before = panel.session.document().manifest().clone();
    panel.click("To transients");
    let edits = panel.settle();
    panel.apply(&edits);
    assert_eq!(panel.detected(), "100.00 BPM");
    let clip = panel.clip();
    assert_eq!(clip["warpEnabled"], 1);
    assert_eq!(clip["warpMode"], 0, "Beats");
    assert_eq!(clip["warpBeats"], 8.0);
    let markers: Vec<_> = clip["warpMarkers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|marker| {
            (
                marker["src"].as_f64().unwrap(),
                marker["beat"].as_f64().unwrap(),
            )
        })
        .collect();
    let at = |beat: usize| (beat * BEAT) as f64;
    assert_eq!(
        markers,
        [
            (0.0, 0.0),
            (at(1), 1.0),
            (at(2), 2.0),
            (at(3) + 1920.0, 3.0),
            (at(4), 4.0),
            (at(5), 5.0),
            (at(6), 6.0),
            (at(7), 7.0),
            (at(8), 8.0),
        ]
    );

    let after = panel.session.document().manifest().clone();
    let stamp = panel.session.stamp();
    panel.session.undo(stamp).unwrap();
    assert_eq!(panel.session.document().manifest(), &before);
    assert!(!panel.session.can_undo(), "one step");
    let stamp = panel.session.stamp();
    panel.session.redo(stamp).unwrap();
    assert_eq!(panel.session.document().manifest(), &after);
    let saved = panel.temp.path().join("saved.nota");
    ndms_storage::save_as(panel.session.document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    let reopened = &reopened.manifest()["tracks"][0]["audioClips"][0];
    for key in ["warpEnabled", "warpMode", "warpBeats", "warpMarkers"] {
        assert_eq!(reopened[key], clip[key], "{key}");
    }
}

#[test]
fn f0945_detect_tempo_spans_the_whole_clip_evenly_and_keeps_the_warp_mode() {
    let mut panel = Panel::new(json!({
        "warpEnabled": 1, "warpMode": 3, "warpBeats": 5, "warpPlayStart": 1, "warpPlayEnd": 4,
        "warpMarkers": [{"src": 0, "beat": 0}, {"src": 9000, "beat": 2}, {"src": 230_400, "beat": 5}]
    }));
    panel.click("Detect tempo");
    let edits = panel.settle();
    panel.apply(&edits);
    let clip = panel.clip();
    assert_eq!(clip["warpMode"], 3);
    assert_eq!(clip["warpBeats"], 8.0);
    assert_eq!(
        clip["warpMarkers"],
        json!([{"beat": 0.0, "src": 0.0}, {"beat": 8.0, "src": 230_400.0}])
    );
    let played = |key: &str| clip[key].as_f64().unwrap_or(0.0);
    assert_eq!([played("warpPlayStart"), played("warpPlayEnd")], [0.0; 2]);
    assert_eq!(panel.detected(), "100.00 BPM");
}

/// A clip warped to 125 BPM and cut at beat 3. Its halves share the stretch made before the cut.
fn split_halves(reversed: bool) -> Panel {
    let mut panel = Panel::new(json!({
        "warpEnabled": 1,
        "warpMode": 1,
        "warpBeats": 10.0,
        "reversed": reversed,
        "warpMarkers": [{"src": 0, "beat": 0}, {"src": BEAT * 8, "beat": 10}],
    }));
    let track = panel.session.track_id(0).unwrap();
    let clip = panel.session.clip_id(track, ClipKind::Audio, 0).unwrap();
    panel.apply(&[Command::SplitAudioClipAtBeat {
        clip,
        beat: 3.0,
        fade_at_cut: false,
    }]);
    assert!(panel.clip()["warpSourceWindow"].is_object());
    panel
}

#[test]
fn f0945_a_split_half_detects_its_whole_source_and_plays_all_of_it() {
    for reversed in [false, true] {
        for (button, mode, markers) in [("Detect tempo", 1, 2), ("To transients", 0, 9)] {
            let mut panel = split_halves(reversed);
            let before = panel.session.document().manifest().clone();
            panel.click(button);
            let edits = panel.settle();
            panel.apply(&edits);
            let clip = panel.clip();
            assert_eq!(clip["warpMarkers"].as_array().unwrap().len(), markers);
            assert_eq!(clip["warpBeats"], 8.0, "{button}");
            assert_eq!(clip["warpMode"], mode, "{button}");
            for window in ["warpPlayStart", "warpPlayEnd"] {
                assert_eq!(clip[window].as_f64().unwrap_or(0.0), 0.0, "{button}");
            }
            assert!(clip["warpSourceWindow"].is_null(), "{button}");
            assert_eq!(panel.detected(), "100.00 BPM");
            let after = panel.session.document().manifest().clone();
            panel.session.undo(panel.session.stamp()).unwrap();
            assert_eq!(panel.session.document().manifest(), &before);
            panel.session.redo(panel.session.stamp()).unwrap();
            assert_eq!(panel.session.document().manifest(), &after);
        }
    }
}

#[test]
fn f0945_a_split_half_can_drop_its_warp_and_get_the_same_markers_back() {
    let mut panel = split_halves(false);
    let half = panel.clip();
    let (toggle, _) = panel.control("Warp");
    let mut click = || {
        let request = ActionRequest {
            action: Action::Click,
            target: toggle,
            data: None,
        };
        let (_, edits) = panel.frame(0, vec![Event::AccessKitActionRequest(request)]);
        panel.apply(&edits);
        panel.clip()
    };
    let bypassed = click();
    assert_eq!(bypassed["warpEnabled"], 0);
    let restored = click();
    assert_eq!(restored["warpEnabled"], 1);
    for field in ["warpMarkers", "warpBeats", "warpPlayStart", "warpPlayEnd"] {
        assert_eq!(bypassed[field], half[field], "{field}");
        assert_eq!(restored[field], half[field], "{field}");
    }
}

#[test]
fn f0945_a_split_half_takes_a_new_recorded_tempo() {
    let mut panel = split_halves(false);
    let (target, _) = panel.control("Double recorded tempo");
    let request = ActionRequest {
        action: Action::Click,
        target,
        data: None,
    };
    let (_, edits) = panel.frame(0, vec![Event::AccessKitActionRequest(request)]);
    panel.apply(&edits);
    let clip = panel.clip();
    assert_eq!(clip["warpBeats"], 20.0);
    assert_eq!(clip["warpPlayStart"].as_f64().unwrap_or(0.0), 0.0);
    assert_eq!(clip["warpPlayEnd"], 6.0);
    assert!(clip["warpSourceWindow"].is_null());
}

#[test]
fn f0945_detect_tempo_warps_plain_audio_without_changing_its_pitch() {
    let mut panel = Panel::new(json!({}));
    panel.click("Detect tempo");
    let edits = panel.settle();
    panel.apply(&edits);
    let clip = panel.clip();
    assert_eq!(
        (&clip["warpEnabled"], &clip["warpMode"]),
        (&json!(1), &json!(3))
    );
}

#[test]
fn f0945_audio_without_a_pulse_is_left_alone() {
    let mut panel = Panel::with_audio(json!({}), vec![[0.2; 2]; RATE * 2]);
    for label in ["Detect tempo", "To transients"] {
        panel.click(label);
        assert_eq!(panel.settle(), [], "{label}");
        assert_eq!(panel.detected(), "—");
    }
}

#[test]
fn f0945_first_warp_follows_the_detected_tempo_and_a_later_one_restores_the_markers() {
    let mut panel = Panel::new(json!({}));
    panel.click("Warp");
    let edits = panel.settle();
    panel.apply(&edits);
    assert_eq!(
        panel.clip()["warpBeats"],
        8.0,
        "100 BPM material at 120 BPM"
    );
    assert_eq!(panel.clip()["warpMode"], 3, "Complex");
    assert_eq!(
        panel.detected(),
        "—",
        "the original reports only its two buttons"
    );

    let mut flat = Panel::with_audio(json!({}), vec![[0.2; 2]; RATE * 2]);
    flat.click("Warp");
    let edits = flat.settle();
    flat.apply(&edits);
    assert_eq!(flat.clip()["warpEnabled"], 1);
    assert_eq!(flat.clip()["warpBeats"], 4.0, "two seconds at 120 BPM");
}

// ClipWarpOps.cpp:183-193: a trim without Warp leaves the markers. They come back with the region
// that they were set for, and Warp follows the tempo of any other region.
#[test]
fn f0945_markers_wait_for_their_region_while_warp_is_off() {
    let mut panel = Panel::new(json!({}));
    panel.click("To transients");
    let edits = panel.settle();
    panel.apply(&edits);
    let markers = panel.clip()["warpMarkers"].clone();
    assert!(markers.as_array().unwrap().len() > 2);
    let id = panel.session.track_id(0).unwrap();
    let clip = panel.session.clip_id(id, ClipKind::Audio, 0).unwrap();
    let trim = |length_frames| Command::SetAudioClipTrim {
        clip,
        source_offset_frames: 0.,
        length_frames,
    };
    let warp = |panel: &mut Panel| {
        let (target, _) = panel.control("Warp");
        let request = ActionRequest {
            action: Action::Click,
            target,
            data: None,
        };
        panel
            .frame(0, vec![Event::AccessKitActionRequest(request)])
            .1
    };
    let off = warp(&mut panel);
    panel.apply(&off);
    assert_eq!(panel.clip()["warpEnabled"].as_i64().unwrap_or(0), 0);
    panel.apply(&[trim(BEAT as u64 * 4)]);
    assert_eq!(panel.clip()["warpMarkers"], markers);

    // Half of the material: the click detects its tempo before it edits.
    assert_eq!(warp(&mut panel), []);
    let on = panel.settle();
    let waiting = panel.session.stamp();
    panel.apply(&on);
    assert_eq!(panel.clip()["warpEnabled"], 1);
    assert_eq!(panel.clip()["warpBeats"], 4.);
    assert_ne!(panel.clip()["warpMarkers"], markers);
    panel.session.undo(panel.session.stamp()).unwrap();
    assert!(panel.session.stamp() != waiting);
    assert_eq!(panel.clip()["warpMarkers"], markers);

    // All of it again: the markers play at once.
    panel.apply(&[trim(BEAT as u64 * 8)]);
    let on = warp(&mut panel);
    assert!(!on.is_empty());
    panel.apply(&on);
    assert_eq!(panel.clip()["warpEnabled"], 1);
    assert_eq!(panel.clip()["warpMarkers"], markers);
}

#[test]
fn f0945_an_edit_to_the_clip_or_another_selection_discards_a_running_detection() {
    let mut panel = Panel::new(json!({}));
    panel.click("Detect tempo");
    let clip = panel
        .session
        .clip_id(panel.session.track_id(0).unwrap(), ClipKind::Audio, 0)
        .unwrap();
    panel.apply(&[Command::SetClipReversed {
        clip,
        reversed: true,
    }]);
    assert_eq!(panel.settle(), []);

    panel.click("Detect tempo");
    assert_eq!(panel.frame(1, vec![]).1, []);
    assert_eq!(panel.settle(), []);
    assert_eq!(panel.detected(), "—");
}

#[test]
fn f0945_a_rewarped_clip_plays_its_old_warp_until_the_new_one_takes_over_in_place() {
    const BLOCK: usize = 480;
    const BLOCKS: usize = 200;
    const PUBLISHED: usize = 130;
    // A hit on every beat over a tone that never falls silent.
    let frames = (0..BEAT * 8)
        .map(|frame| {
            let accent = if frame % BEAT < 960 { 0.6 } else { 0.2 };
            [(frame as f32 * 0.05).sin() * accent; 2]
        })
        .collect();
    let mut panel = Panel::with_audio(
        json!({"warpEnabled": 1, "warpMode": 3, "warpBeats": 9}),
        frames,
    );
    let prepare = |panel: &Panel| {
        ndms_engine::Renderer::prepare(panel.session.document(), RATE as u32).unwrap()
    };
    let reference = |panel: &Panel| prepare(panel).render(BLOCK * BLOCKS, BLOCK).unwrap().frames;
    let old = reference(&panel);
    let stamp = |revision| ndms_realtime::GraphStamp {
        generation: 1,
        revision,
    };
    let (mut control, mut audio) = ndms_realtime::connect(prepare(&panel), stamp(0));
    control.play();
    panel.click("To transients");
    let edits = panel.settle();
    panel.apply(&edits);
    let new = reference(&panel);

    let mut heard = vec![[0.0; 2]; BLOCK * BLOCKS];
    for (index, block) in heard.chunks_mut(BLOCK).enumerate() {
        if index == PUBLISHED {
            control.publish(stamp(1), prepare(&panel)).unwrap();
        }
        audio.process(block);
    }
    let switch = BLOCK * PUBLISHED;
    assert!(old[switch..] != new[switch..]);
    assert!(heard[..switch] == old[..switch], "the old warp plays on");
    assert!(
        heard[switch..] == new[switch..],
        "the new one starts in place"
    );
    let loud = |block: &[[f32; 2]]| block.iter().any(|frame| frame[0].abs() > 0.05);
    assert!(heard.chunks(BLOCK).all(loud), "no silent block");
}

#[test]
fn f0945_the_warp_controls_speak_the_chosen_language() {
    let mut panel = Panel::new(json!({}));
    panel.click("Detect tempo");
    let warped = panel.settle();
    panel.apply(&warped);
    let labels = |panel: &mut Panel| {
        let (nodes, _) = panel.frame(0, vec![]);
        let mut labels: Vec<_> = nodes
            .iter()
            .filter_map(|(_, node)| node.label().or_else(|| node.value()))
            .map(str::to_owned)
            .collect();
        labels.sort();
        labels
    };
    let pairs = [
        ("Warp", "ワープ"),
        ("Warp mode", "ワープの方式"),
        ("Tempo", "テンポ"),
        ("Halve recorded tempo", "元のテンポを半分にする"),
        ("Double recorded tempo", "元のテンポを倍にする"),
        ("Detect tempo", "テンポを検出"),
        ("To transients", "アタックに合わせる"),
        ("Detected", "検出したテンポ"),
        ("Warp waveform", "ワープの波形"),
    ];
    let english = labels(&mut panel);
    panel.editor.language = Language::Japanese;
    let japanese = labels(&mut panel);
    for (before, after) in pairs {
        assert!(english.iter().any(|label| label == before), "{before}");
        assert!(japanese.iter().any(|label| label == after), "{after}");
        // The clip panel's own section header still says "Warp".
        let english_left = japanese.iter().any(|label| label == before);
        assert!(before == "Warp" || !english_left, "{before}");
    }
}
