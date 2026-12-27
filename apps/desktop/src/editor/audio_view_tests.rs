// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::arrangement::{Arrangement, Selection, add_track::TrackMenu};
use crate::settings::Language;
use crate::song::Waveform;
use eframe::egui::{Color32, Event, FullOutput, Modifiers, PointerButton, RawInput, Shape};
use ndms_project::ProjectDocument;
use serde_json::json;
use std::sync::Arc;

const SAMPLE: &str = "samples/synthetic.wav";

fn session(clip: Value) -> ProjectSession {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"audioClips":[clip]}]);
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

fn assets(frames: Vec<[f32; 2]>) -> Assets {
    let mut assets = Assets::empty(false);
    assets.waveforms.insert(
        SAMPLE.into(),
        Ok(Arc::new(Waveform::from_audio(ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        }))),
    );
    assets
}

fn frame(
    ctx: &Context,
    events: Vec<Event>,
    mut draw: impl FnMut(&mut Ui) -> Vec<Command>,
) -> (FullOutput, Vec<Command>) {
    let mut commands = Vec::new();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(780.0, 340.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| commands = draw(ui));
        },
    );
    (output, commands)
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn reversed_warp_mirrors_asymmetric_source_peak_and_edits_the_visible_marker() {
    let session = session(json!({
        "sample":SAMPLE, "startBeat":0, "lengthFrames":9600,
        "warpEnabled":1, "warpMode":5, "warpBeats":4,
        "reversed":true, "warpPlayStart":0.25, "warpPlayEnd":3.5,
        "warpMarkers":[{"src":0,"beat":0},{"src":2400,"beat":1},{"src":9600,"beat":4}]
    }));
    let mut samples = vec![[0.0; 2]; 9600];
    samples[2398..2402].fill([0.9, -0.2]);
    let assets = assets(samples);
    let song = Song::read(&session, &assets);
    let track = &song.tracks[0];
    let id = clip_id(&session, track, 0).unwrap();
    let ctx = Context::default();
    crate::theme::install(&ctx);
    let mut editor = Editor::default();
    editor.grid_settings.snap = false;
    let mut draw = |events| {
        frame(&ctx, events, |ui| {
            editor.show(
                ui,
                &session,
                &song,
                &assets,
                Some(Selection {
                    track: track.id,
                    clip: Some(0),
                }),
                0.0,
            )
        })
    };

    let (output, _) = draw(vec![]);
    let marks: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match shape.shape {
            Shape::LineSegment {
                points: [a, b],
                stroke,
            } if stroke.color == AMBER && a.x == b.x => Some(a.lerp(b, 0.5)),
            _ => None,
        })
        .collect();
    let [right, mark, left] = marks.as_slice() else {
        panic!("{marks:?}")
    };
    let expected = left.lerp(*right, 0.75);
    assert!((mark.x - expected.x).abs() < 1.0);
    let peak_ink = track_color(track.color).gamma_multiply(140.0 / 255.0);
    let peak = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Mesh(mesh) => Some(&mesh.vertices),
            _ => None,
        })
        .flatten()
        .filter(|vertex| vertex.color == peak_ink)
        .min_by(|a, b| a.pos.y.total_cmp(&b.pos.y))
        .expect("source transient must be drawn");
    assert!((peak.pos.x - expected.x).abs() < 2.0, "{:?}", peak.pos);
    assert!(peak.pos.y < mark.y - 30.0);

    let destination = left.lerp(*right, 0.5);
    assert!(
        draw(vec![Event::PointerMoved(*mark), button(*mark, true)])
            .1
            .is_empty()
    );
    assert!(draw(vec![Event::PointerMoved(destination)]).1.is_empty());
    let (_, commands) = draw(vec![button(destination, false)]);
    let [
        Command::SetAudioClipWarp {
            clip,
            warp: Some(warp),
        },
    ] = commands.as_slice()
    else {
        panic!("{commands:?}");
    };
    assert_eq!(*clip, id);
    assert_eq!(warp.markers[1].source_frame, 2400.0);
    assert!((warp.markers[1].beat - 2.0).abs() < 1e-5);
}

#[test]
fn arrangement_waveform_modes_and_shared_adsr_handles_update_the_same_clip() {
    let mut session = session(json!({"sample":SAMPLE, "startBeat":1, "lengthFrames":96000}));
    let mut samples = vec![[0.1, -0.1]; 96_000];
    samples[19_000..29_000].fill([0.8, -0.25]);
    let assets = assets(samples);
    let song = Song::read(&session, &assets);
    let track = &song.tracks[0];
    let id = clip_id(&session, track, 0).unwrap();
    let ctx = Context::default();
    crate::theme::install(&ctx);
    let mut arrangement = Arrangement::default();
    arrangement.selection = Some(Selection {
        track: track.id,
        clip: Some(0),
    });
    arrangement.pixels_per_beat = 80.0;
    let mut draw = |style, events| {
        crate::theme::apply_appearance(
            &ctx,
            false,
            Appearance {
                waveform_style: style,
                ..Appearance::default()
            },
        );
        frame(&ctx, events, |ui| {
            arrangement
                .show(
                    ui,
                    &session,
                    &song,
                    &assets,
                    (0.0, false),
                    TrackMenu {
                        language: Language::English,
                        recent: &[],
                    },
                    &crate::mixer::CueOutput::Disabled,
                )
                .commands
        })
    };

    let tone = track_color(track.color);
    let meshes = |output: FullOutput| {
        output
            .shapes
            .into_iter()
            .filter_map(|shape| match shape.shape {
                Shape::Mesh(mesh)
                    if mesh.vertices.iter().any(|v| {
                        v.color == tone || v.color == tone.gamma_multiply(140.0 / 255.0)
                    }) =>
                {
                    Some(mesh)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let (smooth, _) = draw(WaveformStyle::Smooth, vec![]);
    let smooth = meshes(smooth);
    assert_eq!(
        smooth.len(),
        2,
        "Smooth has both a peak envelope and an RMS body"
    );
    assert!(
        smooth[0]
            .vertices
            .iter()
            .map(|v| v.pos.y)
            .fold(f32::INFINITY, f32::min)
            < smooth[1]
                .vertices
                .iter()
                .map(|v| v.pos.y)
                .fold(f32::INFINITY, f32::min)
    );
    let (solid, _) = draw(WaveformStyle::Solid, vec![]);
    let solid = meshes(solid);
    let (bars, _) = draw(WaveformStyle::Bars, vec![]);
    let handle = bars
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Rect(shape)
                if shape.fill == tone
                    && shape.rect.width() == 7.0
                    && shape.rect.height() == 7.0 =>
            {
                Some(shape.rect.center())
            }
            _ => None,
        })
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .expect("selected audio clip's attack handle");
    let bars = meshes(bars);
    assert_eq!(solid.len(), 1);
    assert_eq!(bars.len(), 1);
    assert!(solid[0].vertices.len() > 2 * bars[0].vertices.len());
    let first_bar = &bars[0].vertices[..4];
    let bar_mid = first_bar.iter().map(|v| v.pos.y).sum::<f32>() / 4.0;
    let strongest = bars[0]
        .vertices
        .chunks_exact(4)
        .max_by(|a, b| {
            let height = |v: &[egui::epaint::Vertex]| (v[2].pos.y - v[0].pos.y).abs();
            height(a).total_cmp(&height(b))
        })
        .unwrap();
    let strongest_mid = strongest.iter().map(|v| v.pos.y).sum::<f32>() / 4.0;
    assert!(
        (bar_mid - strongest_mid).abs() < 0.01,
        "Bars are symmetric even for asymmetric peaks"
    );

    let destination = handle + vec2(74.0, 0.0);
    assert!(
        draw(
            WaveformStyle::Smooth,
            vec![Event::PointerMoved(handle), button(handle, true)]
        )
        .1
        .is_empty()
    );
    assert!(
        draw(
            WaveformStyle::Smooth,
            vec![Event::PointerMoved(destination)]
        )
        .1
        .is_empty()
    );
    let (_, commands) = draw(WaveformStyle::Smooth, vec![button(destination, false)]);
    let [Command::SetAudioClipAdsr { clip, adsr }] = commands.as_slice() else {
        panic!("{commands:?}");
    };
    assert_eq!(*clip, id);
    assert!(adsr.attack > 0.9 && adsr.attack < 1.0);
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["adsr"]["attack"],
        adsr.attack,
    );
    let ctx = Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut editor = Editor::default();
    let updated = Song::read(&session, &assets);
    let mut draw_editor = |events| {
        frame(&ctx, events, |ui| {
            editor.show(
                ui,
                &session,
                &updated,
                &assets,
                Some(Selection {
                    track: track.id,
                    clip: Some(0),
                }),
                0.0,
            )
        })
    };
    let (closed, _) = draw_editor(vec![]);
    let id_adsr = closed
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.label() == Some("ADSR"))
        .unwrap()
        .0;
    assert!(
        draw_editor(vec![Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target: id_adsr,
                data: None,
            }
        )])
        .1
        .is_empty()
    );
    let (opened, _) = draw_editor(vec![]);
    let release = opened
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Rect(shape)
                if shape.fill == color(SUBTLE) && shape.rect.size() == vec2(7.0, 7.0) =>
            {
                Some(shape.rect.center())
            }
            _ => None,
        })
        .max_by(|a, b| a.x.total_cmp(&b.x))
        .expect("clip editor's release handle");
    let waveform = opened
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(_, node)| {
            (node.label() == Some("Audio waveform split position"))
                .then(|| node.bounds())
                .flatten()
        })
        .unwrap();
    let destination = release - vec2((waveform.width() as f32 - 10.0) * 0.1, 0.0);
    assert!(
        draw_editor(vec![Event::PointerMoved(release), button(release, true)])
            .1
            .is_empty()
    );
    assert!(
        draw_editor(vec![Event::PointerMoved(destination)])
            .1
            .is_empty()
    );
    let (_, commands) = draw_editor(vec![button(destination, false)]);
    let [Command::SetAudioClipAdsr { clip, adsr: both }] = commands.as_slice() else {
        panic!("{commands:?}");
    };
    assert_eq!(*clip, id);
    assert_eq!(both.attack, adsr.attack);
    assert!(both.release > 0.35 && both.release < 0.5);
    session.apply(session.stamp(), &commands).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["adsr"]["attack"],
        adsr.attack,
    );
    session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["tracks"][0]["audioClips"][0]["adsr"].is_null());
}

#[test]
fn smooth_waveform_slopes_between_samples_and_feathers_both_edges_at_device_scale() {
    let ctx = Context::default();
    ctx.set_pixels_per_point(2.0);
    let area = Rect::from_min_size(pos2(40.0, 80.0), vec2(90.0, 62.0));
    let mut frames = vec![[0.0; 2]; 9];
    frames[4] = [1.0, -0.5];
    let wave = Waveform::from_audio(ndms_media::Audio {
        sample_rate: 48_000,
        frames,
    });
    let (output, _) = frame(&ctx, vec![], |ui| {
        audio_view::waveform(
            ui.painter(),
            area,
            &wave,
            WaveformStyle::Smooth,
            Color32::WHITE,
            |x| f64::from(x - area.left()) / 10.0,
            |_| 1.0,
        );
        vec![]
    });

    assert_eq!(output.pixels_per_point, 2.0);
    let meshes: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Mesh(mesh) if shape.clip_rect == area => Some(mesh),
            _ => None,
        })
        .collect();
    let [contour, body] = meshes.as_slice() else {
        panic!("Expected a peak contour around an RMS body");
    };
    let x = 80.25;
    let mid = area.center().y;
    let amp = area.height() / 2.0 - 1.0;
    let blended = 0.525;
    let rms = (0.625_f32).sqrt();
    for (mesh, expected) in [(contour, blended), (body, blended * rms)] {
        let upper_edge = mesh
            .vertices
            .iter()
            .filter(|vertex| vertex.pos.x == x && vertex.color != Color32::TRANSPARENT)
            .map(|vertex| vertex.pos.y)
            .min_by(f32::total_cmp)
            .expect("waveform must be visible between sample centres");
        assert!((upper_edge - (mid - amp * expected + 0.25)).abs() < 0.001);
        assert!(mesh.vertices.iter().any(|vertex| {
            vertex.pos.x == x
                && vertex.color == Color32::TRANSPARENT
                && ((upper_edge - vertex.pos.y) - 0.5).abs() < 0.001
        }));
    }
}

#[test]
fn dragging_audio_trim_previews_new_samples_and_dims_the_hidden_region() {
    let session = session(json!({"sample":SAMPLE, "startBeat":1, "lengthFrames":24_000}));
    let mut samples = vec![[0.0; 2]; 96_000];
    samples[17_000..20_000].fill([0.5, -0.5]);
    samples[46_000..50_000].fill([1.0, -1.0]);
    let assets = assets(samples);
    let song = Song::read(&session, &assets);
    let track = &song.tracks[0];
    let id = clip_id(&session, track, 0).unwrap();
    let ctx = Context::default();
    crate::theme::install(&ctx);
    let mut arrangement = Arrangement::default();
    arrangement.pixels_per_beat = 80.0;
    let mut draw = |events| {
        frame(&ctx, events, |ui| {
            arrangement
                .show(
                    ui,
                    &session,
                    &song,
                    &assets,
                    (0.0, false),
                    TrackMenu {
                        language: Language::English,
                        recent: &[],
                    },
                    &crate::mixer::CueOutput::Disabled,
                )
                .commands
        })
    };
    let peak = |output: FullOutput, ink: Color32, stage: &str| {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Mesh(mesh) => Some(
                    mesh.vertices
                        .iter()
                        .filter(move |vertex| vertex.color == ink)
                        .map(move |vertex| (shape.clip_rect, vertex.pos)),
                ),
                _ => None,
            })
            .flatten()
            .min_by(|a, b| a.1.y.total_cmp(&b.1.y))
            .unwrap_or_else(|| panic!("Expected a visible peak contour during {stage}"))
    };
    let contour_ink = |ink: Color32| ink.gamma_multiply(140.0 / 255.0);
    let stamp = session.stamp();
    let (original, _) = draw(vec![]);
    let (bounds, strongest_original) = peak(
        original,
        contour_ink(track_color(track.color)),
        "initial draw",
    );
    let edge = pos2(bounds.right(), bounds.top() - 8.0);
    let extend = edge + vec2(120.0, 0.0);
    assert!(
        draw(vec![Event::PointerMoved(edge), button(edge, true)])
            .1
            .is_empty()
    );
    let (preview, commands) = draw(vec![Event::PointerMoved(extend)]);
    assert!(commands.is_empty());
    let (revealed, transient) = peak(preview, contour_ink(color(AMBER)), "extension");
    assert!((revealed.right() - bounds.right() - 120.0).abs() < 2.0);
    assert!((transient.x - bounds.right() - 80.0).abs() < 8.0);
    assert!(transient.y < strongest_original.y - 4.0);

    let shorten = edge - vec2(40.0, 0.0);
    let (preview, commands) = draw(vec![Event::PointerMoved(shorten)]);
    assert!(commands.is_empty());
    let mask = color(CANVAS).linear_multiply(0.75);
    assert!(preview.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Rect(rect) if rect.fill == mask
            && rect.rect.x_range().contains(strongest_original.x)
            && rect.rect.right() == bounds.right())
    }));
    let (retained, quiet) = peak(preview, contour_ink(color(AMBER)), "shortening");
    assert!((bounds.right() - retained.right() - 40.0).abs() < 2.0);
    assert!(quiet.y > strongest_original.y + 4.0);
    assert_eq!(session.stamp(), stamp);

    let (_, commands) = draw(vec![button(shorten, false)]);
    assert!(matches!(
        commands.as_slice(),
        [Command::SetAudioClipTrim { clip, source_offset_frames, length_frames }]
            if *clip == id && *source_offset_frames == 0.0 && *length_frames == 12_000
    ));
}

#[test]
fn held_clip_editor_adsr_shapes_the_arrangement_until_escape_or_commit() {
    check_adsr_draft(true);
}

#[test]
fn visible_neighbor_adsr_controls_preview_both_waveforms_without_handles() {
    check_adsr_draft(false);
}

fn check_adsr_draft(pick_adsr: bool) {
    let mut session = session(json!({
        "sample": SAMPLE, "startBeat": 1, "lengthFrames": 96_000, "reversed": true,
        "adsr": {"attack": 1, "sustain": 1}
    }));
    let assets = assets(vec![[0.8, -0.6]; 96_000]);
    let initial = Song::read(&session, &assets);
    let track = &initial.tracks[0];
    let id = clip_id(&session, track, 0).unwrap();
    let selection = Some(Selection {
        track: track.id,
        clip: Some(0),
    });
    let ctx = Context::default();
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut editor = Editor::default();
    let mut arrangement = Arrangement::default();
    arrangement.selection = selection;
    arrangement.pixels_per_beat = 80.0;

    let editor_height = if pick_adsr { 420.0 } else { 750.0 };
    let mut draw = |session: &ProjectSession, events| {
        let song = Song::read(session, &assets);
        let mut commands = Vec::new();
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    vec2(920.0, editor_height + 360.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::TopBottomPanel::bottom("clip-editor")
                    .exact_height(editor_height)
                    .show(ctx, |ui| {
                        commands = editor.show(ui, session, &song, &assets, selection, 0.0);
                    });
                egui::CentralPanel::default().show(ctx, |ui| {
                    commands.extend(
                        arrangement
                            .show(
                                ui,
                                session,
                                &song,
                                &assets,
                                (0.0, false),
                                TrackMenu {
                                    language: Language::English,
                                    recent: &[],
                                },
                                &crate::mixer::CueOutput::Disabled,
                            )
                            .commands,
                    );
                });
            },
        );
        (output, commands)
    };
    let (closed, _) = draw(&session, vec![]);
    let opening = if pick_adsr {
        let header = closed
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("ADSR"))
            .unwrap()
            .0;
        draw(
            &session,
            vec![Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target: header,
                    data: None,
                },
            )],
        )
        .0
    } else {
        closed
    };
    let (open, _) = draw(&session, vec![]);
    let nodes = || {
        [
            opening.platform_output.accesskit_update.as_ref(),
            open.platform_output.accesskit_update.as_ref(),
        ]
        .into_iter()
        .flatten()
        .flat_map(|tree| &tree.nodes)
    };
    let label = nodes()
        .find(|(_, node)| {
            node.role() == egui::accesskit::Role::Label && node.value() == Some("Attack curve")
        })
        .expect("attack curve label")
        .0;
    let curve = nodes()
        .find(|(_, node)| {
            node.labelled_by().contains(&label)
                && node.supports_action(egui::accesskit::Action::SetValue)
        })
        .and_then(|(_, node)| node.bounds())
        .expect("attack curve's numeric drag control");
    let center = pos2(
        (curve.x0 + curve.x1) as f32 / 2.0,
        (curve.y0 + curve.y1) as f32 / 2.0,
    );
    let raised = center - vec2(0.0, 50.0);
    let release = center - vec2(0.0, 70.0);
    let mut handles: Vec<_> = open
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Rect(rect)
                if rect.fill == color(SUBTLE) && rect.rect.size() == vec2(7.0, 7.0) =>
            {
                Some(rect.rect.center())
            }
            _ => None,
        })
        .collect();
    handles.sort_by(|a, b| a.x.total_cmp(&b.x));
    let mut cases = vec![(center, raised, release, 0.125, 1.0, 0.7)];
    if pick_adsr {
        let [attack, release] = handles.as_slice() else {
            panic!("expected the attack and release squares: {handles:?}");
        };
        let extended = *attack + vec2((release.x - attack.x) * 2.0 / 3.0, 0.0);
        cases.push((*attack, extended, extended, 0.25, 3.0, 0.0));
    } else {
        assert!(
            handles.is_empty(),
            "shown controls should not enable waveform handles"
        );
    }
    let waveform_height = |output: &FullOutput, share: f32, in_editor| {
        let ink = track_color(track.color).gamma_multiply(140.0 / 255.0);
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Mesh(mesh) if (shape.clip_rect.top() >= 350.0) == in_editor => {
                    Some((shape.clip_rect, mesh))
                }
                _ => None,
            })
            .find_map(|(rect, mesh)| {
                let x = rect.left() + share * rect.width();
                mesh.vertices
                    .iter()
                    .filter(|vertex| vertex.color == ink && (vertex.pos.x - x).abs() <= 0.5)
                    .map(|vertex| (vertex.pos.y - rect.center().y).abs())
                    .max_by(f32::total_cmp)
            })
            .unwrap_or_else(|| panic!("missing waveform in_editor={in_editor}"))
    };
    for (start, during, end, beat_share, expected_attack, expected_curve) in cases {
        let heights = |output: &FullOutput| {
            [false, true].map(|pane| waveform_height(output, beat_share, pane))
        };
        let full = [false, true].map(|pane| waveform_height(&open, 0.25, pane));
        assert!(full.into_iter().all(|height| height > 5.0), "{full:?}");
        let normal = heights(&open);
        let stamp = session.stamp();
        for cancel in [true, false] {
            let (_, commands) = draw(
                &session,
                vec![Event::PointerMoved(start), button(start, true)],
            );
            assert!(commands.is_empty());
            let (held, commands) = draw(&session, vec![Event::PointerMoved(during)]);
            assert!(commands.is_empty());
            assert_eq!(session.stamp(), stamp);
            let held_gain = if expected_curve > 0.0 {
                1.0 / (1.0 + (-2.0_f32).exp())
            } else {
                1.0 / 3.0
            };
            for (height, full) in heights(&held).into_iter().zip(full) {
                assert!(
                    (height / full - held_gain).abs() < 0.08,
                    "{height} / {full}"
                );
            }
            if cancel {
                let (escaped, commands) = draw(
                    &session,
                    vec![Event::Key {
                        key: Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }],
                );
                assert!(commands.is_empty());
                assert_eq!(heights(&escaped), normal);
            }
            let (released, commands) = draw(
                &session,
                vec![
                    button(end, false),
                    Event::PointerMoved(end + vec2(30.0, 40.0)),
                ],
            );
            assert_eq!(heights(&released)[0], normal[0]);
            if cancel {
                assert!(commands.is_empty());
            } else {
                let [Command::SetAudioClipAdsr { clip, adsr }] = commands.as_slice() else {
                    panic!("{commands:?}");
                };
                assert_eq!(*clip, id);
                assert!((adsr.attack - expected_attack).abs() < 1e-5);
                assert!(
                    (adsr.attack_curve - expected_curve).abs() < 0.02,
                    "{adsr:?}"
                );
                session.apply(stamp, &commands).unwrap();
                let committed = heights(&draw(&session, vec![]).0);
                let gain = if expected_curve > 0.0 {
                    1.0 / (1.0 + (-2.8_f32).exp())
                } else {
                    held_gain
                };
                for (height, full) in committed.into_iter().zip(full) {
                    assert!((height / full - gain).abs() < 0.08, "{height} / {full}");
                }
                session.undo(session.stamp()).unwrap();
                assert_eq!(heights(&draw(&session, vec![]).0), normal);
            }
        }
    }
}

#[test]
fn alt_drag_grabs_the_visible_steep_adsr_stage_across_its_stroke() {
    let session = session(json!({"sample": SAMPLE, "startBeat": 0, "lengthFrames": 96_000}));
    let track = session.track_id(0).unwrap();
    let clip = session
        .clip_id(track, ndms_session::ClipKind::Audio, 0)
        .unwrap();
    let ctx = Context::default();
    let area = Rect::from_min_size(pos2(60.0, 40.0), vec2(320.0, 100.0));
    let shape = ClipAdsr {
        attack: 1.0,
        attack_curve: 1.0,
        ..ClipAdsr::default()
    };
    let geometry = audio_view::AdsrFrame {
        rect: area,
        length: 4.0,
    };
    let mut drag = None;
    let mut draw = |events| {
        let mut preview = shape;
        let mut command = None;
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 200.0))),
                modifiers: Modifiers::ALT,
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response =
                        ui.interact(area, ui.id().with("clip-waveform"), Sense::click_and_drag());
                    let edit = audio_view::adsr_interaction(
                        &response,
                        &mut drag,
                        (clip, session.stamp()),
                        geometry,
                        shape,
                    );
                    geometry.paint(ui.painter(), &edit, true, Color32::WHITE);
                    preview = edit.preview;
                    command = edit.commit;
                });
            },
        );
        (output, preview, command)
    };
    let (plain, _, _) = draw(vec![]);
    let drawn = plain
        .shapes
        .iter()
        .find_map(|shape| {
            let Shape::Path(path) = &shape.shape else {
                return None;
            };
            path.points
                .iter()
                .find(|point| (point.x - 70.0).abs() < 0.1)
                .copied()
        })
        .expect("the steep attack is drawn at an eighth of its length");
    let grab = drawn + vec2(5.0, 0.0);
    let (hover, _, _) = draw(vec![Event::PointerMoved(grab)]);
    assert!(hover.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Path(path)
            if path.stroke.color == egui::epaint::ColorMode::Solid(color(AMBER)))
    }));
    let button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::ALT,
    };
    assert!(draw(vec![button(grab, true)]).2.is_none());
    let destination = grab + vec2(0.0, 35.0);
    let (_, bent, command) = draw(vec![Event::PointerMoved(destination)]);
    assert!(command.is_none());
    assert!(
        bent.attack_curve > 0.0 && bent.attack_curve < 0.5,
        "{bent:?}"
    );
    assert_eq!(draw(vec![button(destination, false)]).2, Some(bent));
}
