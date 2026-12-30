// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, Key, Modifiers, Pos2, RawInput, Rect, Shape};

use crate::{Desktop, Transition};

mod export;
mod library;
mod patch;
mod samples;
mod starter;

use super::{DeviceKind, Notice, ProgramDigest, ProjectSession, RATE, device, mono_wav, project};

const CASES: [(DeviceKind, &str, &str, &str); 3] = [
    (
        DeviceKind::Audio,
        "Custom Audio Effect",
        super::EFFECT,
        "export default device({params:{amount:number(50,0,100)}, process(l,r){return [l*amount/100,r*amount/100];}});",
    ),
    (
        DeviceKind::Midi,
        "Custom MIDI Effect",
        super::MIDI,
        "export default device({kind:'midi', params:{amount:number(50,0,100)}, onNote(n){send({...n,pitch:n.pitch+amount/5});}});",
    ),
    (
        DeviceKind::Instrument,
        "Custom Instrument",
        super::INSTRUMENT,
        "const a = sample(); export default device({kind:'instrument', params:{amount:number(50,0,100)}, voice:{process(){return [a.read(0)*note.pitch/127*amount/100,a.read(0)*note.pitch/127*amount/100];}}});",
    ),
];

struct Editor {
    ctx: Context,
    app: Desktop,
    picked_file: Option<std::path::PathBuf>,
}

impl Editor {
    fn open(path: &std::path::Path) -> Self {
        Self::open_with_storage(path, None)
    }

    fn open_with_storage(path: &std::path::Path, storage: Option<&dyn eframe::Storage>) -> Self {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut app = Desktop::empty(None, vec![]);
        app.playback.load_custom_approvals(storage);
        app.perform(Transition::Open(path.to_path_buf()), &ctx);
        assert_eq!(app.path(), Some(path));
        Self {
            ctx,
            app,
            picked_file: None,
        }
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<egui::epaint::ClippedShape> {
        self.frame_with_files(events, vec![])
    }

    fn frame_with_files(
        &mut self,
        events: Vec<Event>,
        dropped_files: Vec<egui::DroppedFile>,
    ) -> Vec<egui::epaint::ClippedShape> {
        self.run_frame(events, dropped_files).shapes
    }

    fn run_frame(
        &mut self,
        events: Vec<Event>,
        dropped_files: Vec<egui::DroppedFile>,
    ) -> egui::FullOutput {
        self.run_frame_at(None, events, dropped_files)
    }

    fn run_frame_at(
        &mut self,
        time: Option<f64>,
        events: Vec<Event>,
        dropped_files: Vec<egui::DroppedFile>,
    ) -> egui::FullOutput {
        let action = match self.picked_file.take() {
            Some(path) => self.app.device_editor.poll_custom_action_with_file(path),
            None => self.app.device_editor.poll_custom_action(),
        };
        if let Some(action) = action {
            let notice = self.app.apply_custom_device_action(action, &self.ctx);
            self.app.device_editor.receive_custom_notice(notice);
        }
        let session = &self.app.workspace.as_ref().unwrap().session;
        let playback = &self.app.playback;
        let editor = &mut self.app.device_editor;
        let track = session.track_id(0).unwrap();
        editor.refresh(session, Some(track));
        let mut commands = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 2400.0))),
                events,
                dropped_files,
                time,
                ..Default::default()
            },
            |ctx| {
                playback.publish_custom_readbacks(ctx);
                editor.capture_patch_shortcuts(ctx);
                egui::SidePanel::right("custom-roundtrip")
                    // The Inspector opens the selected card alone, so a label names one control.
                    .exact_width(270.0)
                    .show(ctx, |ui| {
                        editor.show(ui, session, Some(track), &mut commands)
                    });
            },
        );
        if !commands.is_empty() {
            self.app
                .dispatch(crate::Action::Commands(commands), &self.ctx);
        }
        output
    }

    fn click(&mut self, label: &str) {
        let shapes = self.frame(vec![]);
        self.click_at(
            text_positions(&shapes, label)
                .next()
                .unwrap_or_else(|| panic!("missing {label:?}")),
        );
    }

    fn click_at(&mut self, pos: Pos2) {
        let mut events = vec![Event::PointerMoved(pos)];
        events.extend([true, false].map(|pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }));
        self.frame(events);
    }

    fn replace_text(&mut self, replacement: &str) {
        self.frame(vec![
            key(Key::A, Modifiers::COMMAND),
            Event::Paste(replacement.into()),
        ]);
    }

    fn edit_source(&mut self, old: &str, new: &str) {
        self.click("Inspect saved source");
        self.click("Edit source");
        self.click(old);
        self.replace_text(new);
        self.click("Validate draft");
        self.click("Save source");
        self.frame(vec![]);
        self.frame(vec![]);
    }

    fn set_parameter(&mut self, old: &str, new: &str) {
        let shapes = self.frame(vec![]);
        if text_positions(&shapes, old).next().is_none() {
            self.click("Program parameters");
        }
        self.click(old);
        self.replace_text(new);
        self.frame(vec![key(Key::Enter, Modifiers::NONE)]);
        self.frame(vec![]);
    }

    fn approve_all(&mut self) {
        for (_, label, _, _) in CASES {
            self.click(label);
            self.click("Inspect saved source");
            self.click("Approve this version");
            self.frame(vec![]);
        }
    }

    fn verify(&mut self, head: bool, approved: bool) {
        for (stage, _, _, original) in CASES {
            let session = &self.app.workspace.as_ref().unwrap().session;
            let notice = self
                .app
                .playback
                .apply_custom_action(
                    session,
                    super::Action::Inspect {
                        stamp: session.stamp(),
                        device: device(session, stage).into(),
                    },
                )
                .unwrap()
                .unwrap();
            let Notice::Inspected {
                review, telemetry, ..
            } = notice
            else {
                panic!("expected review for {stage:?}");
            };
            let expected = if head {
                original.replace("number(50", "number(40")
            } else {
                original.into()
            };
            assert_eq!(review.source, expected, "{stage:?} source");
            assert_eq!(telemetry.is_some(), approved, "{stage:?} approval");
            let parameters = &review.validation.as_ref().unwrap().parameters;
            assert_eq!(parameters.len(), 1);
            assert_eq!(
                review.normalized(&parameters[0]),
                if head { 0.75 } else { 0.25 },
                "{stage:?} parameter"
            );
            if stage == DeviceKind::Instrument {
                let sample = ProgramDigest::of(&mono_wav());
                let expected = if head { [0; 32] } else { *sample.as_bytes() };
                assert_eq!(review.samples[0], expected);
                if !head {
                    let path = session
                        .document()
                        .resolve_bundle_file(&format!("custom/samples/{sample}.wav"))
                        .unwrap();
                    assert_eq!(std::fs::read(path).unwrap(), mono_wav());
                }
            }
        }

        let pcm = self.render();
        if approved && !head {
            let expected = (65.0 / 127.0) * std::f32::consts::FRAC_1_SQRT_2 * 0.25 * 0.25;
            assert!(
                pcm[32]
                    .iter()
                    .all(|sample| (*sample - expected).abs() < 1e-6),
                "{:?}",
                pcm[32]
            );
        } else {
            assert_eq!(pcm, [[0.0; 2]; 128]);
        }
    }

    fn approved(&mut self, stage: DeviceKind, slot: usize) -> bool {
        let session = &self.app.workspace.as_ref().unwrap().session;
        let mut device = device(session, stage);
        device.id = session.device_id(device.track, stage, slot).unwrap();
        let notice = self
            .app
            .playback
            .apply_custom_action(
                session,
                super::Action::Inspect {
                    stamp: session.stamp(),
                    device: device.into(),
                },
            )
            .unwrap();
        matches!(
            notice,
            Some(Notice::Inspected {
                telemetry: Some(_),
                ..
            })
        )
    }

    fn render(&self) -> [[f32; 2]; 128] {
        let session = self.session();
        let plan = self.app.playback.hosted_plan(session).unwrap();
        let mut renderer = plan
            .prepare_custom_offline(session.document(), RATE)
            .unwrap();
        let mut pcm = [[0.0; 2]; 128];
        renderer
            .process_with_cue(&mut pcm, &mut [[0.0; 2]; 128])
            .unwrap();
        pcm
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        modifiers,
        pressed: true,
        repeat: false,
        physical_key: None,
    }
}

fn text_positions<'a>(
    shapes: &'a [egui::epaint::ClippedShape],
    label: &'a str,
) -> impl Iterator<Item = Pos2> + 'a {
    fn find(shape: &Shape, label: &str) -> Option<Pos2> {
        match shape {
            Shape::Text(text) if text.galley.text() == label => {
                Some(text.pos + text.galley.rows[0].size * 0.5)
            }
            Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, label)),
            _ => None,
        }
    }
    shapes.iter().filter_map(|shape| find(&shape.shape, label))
}

#[test]
fn custom_instrument_card_counts_sounding_voices() {
    let folder = tempfile::tempdir().unwrap();
    let song = folder.path().canonicalize().unwrap().join("Voices.nota");
    project(&song);
    let mut editor = Editor::open(&song);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    assert!(
        text_positions(&editor.frame(vec![]), "Voices 0/8")
            .next()
            .is_some()
    );

    editor.click("Approve this version");
    let approve = editor.app.device_editor.poll_custom_action().unwrap();
    let session = editor.session();
    let mut approvals = super::Approvals::default();
    let notice = approvals.apply(session, approve).unwrap();
    assert!(matches!(notice, Notice::Approved { .. }));
    let plan = approvals.plan(session).unwrap();
    let document = plan.prepare_document(session.document()).unwrap();
    let mut renderer =
        ndms_engine::Renderer::prepare_with_custom(&document, RATE, plan.programs()).unwrap();
    editor
        .app
        .device_editor
        .receive_custom_notice(Ok(Some(notice)));
    renderer.process(&mut [[0.0; 2]; 128]);
    assert!(
        text_positions(&editor.frame(vec![]), "Voices 1/8")
            .next()
            .is_some()
    );

    renderer.seek(0);
    assert!(
        text_positions(&editor.frame(vec![]), "Voices 0/8")
            .next()
            .is_some()
    );
}

#[test]
fn reselected_custom_card_keeps_the_stop_reason_and_its_restart_button() {
    const REASON: &str = "Non-finite DSP output at 1:1.0.";
    const APPROVAL: &str =
        "Custom DSP needs approval. You can remember approval for this exact source and samples.";
    let folder = tempfile::tempdir().unwrap();
    let song = folder.path().canonicalize().unwrap().join("Fault.nota");
    super::project_with_effect(
        &song,
        "export default device({process(l, r) { return [(l + 2) * 1e38 * 1e38, r]; }});",
    );
    let mut editor = Editor::open(&song);
    let shows = |editor: &mut Editor, text: &str| {
        text_positions(&editor.frame(vec![]), text).next().is_some()
    };
    let play_one_block = |editor: &Editor| {
        let session = editor.session();
        let plan = editor.app.playback.live_custom_plan(session);
        let document = plan.prepare_document(session.document()).unwrap();
        ndms_engine::Renderer::prepare_with_custom(&document, RATE, plan.programs())
            .unwrap()
            .process(&mut [[0.0; 2]; 128]);
    };
    editor.click("Custom Audio Effect");
    assert!(shows(&mut editor, APPROVAL));
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    play_one_block(&editor);
    assert!(shows(&mut editor, REASON));

    editor.click("Custom MIDI Effect");
    assert!(shows(&mut editor, APPROVAL));
    editor.click("Custom Audio Effect");
    assert!(shows(&mut editor, REASON));
    assert!(!shows(&mut editor, APPROVAL));

    // CustomDeviceCore::clearFault drops the reason at once, before the next audio block.
    editor.click("Clear DSP fault");
    editor.frame(vec![]);
    assert!(!shows(&mut editor, REASON));
    assert!(!shows(&mut editor, "Clear DSP fault"));
    assert!(!shows(&mut editor, APPROVAL));

    play_one_block(&editor);
    assert!(shows(&mut editor, "Clear DSP fault"));
    editor.click("Revoke approval");
    let revoked = editor.frame(vec![]);
    assert!(text_positions(&revoked, APPROVAL).next().is_some());
    assert!(text_positions(&revoked, "Clear DSP fault").next().is_none());
}

#[test]
fn custom_card_names_a_missing_program_and_notices_its_return() {
    const MISSING: &str = "Saved DSP source unavailable. Restore the original program from a backup, then inspect again.";
    let folder = tempfile::tempdir().unwrap();
    let song = folder.path().canonicalize().unwrap().join("Missing.nota");
    let (_, source) = project(&song);
    let mut editor = Editor::open(&song);
    let file = editor
        .session()
        .document()
        .resolve_bundle_file(&source)
        .unwrap();
    let program = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    editor.click("Custom Audio Effect");
    let missing = editor.frame(vec![]);
    assert!(text_positions(&missing, MISSING).next().is_some());
    assert!(!missing.iter().any(|shape| {
        matches!(&shape.shape, Shape::Text(text) if text.galley.text().contains("needs approval"))
    }));

    std::fs::write(&file, program).unwrap();
    // The card looks again twice a second, so step the clock past one interval.
    let output = editor.run_frame_at(Some(10.0), vec![], vec![]);
    assert!(text_positions(&output.shapes, MISSING).next().is_none());
}

#[test]
fn custom_editor_save_as_checkout_and_restart_restore_content_without_new_grants() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let original = root.join("Original.nota");
    project(&original);
    let mut editor = Editor::open(&original);

    for (_, label, initial, source) in CASES {
        editor.click(label);
        editor.edit_source(initial, source);
        editor.set_parameter("50", "25");
    }
    editor.verify(false, false);
    editor.approve_all();
    editor.verify(false, true);

    let copy = root.join("Copy.nota");
    assert!(
        editor.app.save_to(&editor.ctx, &copy, false),
        "{:?}",
        editor.app.notice.as_ref().map(|notice| &notice.message)
    );
    editor.verify(false, true);
    Editor::open(&copy).verify(false, false);
    let initial = ndms_history::read_history(&copy).unwrap();
    assert_eq!(initial.versions.len(), 1);
    let older = initial.versions.into_iter().next().unwrap();
    assert_eq!(initial.head.as_ref(), Some(&older.id));

    for (_, label, _, source) in CASES {
        editor.click(label);
        editor.edit_source(source, &source.replace("number(50", "number(40"));
        editor.set_parameter("25", "75");
    }
    editor.click("Sample slots");
    let shapes = editor.frame(vec![]);
    let bound = text_positions(&shapes, "Slot 1 · Bound").next().unwrap();
    // The key wraps under the name of the slot in the narrow card.
    let remove = text_positions(&shapes, "Remove")
        .filter(|pos| pos.y > bound.y - 5.0)
        .min_by(|a, b| a.y.total_cmp(&b.y))
        .filter(|pos| pos.y - bound.y < 60.0)
        .unwrap();
    editor.click_at(remove);
    editor.frame(vec![]);
    editor.verify(true, false);
    editor.approve_all();
    editor.verify(true, true);

    let newer = root.join("Newer.nota");
    assert!(
        editor.app.save_to(&editor.ctx, &newer, true),
        "{:?}",
        editor.app.notice.as_ref().map(|notice| &notice.message)
    );
    let history = ndms_history::read_history(&newer).unwrap();
    assert_eq!(history.versions.len(), 2);
    assert_ne!(history.head.as_deref(), Some(older.id.as_str()));

    let restored = root.join("Restored.nota");
    editor.app.perform(
        Transition::Checkout {
            id: older.id,
            destination: restored.clone(),
        },
        &editor.ctx,
    );
    assert_eq!(
        editor.app.path(),
        Some(restored.as_path()),
        "{:?}",
        editor.app.notice.as_ref().map(|notice| &notice.message)
    );
    editor.verify(false, false);
    editor.approve_all();
    editor.verify(false, true);
    editor
        .app
        .perform(Transition::Open(restored.clone()), &editor.ctx);
    editor.verify(false, false);
    editor.approve_all();
    let mut store = MemoryStorage::default();
    eframe::App::save(&mut editor.app, &mut store);
    drop(editor);

    Editor::open_with_storage(&restored, Some(&store)).verify(false, false);
}

#[test]
fn invalid_saved_dsp_card_shows_reason_and_leaves_the_audio_bypassed() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().canonicalize().unwrap().join("Invalid.nota");
    let (_, source_file) = project(&path);
    let invalid =
        "export default device({\n  process(l, r) {\n    return [invalidDsp(l), r];\n  },\n});";
    std::fs::write(path.join(source_file), invalid).unwrap();
    let mut editor = Editor::open(&path);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    let baseline = editor.render();
    let dry = (60.0 / 127.0) * std::f32::consts::FRAC_1_SQRT_2;
    assert!((baseline[32][0] - dry).abs() < 1e-6);

    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    let shapes = editor.frame(vec![]);
    let diagnostic = "line 3, column 13: unknown DSP function \"invalidDsp\"";
    assert!(text_positions(&shapes, diagnostic).next().is_some());
    editor.click("Approve this version");
    let shapes = editor.frame(vec![]);
    assert!(text_positions(&shapes, diagnostic).next().is_some());
    assert_eq!(editor.render(), baseline);
}

#[test]
fn legacy_device_packages_load_as_drafts_and_need_separate_playback_approval() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let project_path = root.join("Package.nota");
    project(&project_path);

    let mut wav = mono_wav();
    for frame in wav[44..].chunks_exact_mut(4) {
        frame.copy_from_slice(&0.5_f32.to_le_bytes());
    }
    let fingerprint = ProgramDigest::of(&wav).to_string();
    let mut editor = Editor::open(&project_path);

    for (stage, label, _, source) in CASES {
        let kind = match stage {
            DeviceKind::Audio => "audioEffect",
            DeviceKind::Midi => "midiEffect",
            DeviceKind::Instrument => "instrument",
        };
        let mut package = serde_json::json!({
            "format": "nota.device",
            "formatVersion": 1,
            "id": "a54f18bd-b780-4821-b4d9-e3aba36ae954",
            "kind": kind,
            "name": "Synthetic device package",
            "source": source,
        });
        if stage == DeviceKind::Instrument {
            package["samples"] = serde_json::json!([fingerprint]);
            package["sampleData"] = serde_json::json!({
                (&fingerprint): "UklGRiwAAABXQVZFZm10IBAAAAADAAEAgLsAAADuAgAEACAAZGF0YQgAAAAAAAA/AAAAPw=="
            });
        }
        let path = root.join(format!("{kind}.notadevice"));
        std::fs::write(&path, serde_json::to_vec(&package).unwrap()).unwrap();

        let before = editor.session().stamp();
        editor.click(label);
        editor.click("Inspect saved source");
        editor.click("Edit source");
        editor.click("Load DSP file into draft…");
        editor.picked_file = Some(path);
        let shapes = editor.frame(vec![]);
        assert!(text_positions(&shapes, source).next().is_some());
        editor.click("Save source");
        assert_eq!(editor.session().stamp(), before);
        editor.click("Validate draft");
        editor.click("Save source");
        assert_eq!(editor.session().stamp().revision, before.revision + 1);
        editor.frame(vec![]);
        let shapes = editor.frame(vec![]);
        assert!(text_positions(&shapes, source).next().is_some());
        assert!(
            text_positions(&shapes, "Approve this version")
                .next()
                .is_some()
        );
        assert_eq!(editor.render(), [[0.0; 2]; 128]);
    }

    editor.approve_all();
    let expected = (70.0 / 127.0) * std::f32::consts::FRAC_1_SQRT_2 * 0.5 * 0.5 * 0.5;
    let frames = editor.render();
    assert!(
        frames[32]
            .iter()
            .all(|sample| (*sample - expected).abs() < 1e-6),
        "{:?}",
        frames[32]
    );
    let path = editor
        .session()
        .document()
        .resolve_bundle_file(&format!("custom/samples/{fingerprint}.wav"))
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), wav);
}

#[derive(Default)]
struct MemoryStorage(std::collections::BTreeMap<String, String>);

impl eframe::Storage for MemoryStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn flush(&mut self) {}
}

#[test]
fn remembered_custom_dsp_survives_save_as_checkout_and_restart_until_forgotten() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let original = root.join("Original.nota");
    project(&original);
    let mut store = MemoryStorage::default();
    let mut editor = Editor::open_with_storage(&original, Some(&store));
    for (_, label, initial, source) in CASES {
        editor.click(label);
        editor.edit_source(initial, source);
        editor.set_parameter("50", "25");
        editor.click("Approve and remember on this computer");
        editor.frame(vec![]);
    }
    editor.verify(false, true);

    let copy = root.join("Copy.nota");
    assert!(editor.app.save_to(&editor.ctx, &copy, false));
    editor.verify(false, true);
    eframe::App::save(&mut editor.app, &mut store);
    drop(editor);

    let mut editor = Editor::open_with_storage(&copy, Some(&store));
    editor.verify(false, true);
    let initial = ndms_history::read_history(&copy).unwrap();
    assert_eq!(initial.versions.len(), 1);
    let older = initial.versions.into_iter().next().unwrap();
    assert_eq!(initial.head.as_ref(), Some(&older.id));
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.set_parameter("25", "75");
    let newer = root.join("Newer.nota");
    assert!(editor.app.save_to(&editor.ctx, &newer, true));
    let restored = root.join("Restored.nota");
    editor.app.perform(
        Transition::Checkout {
            id: older.id,
            destination: restored.clone(),
        },
        &editor.ctx,
    );
    assert_eq!(editor.app.path(), Some(restored.as_path()));
    editor.verify(false, true);

    editor.click("Custom Instrument");
    editor.click("Revoke approval");
    editor.frame(vec![]);
    assert_eq!(editor.render(), [[0.0; 2]; 128]);
    eframe::App::save(&mut editor.app, &mut store);
    drop(editor);

    let mut editor = Editor::open_with_storage(&restored, Some(&store));
    assert!(!editor.approved(DeviceKind::Instrument, 0));
    assert!(editor.approved(DeviceKind::Audio, 0));
    assert!(editor.approved(DeviceKind::Midi, 0));
    editor.app.perform(Transition::New, &editor.ctx);
    assert!(editor.app.playback.has_remembered_custom_approvals());
    editor
        .app
        .dispatch(crate::Action::ForgetCustomApprovals, &editor.ctx);
    eframe::App::save(&mut editor.app, &mut store);
    assert!(!editor.app.playback.has_remembered_custom_approvals());
    Editor::open_with_storage(&restored, Some(&store)).verify(false, false);
}

#[test]
fn remembered_custom_dsp_revalidates_source_and_sample_bytes_and_revokes_matching_devices() {
    let folder = tempfile::tempdir().unwrap();
    let original = folder.path().canonicalize().unwrap().join("Original.nota");
    let (session, source) = project(&original);
    let mut manifest = session.document().manifest().clone();
    let effects = manifest["tracks"][0]["devices"].as_array_mut().unwrap();
    effects.push(effects[0].clone());
    super::asset(
        &original,
        "project.json",
        serde_json::to_vec(&manifest).unwrap(),
    );
    let mut store = MemoryStorage::default();
    let mut editor = Editor::open_with_storage(&original, Some(&store));
    for (_, label, _, _) in CASES {
        editor.click(label);
        editor.click("Inspect saved source");
        editor.click("Approve and remember on this computer");
        editor.frame(vec![]);
    }
    eframe::App::save(&mut editor.app, &mut store);

    let mut editor = Editor::open_with_storage(&original, Some(&store));
    assert!(editor.approved(DeviceKind::Audio, 0));
    assert!(editor.approved(DeviceKind::Audio, 1));
    let session = &editor.app.workspace.as_ref().unwrap().session;
    let plan = editor.app.playback.hosted_plan(session).unwrap();
    let mut prepared = plan
        .prepare_custom_offline(session.document(), RATE)
        .unwrap();

    let device = device(session, DeviceKind::Audio);
    let action = super::Action::Revoke {
        stamp: session.stamp(),
        device: device.into(),
    };
    editor
        .app
        .playback
        .apply_custom_action(session, action)
        .unwrap();
    assert!(!editor.approved(DeviceKind::Audio, 0));
    assert!(!editor.approved(DeviceKind::Audio, 1));
    assert!(matches!(
        prepared.process_with_cue(&mut [[0.0; 2]; 128], &mut [[0.0; 2]; 128]),
        Err(ndms_engine::RenderError::CustomFault)
    ));

    let wav = mono_wav();
    let sample = original.join(format!("custom/samples/{}.wav", ProgramDigest::of(&wav)));
    let mut changed = wav.clone();
    changed[44..48].copy_from_slice(&0.5_f32.to_le_bytes());
    std::fs::write(&sample, changed).unwrap();
    std::fs::write(
        original.join(&source),
        format!("{}\n// outside edit", super::EFFECT),
    )
    .unwrap();
    let mut edited = Editor::open_with_storage(&original, Some(&store));
    assert!(!edited.approved(DeviceKind::Audio, 0));
    assert!(!edited.approved(DeviceKind::Audio, 1));
    assert!(!edited.approved(DeviceKind::Instrument, 0));
    assert!(edited.approved(DeviceKind::Midi, 0));
    assert_eq!(edited.render(), [[0.0; 2]; 128]);

    std::fs::write(&sample, wav).unwrap();
    std::fs::write(original.join(source), super::EFFECT).unwrap();
    assert!(Editor::open_with_storage(&original, Some(&store)).approved(DeviceKind::Audio, 0));
    eframe::App::save(&mut editor.app, &mut store);
    let mut reopened = Editor::open_with_storage(&original, Some(&store));
    assert!(!reopened.approved(DeviceKind::Audio, 0));
    assert!(!reopened.approved(DeviceKind::Audio, 1));
    assert!(reopened.approved(DeviceKind::Instrument, 0));

    reopened.click("Custom Audio Effect");
    reopened.click("Inspect saved source");
    reopened.click("Approve this version");
    reopened.frame(vec![]);
    reopened
        .app
        .dispatch(crate::Action::ForgetCustomApprovals, &reopened.ctx);
    assert!(reopened.approved(DeviceKind::Audio, 0));
    assert!(!reopened.approved(DeviceKind::Instrument, 0));
    assert!(!reopened.approved(DeviceKind::Midi, 0));
}

#[test]
fn remembering_requires_available_storage_and_respects_its_approval_limit() {
    use super::remembered::{Key, STORAGE_KEY};

    let folder = tempfile::tempdir().unwrap();
    let original = folder.path().canonicalize().unwrap().join("Original.nota");
    project(&original);
    let approve = |editor: &mut Editor| {
        let desktop_session = &editor.app.workspace.as_ref().unwrap().session;
        let review = super::inspect(
            &mut super::Approvals::default(),
            desktop_session,
            DeviceKind::Audio,
        );
        editor.app.playback.apply_custom_action(
            desktop_session,
            super::Action::Remember {
                stamp: desktop_session.stamp(),
                review,
            },
        )
    };
    let mut unavailable = Editor::open(&original);
    let result = approve(&mut unavailable);
    assert!(matches!(result, Err(message) if message.contains("unavailable")));
    assert!(!unavailable.approved(DeviceKind::Audio, 0));

    let mut store = MemoryStorage::default();
    let mut keys: Vec<_> = (0..super::MAX_APPROVALS)
        .map(|i| Key {
            binding: *ProgramDigest::of(&i.to_le_bytes()).as_bytes(),
            program: [0; 32],
        })
        .collect();
    store
        .0
        .insert(STORAGE_KEY.into(), serde_json::to_string(&keys).unwrap());
    let mut full = Editor::open_with_storage(&original, Some(&store));
    assert!(full.app.playback.has_remembered_custom_approvals());
    let result = approve(&mut full);
    assert!(matches!(result, Err(message) if message.contains("limit")));
    assert!(!full.approved(DeviceKind::Audio, 0));

    keys.push(Key {
        binding: [0; 32],
        program: [0; 32],
    });
    store
        .0
        .insert(STORAGE_KEY.into(), serde_json::to_string(&keys).unwrap());
    let rejected = Editor::open_with_storage(&original, Some(&store));
    assert!(!rejected.app.playback.has_remembered_custom_approvals());
}

#[test]
fn f2356_desktop_live_replacement_review_shows_exact_draft_before_approval() {
    let folder = tempfile::tempdir().unwrap();
    let song = folder.path().canonicalize().unwrap().join("Reviewed.nota");
    project(&song);
    let mut editor = Editor::open(&song);
    editor.approve_all();
    let stamp = editor.session().stamp();
    let workspace = editor.app.workspace.as_ref().unwrap();
    let device = device(&workspace.session, DeviceKind::Audio);
    let review = super::Review::read(&workspace.session, device).unwrap();
    editor
        .app
        .playback
        .prepare_test_output(&editor.ctx, &workspace.session, Some(0.0))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while editor
        .app
        .playback
        .custom_review_telemetry(&review, stamp)
        .is_none_or(|t| t.fault().0 != 0)
    {
        assert!(std::time::Instant::now() < deadline);
        editor.app.tick(&editor.ctx);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Edit source");
    editor.click(super::EFFECT);
    let draft = "export default device({ process(l,r){return [l*0.5,r*0.5];} });";
    editor.replace_text(draft);
    editor.click("Review and apply…");
    let shapes = editor.frame(vec![]);
    let disclosure =
        "Approval saves this draft and switches during playback with a 10 ms crossfade.";
    assert!(text_positions(&shapes, draft).next().is_some());
    assert!(text_positions(&shapes, disclosure).next().is_some());
    assert!(
        text_positions(&shapes, "Approve, save and switch")
            .next()
            .is_some()
    );
    assert_eq!(editor.session().stamp(), stamp);
    assert_eq!(
        super::Review::read(editor.session(), device)
            .unwrap()
            .source,
        super::EFFECT
    );
    editor.click("Back to draft");
    assert!(
        text_positions(&editor.frame(vec![]), "Save source")
            .next()
            .is_some()
    );
    assert_eq!(editor.session().stamp(), stamp);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn script_proposal_reaches_the_selected_custom_editor_and_saves_once() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().canonicalize().unwrap().join("Proposal.nota");
    let (initial, _) = project(&path);
    let mut manifest = initial.document().manifest().clone();
    let id = ndms_scripts::new_script_id();
    let file = format!("scripting/{id}.js");
    super::asset(
        &path,
        &file,
        r#"
        tool({name:"Quiet",can:"change",run(){
            const trackId = nota.get_overview().tracks[0].id;
            if (!nota.list().some(op => op.name === "draft_custom_device" && op.safety === "change"))
                throw Error("missing device draft");
            if (!nota.read_custom_device({trackId,deviceIndex:0}).source)
                throw Error("missing selected source");
            return nota.draft_custom_device({ trackId, deviceIndex:0, request:"Quiet",
                source:"export default device({process(l,r){return [l*0.25,r*0.25]}});" });
        }});
    "#,
    );
    manifest["scripting"]["items"] =
        serde_json::json!([{"id":id,"file":file,"kind":"script","name":"Quiet"}]);
    super::asset(
        &path,
        "project.json",
        serde_json::to_vec(&manifest).unwrap(),
    );
    let mut editor = Editor::open(&path);
    let original = editor.session().document().manifest().clone();
    let target = device(editor.session(), DeviceKind::Audio).id;
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    assert!(editor.approved(DeviceKind::Audio, 0));
    editor
        .app
        .run_script_with_selected_effect(&editor.ctx, target);
    editor.app.stop_mcp();
    editor.click("Review Script draft");
    editor.click("Validate draft");
    assert!(editor.approved(DeviceKind::Audio, 0));
    assert_eq!(editor.session().document().manifest(), &original);
    editor.click("Save source");
    editor.frame(vec![]);
    assert_ne!(
        editor.session().document().manifest()["tracks"][0]["devices"][0]["state"],
        original["tracks"][0]["devices"][0]["state"]
    );
    assert!(!editor.approved(DeviceKind::Audio, 0));
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert_eq!(editor.session().document().manifest(), &original);
    assert!(!editor.session().can_undo());
}

#[test]
fn f2356_stopped_apply_reviews_before_changing_project_and_undo_drops_approval() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Stopped.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    let stage = DeviceKind::Audio;
    let target = device(editor.session(), stage);
    let read = |editor: &Editor| super::Review::read(editor.session(), target).unwrap();
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    let dry = editor.render()[0];
    assert!(dry[0] > 0.0);
    let before = editor.session().stamp();
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Edit source");
    editor.click(super::EFFECT);
    editor.replace_text(super::MIDI);
    editor.click("Review and apply…");
    let shapes = editor.frame(vec![]);
    let error = "invalid edit: custom program kind differs from the device kind";
    assert!(text_positions(&shapes, error).next().is_some());
    assert!(
        text_positions(&shapes, "Approve and apply")
            .next()
            .is_none()
    );
    assert_eq!(editor.session().stamp(), before);
    assert!(!editor.approved(stage, 0));
    assert_eq!(editor.render()[0], dry);
    editor.click(super::MIDI);
    let first = "export default device({process(l,r){return [l*0.25,r*0.25];}});";
    editor.replace_text(first);
    editor.click("Review and apply…");
    let shapes = editor.frame(vec![]);
    assert!(text_positions(&shapes, first).next().is_some());
    editor.click("Back to draft");
    assert_eq!(editor.session().stamp(), before);
    assert!(!editor.approved(stage, 0));
    assert_eq!(editor.render()[0], dry);
    let second = "export default device({process(l,r){return [l*0.75,r*0.75];}});";
    editor.click(first);
    editor.replace_text(second);
    editor.click("Review and apply…");
    let shapes = editor.frame(vec![]);
    assert!(text_positions(&shapes, second).next().is_some());
    assert_eq!(read(&editor).source, super::EFFECT);
    editor.click("Approve and apply");
    editor.frame(vec![]);
    assert_eq!(editor.session().stamp().revision, before.revision + 1);
    assert_eq!(read(&editor).source, second);
    assert!(editor.approved(stage, 0));
    assert!(!editor.app.playback.has_remembered_custom_approvals());
    assert!((editor.render()[0][0] - dry[0] * 0.75).abs() < 1e-6);
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert_eq!(read(&editor).source, super::EFFECT);
    assert!(!editor.approved(stage, 0));
    assert_eq!(editor.render()[0], dry);
    editor.app.dispatch(crate::Action::Redo, &editor.ctx);
    assert_eq!(read(&editor).source, second);
    assert!(!editor.approved(stage, 0));
    assert_eq!(editor.render()[0], dry);
}

#[test]
fn f2392_stopped_apply_keeps_the_approved_instrument_if_sample_preparation_fails() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Failure.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    let stage = DeviceKind::Instrument;
    let target = device(editor.session(), stage);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    let before = editor.session().stamp();
    let previous = super::Review::read(editor.session(), target).unwrap();
    let original = editor.render();
    editor.click("Edit source");
    editor.click(super::INSTRUMENT);
    editor.replace_text("const s=sample(); export default device({kind:'instrument',voice:{process(){return s.read(0);}}});");
    editor.click("Review and apply…");
    let shapes = editor.frame(vec![]);
    let digest = ProgramDigest::of(&mono_wav());
    assert!(
        text_positions(&shapes, &format!("Sample 1: {digest}"))
            .next()
            .is_some()
    );
    let wav = path.join(format!("custom/samples/{digest}.wav"));
    let moved = folder.path().join("moved.wav");
    std::fs::rename(&wav, &moved).unwrap();
    editor.click("Approve and apply");
    editor.frame(vec![]);
    assert_eq!(editor.session().stamp(), before);
    assert!(!editor.session().can_undo());
    assert_eq!(
        super::Review::read(editor.session(), target)
            .unwrap()
            .source,
        previous.source
    );
    assert!(editor.approved(stage, 0));
    std::fs::rename(moved, wav).unwrap();
    assert_eq!(editor.render(), original);
    editor.click("Review and apply…");
    editor.click("Approve and apply");
    editor.frame(vec![]);
    assert_eq!(editor.session().stamp().revision, before.revision + 1);
    assert!(editor.approved(stage, 0));
    assert!((editor.render()[0][0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
}

#[test]
fn f2392_saved_clip_delivers_pressure_and_mpe_at_the_first_sample_of_a_note() {
    use ndms_session::Command;
    use serde_json::json;

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Expression.nota");
    let (mut session, _) = project(&path);
    let stage = DeviceKind::Instrument;
    let id = device(&session, stage).id;
    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceSource {
                device: id,
                source: "const s=sample(); export default device({kind:'instrument',voice:{
            noteOn(){first=s.read(0);},
            process(){return [first*note.pressure/2, note.slide*note.hz/1760];}
        }});"
                    .into(),
            }],
        )
        .unwrap();
    let mut manifest = session.document().manifest().clone();
    let clip = &mut manifest["tracks"][0]["midiClips"][0];
    clip["notes"] = json!([{"pitch":69,"start":0.001,"length":0.25,"velocity":1.0,
        "mpe":{"bend":[0,12],"slide":[0,0.5]}}]);
    clip["events"] = json!([{"beat":0.001,"pitch":69,"pressure":127}]);
    let document = session.document().clone().with_manifest(manifest).unwrap();
    let saved = folder.path().join("WithExpression.nota");
    crate::files::save_copy(&document, &saved, false).unwrap();
    let mut editor = Editor::open(&saved);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    let frames = editor.render();
    let gain = std::f32::consts::FRAC_1_SQRT_2;
    assert_eq!(frames[..24], [[0.0; 2]; 24]);
    for frame in &frames[24..] {
        assert!(
            (frame[0] - 0.5 * gain).abs() < 1e-6 && (frame[1] - 0.25 * gain).abs() < 1e-6,
            "{frame:?}"
        );
    }
}

#[test]
fn f2392_stopped_apply_accepts_64_voices_but_keeps_state_on_excessive_voice_cost() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Polyphonic.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    let before = editor.session().stamp();
    let previous = editor.render();
    let target = device(editor.session(), DeviceKind::Instrument);
    let excessive = super::Action::ReviewReplacement {
        stamp: before,
        device: target,
        source: "export default device({kind:'instrument',voice:{process(){
            let x = note.hz;
            for(let i=0;i<256;i++){for(let j=0;j<256;j++){x += 1;}}
            return x;
        }}});"
            .into(),
        samples: None,
    };
    assert!(
        editor
            .app
            .apply_custom_device_action(excessive, &editor.ctx)
            .is_err()
    );
    assert_eq!(editor.session().stamp(), before);
    assert!(editor.approved(DeviceKind::Instrument, 0));
    assert_eq!(editor.render(), previous);

    editor.click("Edit source");
    editor.click(super::INSTRUMENT);
    let source = "const s=sample(); export default device({kind:'instrument',voices:64,voice:{process(){return [s.read(0)*note.velocity*note.gate, s.read(1)*note.velocity*note.slide*note.gate];}}});";
    editor.replace_text(source);
    editor.click("Validate draft");
    editor.click("Review and apply…");
    editor.click("Approve and apply");
    editor.frame(vec![]);
    assert_eq!(editor.session().stamp().revision, before.revision + 1);
    assert!(editor.approved(DeviceKind::Instrument, 0));
    assert_eq!(
        editor.render(),
        [[std::f32::consts::FRAC_1_SQRT_2, 0.0]; 128]
    );
    let read = |editor: &Editor| super::Review::read(editor.session(), target).unwrap();
    let changed = read(&editor);
    assert_eq!(changed.source, source);
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert_eq!(read(&editor).source, super::INSTRUMENT);
    assert!(!editor.approved(DeviceKind::Instrument, 0));
    editor.app.dispatch(crate::Action::Redo, &editor.ctx);
    assert_eq!(read(&editor).source, source);
    assert_eq!(read(&editor).samples, changed.samples);
    assert!(!editor.approved(DeviceKind::Instrument, 0));
}

#[test]
fn f2356_stopped_apply_cannot_reuse_a_review_after_revocation() {
    use crate::custom_devices::Action;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Revoked.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    let stage = DeviceKind::Audio;
    let target = device(editor.session(), stage);
    let stamp = editor.session().stamp();
    editor.click("Edit source");
    editor.click(super::EFFECT);
    editor.replace_text("export default device({process(l,r){return [r,l];}});");
    editor.click("Validate draft");
    editor.click("Review and apply…");
    editor.click("Approve and apply");
    let action = editor.app.device_editor.poll_custom_action().unwrap();
    editor
        .app
        .apply_custom_device_action(
            Action::Revoke {
                stamp,
                device: target.into(),
            },
            &editor.ctx,
        )
        .unwrap();
    assert_eq!(editor.session().stamp(), stamp);
    let error = editor
        .app
        .apply_custom_device_action(action, &editor.ctx)
        .err()
        .unwrap();
    assert!(error.contains("approval changed"));
    assert_eq!(editor.session().stamp(), stamp);
    assert_eq!(
        super::Review::read(editor.session(), target)
            .unwrap()
            .source,
        super::EFFECT
    );
    assert!(!editor.approved(stage, 0));
}

#[test]
fn f2356_missing_source_and_waiting_for_first_playback_have_distinct_recovery_text() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Program.nota");
    let (_, source) = project(&root);
    let mut editor = Editor::open(&root);
    editor.click("Custom Audio Effect");
    let saved = dir.path().join("kept.js");
    std::fs::rename(root.join(&source), &saved).unwrap();
    editor.click("Inspect saved source");
    let shapes = editor.frame(vec![]);
    assert!(text_positions(&shapes,"Saved DSP source unavailable. Restore the original program from a backup, then inspect again.").next().is_some());
    assert!(text_positions(&shapes, "Clear DSP fault").next().is_none());
    std::fs::rename(saved, root.join(source)).unwrap();
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    let shapes = editor.frame(vec![]);
    assert!(
        text_positions(&shapes, "Approved. Waiting for the first playback block.")
            .next()
            .is_some()
    );
    assert!(text_positions(&shapes, "Clear DSP fault").next().is_none());
    assert!(!editor.session().is_dirty());
}

#[test]
fn custom_faceplate_edit_requires_fresh_approval_and_preserves_the_script() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Card.nota");
    let script =
        "export default device({params:{wet:percent(25)}, process(l,r){return [l*wet,r*wet];}});";
    super::project_with_effect(&path, script);
    let mut editor = Editor::open(&path);
    let stage = DeviceKind::Audio;
    let target = device(editor.session(), stage);
    let read = |editor: &Editor| super::Review::read(editor.session(), target).unwrap();
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    assert!(editor.approved(stage, 0));
    editor.click("Edit card");
    editor.click("wet");
    editor.click("44");
    editor.frame(vec![]);
    // Card edits stay in draft until applied, so the running device stays approved
    // (Nota CardDesigner.cs:342-346, DeviceEditorWindow.cs:313-329).
    assert!(editor.approved(stage, 0));
    assert_eq!(read(&editor).source, script);
    editor.click("Apply card");
    editor.frame(vec![]);
    let review = read(&editor);
    let patch: serde_json::Value = serde_json::from_str(&review.source).unwrap();
    assert_eq!(patch["blocks"][0]["source"], script);
    assert_eq!(patch["card"]["controls"][1]["size"], 44);
    assert_eq!(
        review.normalized(&review.validation.as_ref().unwrap().parameters[0]),
        0.25
    );
    assert!(!editor.approved(stage, 0));
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert_eq!(read(&editor).source, script);
    editor.app.dispatch(crate::Action::Redo, &editor.ctx);
    assert_eq!(read(&editor).source, review.source);
    assert!(!editor.approved(stage, 0));
}
