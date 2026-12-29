// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::sync::atomic::AtomicBool;

use eframe::egui::{
    Context, Event, Key, Modifiers,
    accesskit::{Action, ActionRequest, Node, NodeId, Role, TreeUpdate},
};
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;

const RATE: u32 = 48_000;

fn load_arrangement(workspace: &mut Workspace) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while workspace.assets.validation.is_none() {
        assert!(std::time::Instant::now() < deadline);
        if workspace.assets.poll() {
            workspace.refresh();
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(workspace.playable());
}

fn frame(ctx: &Context, form: &mut ExportForm, events: Vec<Event>) -> (TreeUpdate, Option<bool>) {
    let mut result = None;
    let output = ctx.run(
        egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 680.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default()
                .show(ctx, |ui| result = form.show(ui, &Translation::default()));
        },
    );
    (output.platform_output.accesskit_update.unwrap(), result)
}

fn control<'a>(tree: &'a TreeUpdate, label: &str) -> (NodeId, &'a Node) {
    tree.nodes
        .iter()
        .find_map(|(id, node)| {
            (node.label().or(node.value()) == Some(label)).then_some((*id, node))
        })
        .unwrap_or_else(|| panic!("Missing visible control {label}"))
}

fn action(target: NodeId, action: Action) -> Event {
    Event::AccessKitActionRequest(ActionRequest {
        action,
        target,
        data: None,
    })
}

fn click(ctx: &Context, form: &mut ExportForm, tree: &TreeUpdate, label: &str) -> Option<bool> {
    frame(
        ctx,
        form,
        vec![action(control(tree, label).0, Action::Click)],
    )
    .1
}

fn edit(ctx: &Context, form: &mut ExportForm, previous: &str, input: &str) -> TreeUpdate {
    let tree = frame(ctx, form, vec![]).0;
    let target = tree
        .nodes
        .iter()
        .find_map(|(id, node)| {
            (node.role() == Role::TextInput && node.value() == Some(previous)).then_some(*id)
        })
        .unwrap_or_else(|| panic!("Missing input with value {previous}"));
    frame(ctx, form, vec![action(target, Action::Click)]);
    frame(
        ctx,
        form,
        vec![
            Event::Key {
                key: Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            },
            Event::Paste(input.to_owned()),
        ],
    )
    .0
}

fn has(tree: &TreeUpdate, label: &str) -> bool {
    tree.nodes
        .iter()
        .any(|(_, node)| node.label().or(node.value()) == Some(label))
}
fn select(ctx: &Context, form: &mut ExportForm, current: &str, choice: &str) {
    let tree = frame(ctx, form, vec![]).0;
    click(ctx, form, &tree, current);
    let menu = frame(ctx, form, vec![]).0;
    click(ctx, form, &menu, choice);
    let closed = frame(ctx, form, vec![]).0;
    assert!(
        !has(&closed, current),
        "Menu stayed open after choosing {choice}"
    );
    control(&closed, choice);
}

#[test]
fn export_form_submits_loop_full_and_custom_ranges_to_the_offline_encoder() {
    let root = tempfile::tempdir().unwrap();
    let source = Audio {
        sample_rate: RATE,
        frames: (0..240_000)
            .map(|frame| [((frame % 997) as f32) / 4096.0, -0.125])
            .collect(),
    };
    source
        .write_wav(&root.path().join("synthetic.wav"))
        .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["loopOn"] = json!(false);
    manifest["transport"]["loopStart"] = json!(3.5);
    manifest["transport"]["loopEnd"] = json!(5.25);
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 1, "numerator": 6, "denominator": 8},
    ]);
    manifest["master"]["automation"] = json!([{"target": 6, "points": [
        {"beat": 0, "value": 120},
        {"beat": 4, "value": 120},
        {"beat": 4, "value": 60},
    ]}]);
    manifest["tracks"] = json!([{"type": 0, "audioClips": [{
        "sample": "synthetic.wav", "startBeat": 0, "lengthFrames": 240_000, "active": true
    }]}]);
    fs::write(root.path().join("project.json"), manifest.to_string()).unwrap();
    let document = ProjectDocument::open(root.path()).unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut renderer = Renderer::prepare(&document, RATE).unwrap();
    assert_eq!(renderer.duration_frames(), 240_000);
    let full_pcm = renderer.render(240_000, 257).unwrap().frames;
    // A range starts from a seek (AudioExporter.cs 173-175), which fades the clip in for 3 ms.
    let mut played_from = |start: u64, phase| {
        renderer.seek_with_phase(start, phase, false);
        let frames = renderer
            .render(240_000 - start as usize, 257)
            .unwrap()
            .frames;
        assert_ne!(frames[..144], full_pcm[start as usize..][..144]);
        frames
    };
    let mut workspace = Workspace::new(document, &ctx, false);
    load_arrangement(&mut workspace);
    let mut form = ExportForm::new(&workspace);
    select(&ctx, &mut form, "WAV 24-bit PCM", "WAV 32-bit float");
    let tree = frame(&ctx, &mut form, vec![]).0;
    click(&ctx, &mut form, &tree, "Add a one-bar tail");
    let output = root.path().join("section.wav");
    let write = |form: &ExportForm, expected: Option<Range<u64>>, output_frames: usize| {
        let options = form.draft.options_at(&workspace.song.tempo);
        assert_eq!(options.range, expected);
        let report = form
            .draft
            .mode
            .write(
                workspace.session.document(),
                &output,
                &options,
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(report.frames, output_frames as u64);
        let audio = Audio::read(&output).unwrap();
        fs::remove_file(&output).unwrap();
        assert_eq!(audio.sample_rate, RATE);
        assert_eq!(audio.frames.len(), output_frames);
        audio.frames
    };

    let tree = frame(&ctx, &mut form, vec![]).0;
    control(&tree, "1.4.3 → 2.3.2 · 1.5 s");
    control(&tree, "Estimated output · 1.5 s · ≈ 0.58 MB · one file");
    assert_eq!(
        click(&ctx, &mut form, &tree, "Choose destination…"),
        Some(true)
    );
    let looped = write(&form, Some(84_000..156_000), 72_000);
    assert_eq!(looped, played_from(84_000, 0.0)[..72_000]);
    assert_eq!(looped[144..], full_pcm[84_144..156_000]);

    click(&ctx, &mut form, &tree, "Full song");
    let tree = frame(&ctx, &mut form, vec![]).0;
    control(&tree, "1.1.1 → 3.1.1 · 5.0 s");
    control(&tree, "Estimated output · 5.0 s · ≈ 1.92 MB · one file");
    assert_eq!(
        click(&ctx, &mut form, &tree, "Choose destination…"),
        Some(true)
    );
    assert_eq!(write(&form, Some(0..240_000), 240_000), full_pcm);

    click(&ctx, &mut form, &tree, "Custom");
    let tree = frame(&ctx, &mut form, vec![]).0;
    control(&tree, "1.4.3 → 2.3.2 · 1.5 s");
    let invalid = edit(&ctx, &mut form, "2.3.2", "2.7");
    control(&invalid, "Enter a valid bar and beat.");
    assert!(control(&invalid, "Choose destination…").1.is_disabled());
    assert_eq!(
        click(&ctx, &mut form, &invalid, "Choose destination…"),
        None
    );
    let reversed = edit(&ctx, &mut form, "2.7", "1");
    control(&reversed, "End must be after start.");
    assert!(control(&reversed, "Choose destination…").1.is_disabled());

    edit(&ctx, &mut form, "1.4.3", "1.4.3.0004");
    let tree = edit(&ctx, &mut form, "1", "2.3");
    click(&ctx, &mut form, &tree, "Add a one-bar tail");
    let tree = frame(&ctx, &mut form, vec![]).0;
    // The tail stays at the transport's four beats across the 6/8 marker.
    control(&tree, "Estimated output · 5.2 s · ≈ 2.02 MB · one file");
    assert_eq!(
        click(&ctx, &mut form, &tree, "Choose destination…"),
        Some(true)
    );
    let custom = write(&form, Some(84_002..336_000), 251_998);
    let options = form.draft.options_at(&workspace.song.tempo);
    assert!((options.start_phase - 0.4).abs() < 1e-9);
    assert_eq!(custom[..155_998], played_from(84_002, options.start_phase));
    assert!(custom[155_998..].iter().all(|&frame| frame == [0.0; 2]));

    click(&ctx, &mut form, &tree, "Track stems");
    let tree = frame(&ctx, &mut form, vec![]).0;
    control(
        &tree,
        "Estimated output · 5.2 s · ≈ 2.02 MB · one file per track",
    );
    control(&tree, "Selected folder");
    assert!(!has(&tree, "New folder name"));
    assert!(!has(&tree, "Group routing"));
    click(&ctx, &mut form, &tree, "New subfolder");
    let tree = frame(&ctx, &mut form, vec![]).0;
    control(&tree, "New folder name");
    for (format, rate, kbps, estimate) in [
        (ExportFormat::Wav24, 96_000, 320, "3.02"),
        (ExportFormat::Wav16, 44_100, 320, "0.93"),
        (ExportFormat::Flac24, 96_000, 320, "1.97"),
        (ExportFormat::Flac16, 48_000, 320, "0.66"),
        (ExportFormat::Mp3, 96_000, 128, "0.08"),
        (ExportFormat::Mp3, 48_000, 320, "0.21"),
    ] {
        form.draft.options.format = format;
        form.draft.options.sample_rate = rate;
        form.draft.options.mp3_bitrate_kbps = kbps;
        let tree = frame(&ctx, &mut form, vec![]).0;
        control(
            &tree,
            &format!("Estimated output · 5.2 s · ≈ {estimate} MB · one file per track"),
        );
    }
}

#[test]
fn export_format_menu_gates_dither_rates_and_mp3_quality() {
    let document = ProjectDocument::new();
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let workspace = Workspace::new(document, &ctx, false);
    let mut form = ExportForm::new(&workspace);

    const DITHER: &str = "Apply TPDF dither";
    let tree = frame(&ctx, &mut form, vec![]).0;
    assert!(!has(&tree, DITHER));
    let mut current = "WAV 24-bit PCM";
    for (label, format, allows_dither) in [
        ("WAV 16-bit PCM", ExportFormat::Wav16, true),
        ("WAV 24-bit PCM", ExportFormat::Wav24, false),
        ("FLAC 16-bit", ExportFormat::Flac16, true),
        ("FLAC 24-bit", ExportFormat::Flac24, false),
        ("FLAC 16-bit", ExportFormat::Flac16, true),
        ("WAV 32-bit float", ExportFormat::WavF32, false),
        ("WAV 16-bit PCM", ExportFormat::Wav16, true),
        ("MP3", ExportFormat::Mp3, false),
    ] {
        select(&ctx, &mut form, current, label);
        current = label;
        let tree = frame(&ctx, &mut form, vec![]).0;
        assert_eq!(has(&tree, DITHER), allows_dither, "{label}");
        if allows_dither {
            assert_eq!(
                control(&tree, DITHER).1.toggled(),
                Some(egui::accesskit::Toggled::False)
            );
            click(&ctx, &mut form, &tree, DITHER);
            let tree = frame(&ctx, &mut form, vec![]).0;
            assert_eq!(
                control(&tree, DITHER).1.toggled(),
                Some(egui::accesskit::Toggled::True)
            );
        }
        if format == ExportFormat::Wav16 {
            let tree = frame(&ctx, &mut form, vec![]).0;
            if has(&tree, "48000 Hz") {
                select(&ctx, &mut form, "48000 Hz", "96000 Hz");
            }
        }
        let tree = frame(&ctx, &mut form, vec![]).0;
        assert_eq!(
            click(&ctx, &mut form, &tree, "Choose destination…"),
            Some(true)
        );
        let options = form.draft.options_at(&workspace.song.tempo);
        assert_eq!(options.format, format);
        assert_eq!(options.dither, allows_dither);
        if format == ExportFormat::Wav16 {
            assert_eq!(options.sample_rate, 96_000);
        }
    }

    let tree = frame(&ctx, &mut form, vec![]).0;
    click(&ctx, &mut form, &tree, "48000 Hz");
    let rates = frame(&ctx, &mut form, vec![]).0;
    control(&rates, "44100 Hz");
    assert!(!has(&rates, "88200 Hz"));
    assert!(!has(&rates, "96000 Hz"));
    click(&ctx, &mut form, &rates, "44100 Hz");
    let mut current_quality = "320 kbps";
    for (quality, kbps) in [
        ("128 kbps", 128),
        ("192 kbps", 192),
        ("256 kbps", 256),
        ("320 kbps", 320),
    ] {
        select(&ctx, &mut form, current_quality, quality);
        current_quality = quality;
        let tree = frame(&ctx, &mut form, vec![]).0;
        assert_eq!(
            click(&ctx, &mut form, &tree, "Choose destination…"),
            Some(true)
        );
        let options = form.draft.options_at(&workspace.song.tempo);
        assert_eq!(options.sample_rate, 44_100);
        assert_eq!(options.mp3_bitrate_kbps, kbps);
        assert!(!options.dither);
    }
}

#[test]
fn export_without_a_loop_uses_sixteen_beats_then_the_transport_tail() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["transport"]["timeSigNumerator"] = json!(3);
    let document = document.with_manifest(manifest).unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let workspace = Workspace::new(document, &ctx, false);
    let mut form = ExportForm::new(&workspace);
    let tree = frame(&ctx, &mut form, vec![]).0;
    control(&tree, "1.1.1 → 6.2.1 · 8.0 s");
    assert_eq!(
        click(&ctx, &mut form, &tree, "Choose destination…"),
        Some(true)
    );
    assert_eq!(
        form.draft.options_at(&workspace.song.tempo).range,
        Some(0..456_000)
    );
}

#[test]
fn export_positions_preserve_fractional_beats_across_meter_changes() {
    let meter = MeterMap::new(&[
        ndms_transport::MeterMarker::new(0, 4, 4),
        ndms_transport::MeterMarker::new(1, 7, 8),
    ])
    .unwrap();
    for (text, expected) in [("1", 0.0), ("2.3", 5.0), ("2.7.2", 7.25)] {
        assert_eq!(parse_position(&meter, text), Some(expected));
    }
    for invalid in ["", "0", "1.0", "2.8", "2.1.3", "1.2.NaN", "1.2.1.2.3"] {
        assert_eq!(parse_position(&meter, invalid), None, "{invalid}");
    }
    for position in [0.0001, 3.9999, 4.0, 4.5001, 7.5, 999_999.999_9] {
        assert_eq!(
            parse_position(&meter, &position_text(&meter, position)),
            Some(position)
        );
    }
}

/// ExportWindow.cs 217 and 294-311: a bar and the tail are the numerator in quarter beats.
#[test]
fn export_ranges_of_unmarked_songs_count_bars_by_the_numerator() {
    for (numerator, denominator) in [(3, 4), (4, 4), (6, 8), (7, 8)] {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        manifest["transport"]["timeSigNumerator"] = json!(numerator);
        manifest["transport"]["timeSigDenominator"] = json!(denominator);
        let bar = f64::from(numerator);
        manifest["transport"]["loopStart"] = json!(0.0);
        manifest["transport"]["loopEnd"] = json!(4.0 * bar);
        let workspace = Workspace::new(doc.with_manifest(manifest).unwrap(), &ctx, false);
        let mut form = ExportForm::new(&workspace);
        let tree = frame(&ctx, &mut form, vec![]).0;
        control(&tree, &format!("1.1.1 → 5.1.1 · {:.1} s", bar * 2.0));
        assert_eq!(parse_position(&form.meter, "3.2.3"), Some(2.0 * bar + 1.5));
        assert_eq!(position_text(&form.meter, 2.0 * bar + 1.5), "3.2.3");
        assert_eq!(form.tail_beats, bar);
    }
}

/// The tail is the hidden base numerator (ExportWindow.cs 48 and 217). The range counts the
/// bars of the ruler. Nota counts it by the base too, and so exports other bars than the
/// ones chosen on its ruler.
#[test]
fn marked_songs_export_the_bars_of_the_ruler_and_a_tail_of_the_base_numerator() {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["timeSigNumerator"] = json!(5);
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 1, "numerator": 3, "denominator": 4}
    ]);
    manifest["transport"]["loopStart"] = json!(0.0);
    manifest["transport"]["loopEnd"] = json!(10.0);
    let workspace = Workspace::new(doc.with_manifest(manifest).unwrap(), &ctx, false);
    let mut form = ExportForm::new(&workspace);
    let tree = frame(&ctx, &mut form, vec![]).0;
    control(&tree, "1.1.1 → 4.1.1 · 5.0 s");
    control(&tree, "Estimated output · 7.5 s · ≈ 2.16 MB · one file");
}

#[test]
fn export_defaults_write_24_bit_pcm_with_the_actual_release_after_the_song() {
    check_default_release(4, 4, 102_000, "2.1 s · ≈ 0.61 MB");
    check_default_release(6, 8, 150_000, "3.1 s · ≈ 0.90 MB");
}

fn check_default_release(numerator: u8, denominator: u8, frames: usize, estimate: &str) {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("Pulse.nota");
    fs::create_dir(&source).unwrap();
    let mut audio = Audio {
        sample_rate: RATE,
        frames: vec![[0.0; 2]; 6000],
    };
    audio.frames[5900] = [0.5, -0.25];
    audio.write_wav(&source.join("input.wav")).unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["timeSigNumerator"] = json!(numerator);
    manifest["transport"]["timeSigDenominator"] = json!(denominator);
    manifest["transport"]["loopStart"] = json!(0.0);
    manifest["transport"]["loopEnd"] = json!(0.25);
    manifest["tracks"] = json!([{
        "id":1, "type":0, "audioClips":[{"sample":"input.wav", "lengthFrames":6000}],
        "devices":[{"builtinKind":3}]
    }]);
    fs::write(source.join("project.json"), manifest.to_string()).unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let document = ProjectDocument::open(&source).unwrap();
    let mut workspace = Workspace::new(document, &ctx, false);
    load_arrangement(&mut workspace);
    let mut form = ExportForm::new(&workspace);
    let tree = frame(&ctx, &mut form, vec![]).0;
    control(&tree, "WAV 24-bit PCM");
    control(&tree, "48000 Hz");
    control(&tree, &format!("Estimated output · {estimate} · one file"));
    let mut reference: Option<Vec<[f32; 2]>> = None;
    for (name, n) in [
        ("Loop", frames),
        ("Full song", frames),
        ("Track stems", frames),
        ("Add a one-bar tail", 6000),
        ("Stereo mix", 6000),
    ] {
        let tree = frame(&ctx, &mut form, vec![]).0;
        click(&ctx, &mut form, &tree, name);
        let tree = frame(&ctx, &mut form, vec![]).0;
        assert_eq!(
            click(&ctx, &mut form, &tree, "Choose destination…"),
            Some(true)
        );
        let mut target = root.path().join(name);
        let file = match form.draft.mode {
            files::ExportMode::Mix => {
                target.set_extension("wav");
                target.clone()
            }
            files::ExportMode::Stems => {
                fs::create_dir(&target).unwrap();
                target.join("01 Audio 1.wav")
            }
        };
        let options = form.draft.options_at(&workspace.song.tempo);
        let report = form
            .draft
            .mode
            .write(
                workspace.session.document(),
                &target,
                &options,
                &AtomicBool::new(false),
            )
            .unwrap();
        let actual = ndms_import::decode_with_metadata(&file).unwrap();
        assert_eq!(actual.wav_encoding, Some(ndms_media::WavEncoding::Pcm24));
        assert_eq!(actual.metadata.sample_rate, RATE);
        assert_eq!(actual.audio.frames.len(), n, "{name}");
        assert_eq!(report.frames, n as u64);
        if let Some(expected) = reference.as_deref() {
            assert_eq!(actual.audio.frames, expected[..n]);
        } else {
            assert!(
                actual.audio.frames[6000..]
                    .iter()
                    .flatten()
                    .any(|s| s.abs() > 0.001)
            );
            reference = Some(actual.audio.frames);
        }
    }
}

#[test]
fn export_rounds_the_duration_up_even_when_the_start_rounds_up() {
    let ctx = Context::default();
    let workspace = Workspace::new(ProjectDocument::new(), &ctx, false);
    let mut form = ExportForm::new(&workspace);
    form.draft.beats = Some((0.25, 0.50001));
    form.draft.options.sample_rate = 44_100;
    let range = form.draft.options_at(&workspace.song.tempo).range.unwrap();
    // Start at frame 5512.5. Duration is 5512.7205 frames.
    assert_eq!(range, 5513..11026);
}

#[test]
fn desktop_stem_job_uses_the_selected_folder_and_keeps_undo_redo_and_saved_mix() {
    use ndms_session::Command;
    use std::time::{Duration, Instant};

    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("Group.nota");
    let output = root.path().join("chosen");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&output).unwrap();
    fs::write(output.join("notes"), b"keep").unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["loopStart"] = json!(0.125);
    manifest["transport"]["loopEnd"] = json!(0.375);
    manifest["tracks"] = json!([
        {"id":21, "type":1, "groupId":1, "mute":true, "instrument":{"kind":0},
            "midiClips":[{"startBeat":0.125, "lengthBeats":0.25,
                "notes":[{"pitch":60,"start":0.01,"length":0.125,"velocity":0.6}]}]},
        {"id":22, "type":3, "groupId":2, "volume":0.75},
        {"id":23, "type":3, "volume":0.5, "sends":[0.25]},
        {"id":24, "type":2, "returnIndex":0, "volume":0.5}
    ]);
    let original = manifest.to_string();
    fs::write(source.join("project.json"), &original).unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = crate::Desktop::empty(None, vec![]);
    app.replace(ProjectDocument::open(&source).unwrap(), &ctx);
    let workspace = app.workspace.as_mut().unwrap();
    load_arrangement(workspace);
    let session = &mut workspace.session;
    let [track, room] = [0, 3].map(|index| session.track_id(index).unwrap());
    // One undoable step that these stems do not contain. A fader is a step in Nota
    // (EngineHistory.cpp:464).
    let fade = Command::SetVolume {
        track: room,
        value: 0.25,
    };
    session.apply(session.stamp(), &[fade]).unwrap();
    let before = session.document().manifest().clone();
    let press_solo = |session: &mut ndms_session::ProjectSession, value| {
        let solo = Command::SetSolo { track, value };
        session.apply_manual(session.stamp(), &[solo]).unwrap()
    };
    let stamp = press_solo(session, true);
    let edited = session.document().manifest().clone();
    assert_eq!(edited["tracks"][0]["muteBeforeSolo"], true);
    workspace.refresh();
    let mut form = ExportForm::new(workspace);
    let tree = frame(&ctx, &mut form, vec![]).0;
    click(&ctx, &mut form, &tree, "Track stems");
    let tree = frame(&ctx, &mut form, vec![]).0;
    control(&tree, "Nota 0.64.1");
    control(
        &tree,
        "Nota mutes groups and members in separate passes. Both can be silent.",
    );
    click(&ctx, &mut form, &tree, "New subfolder");
    let invalid = edit(&ctx, &mut form, "Group stems", "../outside");
    assert!(control(&invalid, "Choose destination…").1.is_disabled());
    let valid = edit(&ctx, &mut form, "../outside", "Take 1");
    assert_eq!(
        click(&ctx, &mut form, &valid, "Choose destination…"),
        Some(true)
    );
    assert_eq!(form.draft.stems_folder, "Take 1");
    assert_eq!(
        form.draft.options.stem_destination,
        StemDestination::NewFolder
    );
    for label in ["Selected folder", "Include members", "Add a one-bar tail"] {
        let tree = frame(&ctx, &mut form, vec![]).0;
        click(&ctx, &mut form, &tree, label);
    }
    select(&ctx, &mut form, "WAV 24-bit PCM", "FLAC 24-bit");
    select(&ctx, &mut form, "48000 Hz", "96000 Hz");
    let tree = frame(&ctx, &mut form, vec![]).0;
    assert_eq!(
        click(&ctx, &mut form, &tree, "Choose destination…"),
        Some(true)
    );
    assert!(form.draft.stems_folder.is_empty());
    files::TEST_DESTINATION.set(Some(output.clone()));
    assert!(app.begin_export(&form.draft, &ctx, None).unwrap());
    let deadline = Instant::now() + Duration::from_secs(15);
    while app.export.is_some() {
        assert!(Instant::now() < deadline);
        app.tick_export(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    let read = |name: &str| {
        let decoded = ndms_import::decode_with_metadata(&output.join(name)).unwrap();
        assert_eq!(decoded.metadata.sample_rate, 96_000);
        assert_eq!(decoded.metadata.format, ndms_import::InputFormat::Flac);
        assert_eq!(decoded.audio.frames.len(), 12_000);
        decoded.audio.frames
    };
    let instrument = read("01 Inst 21.flac");
    assert!(instrument.iter().flatten().any(|s| s.abs() > 0.005));
    assert_eq!(read("02 Audio 22.flac"), instrument);
    assert_eq!(read("03 Audio 23.flac"), instrument);
    assert_eq!(fs::read_dir(&output).unwrap().count(), 4);
    assert_eq!(fs::read(output.join("notes")).unwrap(), b"keep");

    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &edited);
    // Undo and Redo move the fader and leave Solo and the saved Mute alone. Nota writes both
    // straight to the track (MixerView.cs:1188-1189, TrackLifecycle.cpp:48-53), without a step.
    let mut unfaded = edited.clone();
    unfaded["tracks"][3]["volume"] = json!(0.5);
    let undone = session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &unfaded);
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &edited);
    // Only another press takes Solo back, along with the original Mute.
    press_solo(session, false);
    let released = &session.document().manifest()["tracks"];
    assert_eq!(released[0]["mute"], true);
    assert!(released[0]["solo"] != true && released[0]["muteBeforeSolo"] != true);
    assert_eq!(released[3], before["tracks"][3]);
    press_solo(session, true);
    assert_eq!(session.document().manifest(), &edited);
    let copy = root.path().join("Saved.nota");
    files::save_copy(session.document(), &copy, false).unwrap();
    let reopened = ProjectDocument::open(&copy).unwrap();
    assert_eq!(reopened.manifest()["tracks"], edited["tracks"]);
    assert_eq!(
        fs::read_to_string(source.join("project.json")).unwrap(),
        original
    );
}
