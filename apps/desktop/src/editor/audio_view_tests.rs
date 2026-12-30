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
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("samples")).unwrap();
    let mut samples = vec![[0.0; 2]; 9600];
    samples[2398..2402].fill([0.9, -0.2]);
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: samples.clone(),
    }
    .write_wav(&temp.path().join(SAMPLE))
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":0,"audioClips":[{
        "sample":SAMPLE, "startBeat":0, "lengthFrames":9600,
        "warpEnabled":1, "warpMode":5, "warpBeats":4,
        "reversed":true, "warpPlayStart":0.25, "warpPlayEnd":3.5,
        "warpMarkers":[{"src":0,"beat":0},{"src":2400,"beat":1},{"src":9600,"beat":4}]
    }]}]);
    std::fs::write(temp.path().join("project.json"), manifest.to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(temp.path()).unwrap());
    let initial = session.document().manifest().clone();
    let stamp = session.stamp();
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
                2.5, // The stopped playhead coincides with the reversed marker.
            )
        })
    };

    let (output, _) = draw(vec![]);
    // The marker that a drag held stays picked (AudioClipEditorView.cs:1398 and 1911).
    let marker_positions = |output: &FullOutput| warp_marks(output, &[MUTED, AMBER]);
    let marks = marker_positions(&output);
    let [right, mark, left] = marks.as_slice() else {
        panic!("{marks:?}")
    };
    let expected = left.lerp(*right, 0.75);
    assert!((mark.x - expected.x).abs() < 1.0);
    let peak_ink = track_color(track.color).gamma_multiply(140.0 / 255.0);
    let peak = |output: &FullOutput| {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Mesh(mesh) => Some(&mesh.vertices),
                _ => None,
            })
            .flatten()
            .filter(|vertex| vertex.color == peak_ink)
            .min_by(|a, b| a.pos.y.total_cmp(&b.pos.y))
            .expect("source transient must be drawn")
            .pos
    };
    let original_peak = peak(&output);
    assert!((original_peak.x - expected.x).abs() < 2.0);
    assert!(original_peak.y < mark.y - 30.0);

    let destination = left.lerp(*right, 0.5);
    let escape = |pressed| Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    for release_on_escape in [false, true] {
        assert!(
            draw(vec![Event::PointerMoved(*mark), button(*mark, true)])
                .1
                .is_empty()
        );
        let (preview, commands) = draw(vec![Event::PointerMoved(destination)]);
        assert!(commands.is_empty());
        assert!(ctx.dragged_id().is_some());
        assert!((peak(&preview).x - destination.x).abs() < 2.0);

        let mut events = vec![escape(true)];
        if release_on_escape {
            events.push(button(destination, false));
        }
        let (restored, commands) = draw(events);
        assert!(commands.is_empty());
        assert!(ctx.dragged_id().is_none());
        assert_eq!(marker_positions(&restored), marks);
        assert_eq!(peak(&restored), original_peak);
        if !release_on_escape {
            let held = destination + vec2(20.0, 0.0);
            let (still_restored, commands) = draw(vec![escape(false), Event::PointerMoved(held)]);
            assert!(commands.is_empty());
            assert!(ctx.dragged_id().is_none());
            assert_eq!(marker_positions(&still_restored), marks);
            assert_eq!(peak(&still_restored), original_peak);
            assert!(draw(vec![button(held, false)]).1.is_empty());
        } else {
            assert!(draw(vec![escape(false)]).1.is_empty());
        }
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &initial);
        assert!(!session.can_undo());
    }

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
    session.apply(stamp, &commands).unwrap();
    assert!(session.can_undo());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &initial);
    assert!(!session.can_undo());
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

    let body = handle + vec2(80.0, 15.0);
    let moved = body + vec2(80.0, 0.0);
    assert!(
        draw(
            WaveformStyle::Smooth,
            vec![Event::PointerMoved(body), button(body, true)],
        )
        .1
        .is_empty()
    );
    assert!(
        draw(WaveformStyle::Smooth, vec![Event::PointerMoved(moved)])
            .1
            .is_empty()
    );
    let (_, commands) = draw(WaveformStyle::Smooth, vec![button(moved, false)]);
    assert!(matches!(&commands[..], [Command::MoveClip { clip, .. }] if *clip == id));

    let destination = handle + vec2(74.0, 0.0);
    assert!(
        draw(
            WaveformStyle::Smooth,
            vec![Event::PointerMoved(handle), button(handle, true)]
        )
        .1
        .is_empty()
    );
    let (held, commands) = draw(
        WaveformStyle::Smooth,
        vec![Event::PointerMoved(destination)],
    );
    assert!(commands.is_empty());
    assert!(held.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Text(text) if text.galley.text().starts_with("Attack ") && text.galley.text().ends_with("\u{2009}ms")
    )));
    let ghost = tone.linear_multiply(0.22).gamma_multiply(140.0 / 255.0);
    assert!(held.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Mesh(mesh) if mesh.vertices.iter().any(|v| v.color == ghost)
    )));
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
    let attack = opened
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
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .expect("clip editor's attack handle");
    draw_editor(vec![Event::PointerMoved(attack), button(attack, true)]);
    assert!(draw_editor(vec![button(attack, false)]).1.is_empty());
    draw_editor(vec![button(attack, true)]);
    let (_, reset) = draw_editor(vec![button(attack, false)]);
    assert_eq!(
        reset,
        vec![Command::SetAudioClipAdsr {
            clip: id,
            adsr: ClipAdsr::default()
        }]
    );

    let destination = release - vec2(waveform.width() as f32 * 0.1, 0.0);
    assert!(
        draw_editor(vec![Event::PointerMoved(release), button(release, true)])
            .1
            .is_empty()
    );
    let (held, commands) = draw_editor(vec![Event::PointerMoved(destination)]);
    assert!(commands.is_empty());
    assert!(held.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Text(text) if text.galley.text().starts_with("Release ") && text.galley.text().ends_with("\u{2009}ms")
    )));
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
/// The clip itself takes the new length (ArrangementView.LaneControl.cs 598-622 and 2359-2416).
fn dragging_audio_trim_shows_new_samples_and_leaves_the_hidden_region_out() {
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
    let clip_ink = contour_ink(track_color(track.color));
    let stamp = session.stamp();
    let (original, _) = draw(vec![]);
    let (bounds, strongest_original) = peak(original, clip_ink, "initial draw");
    let edge = pos2(bounds.right(), bounds.top() - 8.0);
    let extend = edge + vec2(120.0, 0.0);
    assert!(
        draw(vec![Event::PointerMoved(edge), button(edge, true)])
            .1
            .is_empty()
    );
    let (preview, commands) = draw(vec![Event::PointerMoved(extend)]);
    assert!(commands.is_empty());
    let (revealed, transient) = peak(preview, clip_ink, "extension");
    assert!((revealed.right() - bounds.right() - 120.0).abs() < 2.0);
    assert!((transient.x - bounds.right() - 80.0).abs() < 8.0);
    assert!(transient.y < strongest_original.y - 4.0);

    let shorten = edge - vec2(40.0, 0.0);
    let (preview, commands) = draw(vec![Event::PointerMoved(shorten)]);
    assert!(commands.is_empty());
    // ArrangementView.cs:3798-3799
    let body = mix(role("BgApp"), track_color(track.color), 0.20);
    let bodies: Vec<_> = preview
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Rect(rect) if rect.fill == body => Some(rect.rect),
            _ => None,
        })
        .collect();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert!((bounds.right() - bodies[0].right() - 40.0).abs() < 2.0);
    assert!(!bodies[0].x_range().contains(strongest_original.x));
    let (retained, quiet) = peak(preview, clip_ink, "shortening");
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

fn linked_canvas(
    track: TrackId,
    assets: Assets,
    editor_height: f32,
) -> impl FnMut(&ProjectSession, Vec<Event>) -> (FullOutput, Vec<Command>) {
    let selection = Some(Selection {
        track,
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

    move |session: &ProjectSession, events| {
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
    }
}

fn waveform_height(output: &FullOutput, color: Color32, share: f32, in_editor: bool) -> f32 {
    let ink = color.gamma_multiply(140.0 / 255.0);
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
    let mut draw = linked_canvas(track.id, assets, if pick_adsr { 420.0 } else { 750.0 });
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
    let curve = nodes()
        .find(|(_, node)| {
            node.label() == Some("Attack curve")
                && node.supports_action(egui::accesskit::Action::SetValue)
        })
        .and_then(|(_, node)| node.bounds())
        .expect("attack curve's numeric drag control");
    let center = pos2(
        (curve.x0 + curve.x1) as f32 / 2.0,
        (curve.y0 + curve.y1) as f32 / 2.0,
    );
    // 140 px run from one end of the cell to the other (CurveCell.cs:24, 84).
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
    let mut cases = vec![(center, raised, release, 0.125, 1.0, 1.0)];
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
    for (start, during, end, beat_share, expected_attack, expected_curve) in cases {
        let heights = |output: &FullOutput| {
            [false, true]
                .map(|pane| waveform_height(output, track_color(track.color), beat_share, pane))
        };
        let full =
            [false, true].map(|pane| waveform_height(&open, track_color(track.color), 0.25, pane));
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
                1.0 / (1.0 + (-4.0 * 50.0 * 2.0 / 140.0_f32).exp())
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
                    1.0 / (1.0 + (-4.0_f32).exp())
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
    let mut draw = |events, modifiers| {
        let mut preview = shape;
        let mut command = None;
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 200.0))),
                modifiers,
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
                    geometry.paint(ui.painter(), &edit, true, Color32::WHITE, 120.0);
                    preview = edit.preview;
                    command = edit.commit;
                });
            },
        );
        (output, preview, command)
    };
    let (plain, _, _) = draw(vec![], Modifiers::NONE);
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
    let (hover, _, _) = draw(vec![Event::PointerMoved(grab)], Modifiers::ALT);
    assert!(hover.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Path(path)
            if path.stroke.color == egui::epaint::ColorMode::Solid(color(AMBER)))
    }));
    assert_eq!(
        hover.platform_output.cursor_icon,
        egui::CursorIcon::ResizeVertical
    );
    let alt_button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::ALT,
    };
    assert!(
        draw(vec![alt_button(grab, true)], Modifiers::ALT)
            .2
            .is_none()
    );
    let destination = grab + vec2(0.0, 35.0);
    let (_, bent, command) = draw(vec![Event::PointerMoved(destination)], Modifiers::ALT);
    assert!(command.is_none());
    assert!(
        bent.attack_curve > 0.0 && bent.attack_curve < 0.5,
        "{bent:?}"
    );
    assert_eq!(
        draw(vec![alt_button(destination, false)], Modifiers::ALT).2,
        Some(bent)
    );
    draw(
        vec![Event::PointerMoved(grab), button(grab, true)],
        Modifiers::NONE,
    );
    assert!(draw(vec![button(grab, false)], Modifiers::NONE).2.is_none());
    draw(vec![button(grab, true)], Modifiers::NONE);
    let (_, _, reset) = draw(vec![button(grab, false)], Modifiers::NONE);
    assert_eq!(
        reset,
        Some(ClipAdsr {
            attack_curve: 0.0,
            ..shape
        })
    );
}

fn click_tool(output: &FullOutput, label: &str) -> Vec<Event> {
    let pos = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing tool control {label}"));
    vec![
        Event::PointerMoved(pos),
        button(pos, true),
        button(pos, false),
    ]
}

#[test]
fn envelope_draw_and_line_are_staged_until_release_and_cancel_on_revision_change() {
    let mut session = session(json!({"sample":SAMPLE, "startBeat":0, "lengthFrames":96_000}));
    let assets = assets(vec![[0.2, 0.15]; 96_000]);
    let ctx = Context::default();
    crate::theme::install(&ctx);
    let mut editor = Editor::default();
    editor.grid_settings.snap = false;
    let mut draw = |session: &ProjectSession, events| {
        let song = Song::read(session, &assets);
        let selection = Some(Selection {
            track: song.tracks[0].id,
            clip: Some(0),
        });
        let (output, commands) = frame(&ctx, events, |ui| {
            editor.show(ui, session, &song, &assets, selection, 0.0)
        });
        let preview = editor
            .clip_envelope_preview(session.stamp())
            .map(|(_, _, cmd)| cmd.clone());
        (output, commands, preview)
    };

    let (output, _, _) = draw(&session, vec![]);
    let (output, _, _) = draw(&session, click_tool(&output, "Envelope"));
    let (output, _, _) = draw(&session, click_tool(&output, "Line"));
    let [left, right] = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Path(path)
                if path.stroke.color == egui::epaint::ColorMode::Solid(themed(AMBER))
                    && path.points.len() == 2 =>
            {
                Some([path.points[0], path.points[1]])
            }
            _ => None,
        })
        .expect("empty volume envelope is a flat line");
    let from = left + vec2(3.0, 65.0);
    let to = left.lerp(right, 0.6) + vec2(0.0, 36.0);
    assert!(
        draw(
            &session,
            vec![Event::PointerMoved(from), button(from, true)]
        )
        .1
        .is_empty()
    );
    let (_, pending, preview) = draw(&session, vec![Event::PointerMoved(to)]);
    assert!(pending.is_empty());
    let Some(Command::SetClipEnvelope {
        clip,
        lane: ndms_session::ClipEnvelopeLane::Volume,
        points,
    }) = preview
    else {
        panic!("a held fade must stage a volume edit");
    };
    assert_eq!(points.len(), 2);
    assert_eq!((points[0].beat, points[0].value), (0.0, 0.0));
    assert!((points[1].beat - 2.4).abs() < 0.02);
    assert!((0.0..1.0).contains(&points[1].value));
    assert!(!session.can_undo());

    let (_, commands, preview) = draw(&session, vec![button(to, false)]);
    assert_eq!(
        commands,
        vec![Command::SetClipEnvelope {
            clip,
            lane: ndms_session::ClipEnvelopeLane::Volume,
            points
        }]
    );
    assert!(preview.is_none());
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"][0]["value"],
        0.0
    );
    session.undo(session.stamp()).unwrap();
    assert!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"].is_null()
    );

    let (output, _, _) = draw(&session, vec![]);
    draw(&session, click_tool(&output, "Draw"));
    let (_, _, preview) = draw(&session, vec![Event::PointerMoved(to), button(to, true)]);
    assert!(preview.is_some());
    session
        .apply(
            session.stamp(),
            &[Command::SetClipGain { clip, gain: 0.75 }],
        )
        .unwrap();
    let (_, commands, preview) = draw(&session, vec![button(to, false)]);
    assert!(commands.is_empty() && preview.is_none());
    assert!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"].is_null()
    );
}

/// AudioClipEditorView.cs:1397 and 1943. The chip counts in the arrangement's bars.
#[test]
fn a_click_picks_a_warp_marker_and_shows_where_it_plays() {
    let session = session(json!({
        "sample":SAMPLE, "startBeat":4, "lengthFrames":9600,
        "warpEnabled":1, "warpMode":5, "warpBeats":4, "warpPlayStart":0.5, "warpPlayEnd":3.5,
        "warpMarkers":[{"src":0,"beat":0},{"src":3000,"beat":1.25},{"src":9600,"beat":4}]
    }));
    let assets = assets(vec![[0.1, 0.2]; 9600]);
    let song = Song::read(&session, &assets);
    let ctx = Context::default();
    crate::theme::install(&ctx);
    let mut editor = Editor::default();
    let mut draw = |events| {
        frame(&ctx, events, |ui| {
            let selection = Selection {
                track: song.tracks[0].id,
                clip: Some(0),
            };
            editor.show(ui, &session, &song, &assets, Some(selection), 0.0)
        })
    };
    let chip = |output: &FullOutput| {
        output.shapes.iter().find_map(|entry| match &entry.shape {
            // The ruler writes its own positions in another colour.
            Shape::Text(text) if text.fallback_color == color(AMBER) => {
                let text = text.galley.text();
                (text.split('.').count() == 3).then(|| text.to_owned())
            }
            _ => None,
        })
    };
    let (output, _) = draw(vec![]);
    assert_eq!(chip(&output), None);
    let marks = warp_marks(&output, &[MUTED]);
    let [_, middle, last] = marks[..] else {
        panic!("{marks:?}")
    };
    let empty = middle.lerp(last, 0.3);
    for (at, position, picked) in [
        (middle, Some("2.1.4"), 1),
        (last.lerp(middle, 0.005), Some("2.4.3"), 1),
        (empty, None, 0),
    ] {
        for events in [
            vec![Event::PointerMoved(at), button(at, true)],
            vec![button(at, false)],
        ] {
            assert_eq!(draw(events).1, [], "{position:?}");
        }
        // The mark keeps its colour after the pointer has left it.
        let (output, _) = draw(vec![Event::PointerMoved(empty)]);
        assert_eq!(chip(&output).as_deref(), position);
        assert_eq!(warp_marks(&output, &[AMBER]).len(), picked);
    }
}

#[test]
fn audio_sample_draw_and_erase_sweep_warp_markers_as_single_edits() {
    let session = session(json!({
        "sample":SAMPLE, "startBeat":0, "lengthFrames":9600,
        "warpEnabled":1, "warpMode":5, "warpBeats":4,
        "warpMarkers":[{"src":0,"beat":0},{"src":2400,"beat":1},{"src":4800,"beat":2},{"src":9600,"beat":4}]
    }));
    let assets = assets(vec![[0.1, 0.2]; 9600]);
    let song = Song::read(&session, &assets);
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
                    track: song.tracks[0].id,
                    clip: Some(0),
                }),
                0.0,
            )
        })
    };
    let (output, _) = draw(vec![]);
    let marks = warp_marks(&output, &[MUTED]);
    let [left, one, two, right] = marks.as_slice() else {
        panic!("{marks:?}")
    };
    draw(click_tool(&output, "Draw"));
    let at = two.lerp(*right, 0.5);
    let (output, cmds) = draw(vec![
        Event::PointerMoved(at),
        button(at, true),
        button(at, false),
    ]);
    let [
        Command::SetAudioClipWarp {
            warp: Some(warp), ..
        },
    ] = cmds.as_slice()
    else {
        panic!("{cmds:?}")
    };
    assert_eq!(warp.markers.len(), 5);
    assert!((warp.markers[3].beat - 3.0).abs() < 1e-5);
    assert!((warp.markers[3].source_frame - 7200.0).abs() < 1e-3);

    draw(click_tool(&output, "Erase"));
    let from = left.lerp(*one, 0.2);
    let end = two.lerp(*right, 0.75);
    assert!(
        draw(vec![Event::PointerMoved(from), button(from, true)])
            .1
            .is_empty()
    );
    assert!(draw(vec![Event::PointerMoved(end)]).1.is_empty());
    let (_, cmds) = draw(vec![button(end, false)]);
    let [
        Command::SetAudioClipWarp {
            warp: Some(warp), ..
        },
    ] = cmds.as_slice()
    else {
        panic!("{cmds:?}")
    };
    assert_eq!(
        warp.markers
            .iter()
            .map(|point| point.beat)
            .collect::<Vec<_>>(),
        [0.0, 4.0]
    );
}

#[test]
fn audio_clip_split_at_beat_keeps_reversed_warp_trim_and_envelope() {
    let dir = tempfile::tempdir().unwrap();
    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.1, -0.2]; 9600],
    };
    audio
        .write_wav_with_channels(&dir.path().join("clip.wav"), 2)
        .unwrap();
    let original = json!({
        "sample":"clip.wav", "startBeat":3.0, "lengthFrames":9600, "active":true,
        "warpEnabled":1, "warpMode":5, "warpBeats":4.0,
        "reversed":true, "warpPlayStart":0.5, "warpPlayEnd":3.5,
        "warpMarkers":[{"src":0,"beat":0},{"src":2400,"beat":1},{"src":9600,"beat":4}],
        "volumeEnvelope":[{"beat":0,"value":1},{"beat":3,"value":0}]
    });
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":0,"audioClips":[original]}]);
    std::fs::write(dir.path().join("project.json"), manifest.to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(dir.path()).unwrap());
    let track = session.track_id(0).unwrap();
    let clip = session
        .clip_id(track, ndms_session::ClipKind::Audio, 0)
        .unwrap();
    let before = session.stamp();
    session
        .apply(
            before,
            &[Command::SplitAudioClipAtBeat {
                clip,
                beat: 4.25,
                fade_at_cut: false,
            }],
        )
        .unwrap();
    let clips = session.document().manifest()["tracks"][0]["audioClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips.len(), 2);
    assert_eq!(clips[0]["warpPlayStart"], 2.25);
    assert_eq!(clips[0]["warpPlayEnd"], 3.5);
    assert_eq!(clips[1]["startBeat"], 4.25);
    assert_eq!(clips[1]["warpPlayStart"], 0.5);
    assert_eq!(clips[1]["warpPlayEnd"], 2.25);
    assert_eq!(clips[1]["warpMarkers"], original["warpMarkers"]);
    assert!(
        (clips[1]["volumeEnvelope"][0]["value"].as_f64().unwrap() - (1.0 - 1.25 / 3.0)).abs()
            < 1e-6
    );
    assert_eq!(
        session.clip_id(track, ndms_session::ClipKind::Audio, 0),
        Some(clip)
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"],
        json!([original])
    );
}

struct EnvelopeView {
    ctx: Context,
    assets: Assets,
    editor: Editor,
}

impl EnvelopeView {
    fn new() -> Self {
        let ctx = Context::default();
        crate::theme::install(&ctx);
        let mut editor = Editor::default();
        editor.grid_settings.snap = false;
        Self {
            ctx,
            assets: assets(vec![[0.25, -0.25]; 96_000]),
            editor,
        }
    }

    fn draw(
        &mut self,
        session: &ProjectSession,
        clip: usize,
        position: f64,
        events: Vec<Event>,
    ) -> (FullOutput, Vec<Command>) {
        let song = Song::read(session, &self.assets);
        let selection = Some(Selection {
            track: song.tracks[0].id,
            clip: Some(clip),
        });
        let modifiers = events
            .iter()
            .rev()
            .find_map(|event| match event {
                Event::PointerButton { modifiers, .. } | Event::Key { modifiers, .. } => {
                    Some(*modifiers)
                }
                _ => None,
            })
            .unwrap_or_default();
        let mut commands = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(780.0, 420.0))),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    commands =
                        self.editor
                            .show(ui, session, &song, &self.assets, selection, position);
                });
            },
        );
        (output, commands)
    }

    fn click(
        &mut self,
        session: &ProjectSession,
        clip: usize,
        position: f64,
        output: &FullOutput,
        label: &str,
    ) -> (FullOutput, Vec<Command>) {
        let mut events = click_tool(output, label);
        let release = events.pop().unwrap();
        let (_, mut commands) = self.draw(session, clip, position, events);
        commands.extend(self.draw(session, clip, position, vec![release]).1);
        let (output, edits) = self.draw(session, clip, position, vec![]);
        commands.extend(edits);
        (output, commands)
    }
}

/// The warp markers on screen, at the middle of the wave. AudioClipEditorView.cs:1897 keeps a
/// triangle five points inside the view, so one that touches the edge stands on the edge.
pub(crate) fn warp_marks(output: &FullOutput, inks: &[Color32]) -> Vec<Pos2> {
    let rect = wave_rect(output);
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Path(path) if path.closed && inks.iter().any(|ink| path.fill == color(*ink)) => {
                match path.points[..] {
                    [a, b, tip] if a.y == b.y && b.x - a.x == 10.0 && tip.y - a.y == 8.0 => {
                        Some(tip.x)
                    }
                    _ => None,
                }
            }
            _ => None,
        })
        .map(|x| {
            let x = if x - rect.left() <= 5.0 {
                rect.left()
            } else if rect.right() - x <= 5.0 {
                rect.right()
            } else {
                x
            };
            pos2(x, rect.center().y)
        })
        .collect()
}

fn wave_rect(output: &FullOutput) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Rect(shape)
                if shape.fill == color(WELL)
                    && shape.rect.width() > 400.0
                    && shape.rect.height() > 80.0 =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
        .expect("waveform")
}

#[test]
fn waveform_brackets_win_over_markers_and_playhead_and_trim_only_on_release() {
    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("source.nota");
    std::fs::create_dir_all(bundle.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.25]; 96_000],
    }
    .write_wav(&bundle.join(SAMPLE))
    .unwrap();
    for (warped, shaped) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut manifest = ProjectDocument::new().manifest().clone();
        let mut clip =
            json!({"sample": SAMPLE, "startBeat":4, "reversed":true, "extra":{"keep":true}});
        if shaped {
            clip["adsr"] = json!({"attack":0.05,"sustain":0.75,"release":0.1,"extra":42});
            clip["volumeEnvelope"] = json!([{"beat":0.0,"value":0.7},{"beat":2.0,"value":0.5}]);
            clip["panEnvelope"] = json!([{"beat":0.0,"value":-0.2},{"beat":1.0,"value":0.3}]);
            clip["warpMode"] = json!(5);
            clip["warpEnabled"] = json!(0);
            clip["warpBeats"] = json!(4);
            clip["warpPlayStart"] = json!(1.0);
            clip["warpPlayEnd"] = json!(3.0);
            clip["warpMarkers"] = json!([{"src":24000.5,"beat":0.0},{"src":32000.5,"beat":3.0},{"src":72000.5,"beat":4.0}]);
        }
        if warped {
            clip["lengthFrames"] = json!(96_000);
            clip["warpEnabled"] = json!(1);
            clip["warpBeats"] = json!(4);
            clip["warpPlayStart"] = json!(1.0);
            clip["warpPlayEnd"] = json!(3.0);
            clip["warpMarkers"] = json!([{"src":0.0,"beat":0.0},{"src":72000.0,"beat":3.0},{"src":96000.0,"beat":4.0}]);
        } else {
            clip["sourceOffsetFrames"] = json!(24000.5);
            clip["lengthFrames"] = json!(48000);
        }
        manifest["tracks"] = json!([{"type":0, "audioClips":[clip]}]);
        std::fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let before = session.document().manifest().clone();
        let mut view = EnvelopeView::new();
        let rect = wave_rect(&view.draw(&session, 0, 4.0, vec![]).0);
        let at = |share| rect.left_center().lerp(rect.right_center(), share);
        let start = at(0.25);
        let end = at(0.5);
        for cancel in [true, false] {
            let mut draw = |events| {
                let (output, edits) = view.draw(&session, 0, 4.0, events);
                assert_eq!(view.editor.take_seek(), None);
                (output, edits)
            };
            assert!(
                draw(vec![Event::PointerMoved(start), button(start, true)])
                    .1
                    .is_empty()
            );
            let (preview, edits) = draw(vec![Event::PointerMoved(end)]);
            assert!(edits.is_empty());
            // AudioClipEditorView.cs:875
            assert!(preview.shapes.iter().any(|shape| matches!(&shape.shape,
                Shape::LineSegment{points:[a,b],stroke} if a.x==b.x && (a.x-end.x).abs()<0.5 && stroke.color==role("TextStrong"))));
            if cancel {
                assert!(
                    draw(vec![envelope_key(Key::Escape, Modifiers::NONE)])
                        .1
                        .is_empty()
                );
                assert!(draw(vec![button(end, false)]).1.is_empty());
                assert_eq!(session.document().manifest(), &before);
                assert!(!session.can_undo());
                continue;
            }
            let (_, edits) = draw(vec![button(end, false)]);
            assert_eq!(edits.len(), 1);
            session.apply(session.stamp(), &edits).unwrap();
            let after = session.document().manifest().clone();
            let clip = &after["tracks"][0]["audioClips"][0];
            assert_eq!(
                ndms_session::ClipWarpMode::from_clip(clip).unwrap(),
                ndms_session::ClipWarpMode::from_clip(&before["tracks"][0]["audioClips"][0])
                    .unwrap()
            );
            for field in ["extra", "adsr", "volumeEnvelope", "panEnvelope"] {
                assert_eq!(clip[field], before["tracks"][0]["audioClips"][0][field]);
            }
            if warped {
                assert_eq!(clip["warpPlayStart"], 1.0);
                assert_eq!(clip["warpPlayEnd"], 2.0);
                assert_eq!(
                    clip["warpMarkers"],
                    before["tracks"][0]["audioClips"][0]["warpMarkers"]
                );
            } else {
                assert_eq!(clip["sourceOffsetFrames"], 24000.5);
                assert_eq!(clip["lengthFrames"], 24000);
                // The markers of an unwarped clip wait for its region (ClipWarpOps.cpp:183-193).
                let markers = &before["tracks"][0]["audioClips"][0]["warpMarkers"];
                assert_eq!(clip["warpMarkers"], *markers);
                assert_eq!(clip["warpMarkedRegion"].is_null(), markers.is_null());
            }
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
            session.redo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &after);
            let saved = temp.path().join(format!("trim-{warped}-{shaped}.nota"));
            ndms_storage::save_as(session.document(), &saved).unwrap();
            let reopened = ProjectDocument::open(&saved).unwrap();
            let actual = &reopened.manifest()["tracks"][0]["audioClips"][0];
            for key in [
                "warpMarkers",
                "warpPlayStart",
                "warpPlayEnd",
                "sourceOffsetFrames",
                "lengthFrames",
                "extra",
                "adsr",
                "volumeEnvelope",
                "panEnvelope",
            ] {
                assert_eq!(actual[key], clip[key]);
            }
            if shaped && !warped {
                view.editor.clip_panel.audio.shown = false;
                let (output, _) = view.draw(&session, 0, 4.0, vec![]);
                let (_, mut edits) = view.click(&session, 0, 4.0, &output, "Warp");
                // The first Warp reads the source for its tempo before it edits the clip.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while edits.is_empty() {
                    assert!(std::time::Instant::now() < deadline, "warp did not follow");
                    std::thread::yield_now();
                    edits = view.draw(&session, 0, 4.0, vec![]).1;
                }
                assert_eq!(edits.len(), 1);
                session.apply(session.stamp(), &edits).unwrap();
                let current = &session.document().manifest()["tracks"][0]["audioClips"][0];
                let markers = current["warpMarkers"].as_array().unwrap();
                assert_eq!(markers.len(), 2);
                assert_eq!(markers[0]["src"], 24000.5);
                assert_eq!(markers[1]["src"], 48000.5);
                session.undo(session.stamp()).unwrap();
                assert_eq!(session.document().manifest(), &after);
            }
        }
    }
}

/// AudioClipEditorView.cs:2042-2066 and RulerLabels.cs:27.
#[test]
fn f0945_the_waveform_ruler_marks_beats_and_16ths_when_they_fit() {
    use super::{RulerStep::*, ruler_label, ruler_steps};
    // One digit of the bar number at 6 points a character.
    let steps = |beat_width| ruler_steps(beat_width, 4.0, 1, 6.0);
    assert_eq!(steps(200.0), (Beats(0.25), Beats(0.03125)));
    assert_eq!(steps(100.0), (Beats(0.5), Beats(0.0625)));
    assert_eq!(steps(40.0), (Beats(1.0), Beats(0.25)));
    assert_eq!(steps(20.0), (Bars(1), Beats(0.5)));
    assert_eq!(steps(2.0), (Bars(4), Bars(1)));
    // Beats of a 3/8 bar are 1.5 long.
    assert_eq!(ruler_steps(40.0, 1.5, 1, 6.0).0, Beats(1.0));
    let label = |bar, beat| ruler_label(bar, beat);
    assert_eq!(label(8, 0.0), "9");
    assert_eq!(label(8, 1.0), "9.2");
    assert_eq!(label(8, 1.5), "9.2.3");
    assert_eq!(label(8, 0.25), "9.1.2");

    let session = session(json!({"sample": SAMPLE, "startBeat": 4, "lengthFrames": 96_000}));
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 4.0, vec![]);
    let texts: Vec<_> = (output.shapes.iter())
        .filter_map(|shape| match &shape.shape {
            Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        })
        .collect();
    for text in ["2", "2.2", "2.3", "2.4"] {
        assert!(texts.contains(&text), "{text}: {texts:?}");
    }
}

#[test]
fn waveform_ruler_and_playhead_seek_in_played_time_without_editing() {
    for warped in [false, true] {
        let mut clip =
            json!({"sample": SAMPLE, "startBeat": 4, "lengthFrames": 96_000, "reversed":true});
        if warped {
            clip["warpEnabled"] = json!(1);
            clip["warpBeats"] = json!(8);
            clip["warpPlayStart"] = json!(1);
            clip["warpPlayEnd"] = json!(6);
            clip["warpMarkers"] =
                json!([{"src":0,"beat":0},{"src":48000,"beat":4},{"src":96000,"beat":8}]);
        }
        let session = session(clip);
        let mut view = EnvelopeView::new();
        let (output, _) = view.draw(&session, 0, 4.0, vec![]);
        let rect = wave_rect(&output);
        let ruler = pos2(rect.center().x, rect.top() + 5.);
        let (_, edits) = view.draw(
            &session,
            0,
            4.0,
            vec![Event::PointerMoved(ruler), button(ruler, true)],
        );
        assert!(edits.is_empty());
        assert_eq!(view.editor.take_seek(), Some(6.0));
        let end = rect.left_center().lerp(rect.right_center(), 0.75);
        let (_, edits) = view.draw(&session, 0, 6.0, vec![Event::PointerMoved(end)]);
        assert!(edits.is_empty());
        let beat = if warped { 8.0 } else { 7.0 };
        assert_eq!(view.editor.take_seek(), Some(beat));
        assert!(
            view.draw(&session, 0, beat, vec![button(end, false)])
                .1
                .is_empty()
        );
        assert_eq!(view.editor.take_seek(), None);
        view.draw(
            &session,
            0,
            beat,
            vec![Event::PointerMoved(end), button(end, true)],
        );
        let (_, edits) = view.draw(&session, 0, beat, vec![Event::PointerMoved(rect.center())]);
        assert!(edits.is_empty());
        assert_eq!(view.editor.take_seek(), Some(6.0));
        assert!(
            view.draw(&session, 0, 6.0, vec![button(rect.center(), false)])
                .1
                .is_empty()
        );
        assert!(!session.can_undo());
    }
}

fn envelope_key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn envelope_click(pos: Pos2, modifiers: Modifiers, pressed: bool) -> Event {
    Event::PointerButton {
        button: PointerButton::Primary,
        pos,
        modifiers,
        pressed,
    }
}

fn envelope_path(output: &FullOutput) -> &[Pos2] {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Path(path)
                if path.stroke.color == egui::epaint::ColorMode::Solid(themed(AMBER))
                    && path.points.len() >= 2 =>
            {
                Some(path.points.as_slice())
            }
            _ => None,
        })
        .expect("drawn audio envelope")
}

fn grid_session(bundle: &std::path::Path, warped: bool) -> ProjectSession {
    std::fs::create_dir_all(bundle.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.25]; 96_000],
    }
    .write_wav(&bundle.join(SAMPLE))
    .unwrap();
    let mut clip = json!({
        "sample": SAMPLE, "startBeat": 4.03, "lengthFrames": 96000,
        "reversed": true, "extra": {"keep": true}
    });
    if warped {
        clip["warpEnabled"] = json!(1);
        clip["warpBeats"] = json!(4);
        clip["warpMarkers"] =
            json!([{"src":0,"beat":0},{"src":24000,"beat":1},{"src":96000,"beat":4}]);
    }
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":0, "audioClips":[clip]}]);
    std::fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
    ProjectSession::new(ProjectDocument::open(bundle).unwrap())
}

#[test]
fn f0268_audio_header_sets_the_played_envelope_grid_and_saves_one_edit() {
    for warped in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("source.nota");
        let mut session = grid_session(&bundle, warped);
        let before = session.document().manifest().clone();
        let mut view = EnvelopeView::new();
        view.ctx.style_mut(|style| style.animation_time = 0.);
        let (mut output, _) = view.draw(&session, 0, 4.03, vec![]);
        let auto = output
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Text(text) if text.galley.text().starts_with("Auto · 1/") => {
                    Some(text.galley.text().to_owned())
                }
                _ => None,
            })
            .expect("Sample header has a grid even with Warp off");
        for label in [&auto, "1/4", "Envelope", "1/4", "Dotted", "Draw"] {
            let (next, edits) = view.click(&session, 0, 4.03, &output, label);
            assert!(edits.is_empty(), "{label}");
            output = next;
        }
        assert!(
            output
                .shapes
                .iter()
                .any(|entry| matches!(&entry.shape, Shape::Text(t) if t.galley.text() == "1/4."))
        );
        assert!(!session.can_undo());
        let line = envelope_path(&output);
        let point = line[0].lerp(*line.last().unwrap(), 0.4) + vec2(0., 35.);
        let snapped_x = line[0].lerp(*line.last().unwrap(), 1.5 / 4.).x;
        assert!(output.shapes.iter().any(|entry| matches!(&entry.shape,
            Shape::LineSegment { points: [a,b], stroke }
                if a.x == b.x && (a.x - snapped_x).abs() < 0.5 && stroke.color == role("GridSubBeat"))));
        for (mods, expected) in [(Modifiers::ALT, 1.6), (Modifiers::NONE, 1.5)] {
            let (_, pending) = view.draw(
                &session,
                0,
                4.03,
                vec![
                    Event::PointerMoved(point),
                    envelope_click(point, mods, true),
                ],
            );
            assert!(pending.is_empty());
            let (_, edits) = view.draw(&session, 0, 4.03, vec![envelope_click(point, mods, false)]);
            assert_eq!(edits.len(), 1);
            session.apply(session.stamp(), &edits).unwrap();
            let after = session.document().manifest().clone();
            let actual = after["tracks"][0]["audioClips"][0]["volumeEnvelope"][0]["beat"]
                .as_f64()
                .unwrap();
            assert!(
                (actual - expected).abs() < 1e-5,
                "warp {warped}, {mods:?}, beat {actual}"
            );
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
            assert!(!session.can_undo());
            session.redo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &after);
            if mods.alt {
                session.undo(session.stamp()).unwrap();
                view.draw(&session, 0, 4.03, vec![]);
            }
        }
        let saved = temp.path().join(format!("envelope-{warped}.nota"));
        ndms_storage::save_as(session.document(), &saved).unwrap();
        let reopened = ProjectDocument::open(&saved).unwrap();
        let mut tracks = reopened.manifest()["tracks"].clone();
        let sample = &mut tracks[0]["audioClips"][0]["sample"];
        assert_eq!(
            std::fs::read(saved.join(sample.as_str().unwrap())).unwrap(),
            std::fs::read(bundle.join(SAMPLE)).unwrap()
        );
        *sample = json!(SAMPLE);
        assert_eq!(tracks, session.document().manifest()["tracks"]);
    }
}

#[test]
fn f0268_audio_bars_keep_the_project_numerator_under_a_meter_marker() {
    for warped in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let source = grid_session(&temp.path().join("source.nota"), warped);
        let mut manifest = source.document().manifest().clone();
        manifest["transport"]["meterMarkers"] = json!([{"bar":0,"numerator":3,"denominator":4}]);
        let session = ProjectSession::new(source.document().with_manifest(manifest).unwrap());
        let mut view = EnvelopeView::new();
        view.ctx.style_mut(|style| style.animation_time = 0.);
        view.editor.grid_settings = GridSettings::default();
        for id in [
            crate::settings::Shortcut::GridAdaptive,
            crate::settings::Shortcut::GridWider,
            crate::settings::Shortcut::GridWider,
        ] {
            view.editor.grid_settings.apply(id);
        }
        let (mut output, _) = view.draw(&session, 0, 4.03, vec![]);
        assert!(
            output
                .shapes
                .iter()
                .any(|entry| matches!(&entry.shape, Shape::Text(t) if t.galley.text() == "1 bar"))
        );
        for label in ["Envelope", "Draw"] {
            output = view.click(&session, 0, 4.03, &output, label).0;
        }
        let line = envelope_path(&output);
        let point = line[0].lerp(*line.last().unwrap(), 0.4) + vec2(0., 35.);
        view.draw(
            &session,
            0,
            4.03,
            vec![
                Event::PointerMoved(point),
                envelope_click(point, Modifiers::NONE, true),
            ],
        );
        let (_, edits) = view.draw(
            &session,
            0,
            4.03,
            vec![envelope_click(point, Modifiers::NONE, false)],
        );
        let mut session = session;
        session.apply(session.stamp(), &edits).unwrap();
        // Beat 1.6 is nearer to 0 than to 4. A three-beat bar would take it to 3.
        assert_eq!(
            session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"][0]["beat"],
            0.0,
            "warp {warped}"
        );
    }
}

#[test]
fn f0268_warp_markers_and_brackets_snap_unless_alt_is_held_and_raw_trim_stays_free() {
    for (warped, marker) in [(true, true), (true, false), (false, false)] {
        let temp = tempfile::tempdir().unwrap();
        let mut session = grid_session(&temp.path().join("source.nota"), warped);
        let before = session.document().manifest().clone();
        for mods in [Modifiers::NONE, Modifiers::ALT] {
            let mut view = EnvelopeView::new();
            view.editor.grid_settings = GridSettings::default();
            view.editor
                .grid_settings
                .apply(crate::settings::Shortcut::GridAdaptive);
            let (output, _) = view.draw(&session, 0, 4.03, vec![]);
            let rect = wave_rect(&output);
            let at = |part| rect.left_center().lerp(rect.right_center(), part);
            // Reversed source. Move the 1-beat marker to 2.4 or the end bracket to 3.4.
            let (from, to) = if marker {
                (at(0.75), at(0.4))
            } else {
                (rect.left_center() + vec2(1., 0.), at(0.15))
            };
            for events in [
                vec![Event::PointerMoved(from), button(from, true)],
                vec![Event::PointerMoved(to)],
            ] {
                assert!(view.draw(&session, 0, 4.03, events).1.is_empty());
            }
            let (_, edits) = view.draw(&session, 0, 4.03, vec![envelope_click(to, mods, false)]);
            assert_eq!(edits.len(), 1, "warp {warped}, marker {marker}, {mods:?}");
            session.apply(session.stamp(), &edits).unwrap();
            let after = session.document().manifest().clone();
            let clip = &after["tracks"][0]["audioClips"][0];
            if marker {
                assert_eq!(clip["warpMarkers"][1]["src"], 24000.);
                let beat = clip["warpMarkers"][1]["beat"].as_f64().unwrap();
                assert!(
                    (beat - if mods.alt { 2.4 } else { 2. }).abs() < 1e-5,
                    "{beat}"
                );
            } else if warped {
                let beat = clip["warpPlayEnd"].as_f64().unwrap();
                assert!(
                    (beat - if mods.alt { 3.4 } else { 3. }).abs() < 1e-5,
                    "{beat}"
                );
            } else {
                assert_eq!(clip["lengthFrames"], 81600);
                assert!(clip["warpMarkers"].is_null());
            }
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
            assert!(!session.can_undo());
            session.redo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &after);

            let saved = temp.path().join(format!("alt-{}.nota", mods.alt));
            ndms_storage::save_as(session.document(), &saved).unwrap();
            let reopened = ProjectDocument::open(&saved).unwrap();
            let saved = &reopened.manifest()["tracks"][0]["audioClips"][0];
            for key in ["warpMarkers", "warpPlayEnd", "lengthFrames", "extra"] {
                assert_eq!(saved[key], clip[key], "{key} {mods:?}");
            }
            session.undo(session.stamp()).unwrap();
        }
    }
}

#[test]
fn envelope_menu_transforms_and_inserts_shapes_as_separate_undo_steps() {
    let initial = json!([
        {"beat": 0.0, "value": 0.2, "curve": 0.35},
        {"beat": 1.0, "value": 0.35, "curve": -0.6},
        {"beat": 4.0, "value": 0.8, "curve": 0.0}
    ]);
    let mut session = session(json!({
        "sample": SAMPLE, "startBeat": 0, "lengthFrames": 96_000, "volumeEnvelope": initial
    }));
    let authored = |session: &ProjectSession| {
        session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"].clone()
    };
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 0.0, vec![]);
    let (output, _) = view.click(&session, 0, 0.0, &output, "Envelope");
    let line = envelope_path(&output);
    let pointer = line[0].lerp(*line.last().unwrap(), 0.4) + vec2(0.0, 30.0);
    view.draw(
        &session,
        0,
        0.0,
        vec![
            Event::PointerMoved(pointer),
            button(pointer, true),
            button(pointer, false),
        ],
    );
    let (output, commands) = view.draw(
        &session,
        0,
        0.0,
        vec![envelope_key(Key::A, Modifiers::COMMAND)],
    );
    assert!(commands.is_empty());
    let (output, _) = view.click(&session, 0, 0.0, &output, "Edit envelope");
    let (_, commands) = view.click(&session, 0, 0.0, &output, "Reverse time");
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    let reversed = authored(&session);
    assert_eq!(reversed[0], json!({"beat":0.0,"value":0.8,"curve":0.6}));
    assert_eq!(reversed[1], json!({"beat":3.0,"value":0.35,"curve":-0.35}));
    assert_eq!(reversed[2]["value"], 0.2);

    let (output, _) = view.draw(&session, 0, 0.0, vec![]);
    let (output, _) = view.click(&session, 0, 0.0, &output, "Edit envelope");
    view.click(&session, 0, 0.0, &output, "Shapes");
    let (output, commands) = view.draw(&session, 0, 0.0, vec![]);
    assert!(commands.is_empty());
    assert!(view.editor.clip_envelope_preview(session.stamp()).is_none());
    assert!(output.shapes.iter().any(|shape| matches!(
        &shape.shape, Shape::Path(path) if path.stroke.color == egui::epaint::ColorMode::Solid(themed(SUBTLE))
            && path.points.len() > 100
    )), "shape preview draws before inserting");
    assert_eq!(authored(&session), reversed);
    let (_, commands) = view.click(&session, 0, 0.0, &output, "Insert shape");
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    let shaped = authored(&session);
    assert_eq!(shaped.as_array().unwrap().len(), 17);
    assert_eq!(shaped[0]["value"], 0.2);
    assert_eq!(shaped[4]["beat"], 1.0);
    assert!((shaped[4]["value"].as_f64().unwrap() - 0.9).abs() < 1e-12);
    assert_eq!(shaped[16]["beat"], 4.0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(authored(&session), reversed);
    session.undo(session.stamp()).unwrap();
    assert_eq!(authored(&session), initial);
}

#[test]
fn envelope_range_clipboard_converts_volume_to_pan_on_another_clip() {
    let initial = json!([
        {"beat": 0.0, "value": 0.25, "curve": 0.0},
        {"beat": 4.0, "value": 0.75, "curve": 0.0}
    ]);
    let mut session = session(json!({
        "sample": SAMPLE, "startBeat": 0, "lengthFrames": 96_000, "volumeEnvelope": initial
    }));
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][0]["audioClips"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "sample": SAMPLE, "startBeat": 8, "lengthFrames": 96_000,
            "panEnvelope": [{"beat": 0.0, "value": 0.0}, {"beat": 4.0, "value": 0.0}]
        }));
    session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 0.0, vec![]);
    let (output, _) = view.click(&session, 0, 0.0, &output, "Envelope");
    let line = envelope_path(&output);
    let start = line[0].lerp(*line.last().unwrap(), 0.25) + vec2(0.0, -20.0);
    let end = line[0].lerp(*line.last().unwrap(), 0.75) + vec2(0.0, -20.0);
    view.draw(
        &session,
        0,
        0.0,
        vec![
            Event::PointerMoved(start),
            envelope_click(start, Modifiers::SHIFT, true),
        ],
    );
    view.draw(&session, 0, 0.0, vec![Event::PointerMoved(end)]);
    view.draw(
        &session,
        0,
        0.0,
        vec![envelope_click(end, Modifiers::SHIFT, false)],
    );
    assert!(view.draw(&session, 0, 0.0, vec![Event::Copy]).1.is_empty());
    assert!(!session.can_undo());

    let (output, _) = view.draw(&session, 1, 9.0, vec![]);
    let (output, _) = view.click(&session, 1, 9.0, &output, "Volume");
    let (output, _) = view.click(&session, 1, 9.0, &output, "Pan");
    let (output, _) = view.click(&session, 1, 9.0, &output, "Edit envelope");
    let (_, commands) = view.click(&session, 1, 9.0, &output, "Paste replacing");
    assert_eq!(commands.len(), 1);
    let target = session
        .clip_id(
            session.track_id(0).unwrap(),
            ndms_session::ClipKind::Audio,
            1,
        )
        .unwrap();
    let [
        Command::SetClipEnvelope {
            clip,
            lane: ndms_session::ClipEnvelopeLane::Pan,
            points,
        },
    ] = commands.as_slice()
    else {
        panic!("paste must write only the selected Pan envelope: {commands:?}");
    };
    assert_eq!(*clip, target);
    assert_eq!(points.len(), 6);
    assert!((points[2].beat - 1.0).abs() < 1e-10);
    assert!((points[2].value + 0.25).abs() < 1e-5);
    assert!((points[3].beat - 3.0).abs() < 1e-5);
    assert!((points[3].value - 0.25).abs() < 1e-5);
    assert_eq!(points[0].value, 0.0);
    assert_eq!(points[5].value, 0.0);
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"],
        initial
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][1]["panEnvelope"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(!session.can_undo());
}

#[test]
fn envelope_point_and_segment_drag_play_the_draft_and_restore_on_escape() {
    let temp = tempfile::tempdir().unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.25]; 96_000],
    }
    .write_wav_with_channels(&temp.path().join("synthetic.wav"), 2)
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type": 0, "audioClips": [{
        "sample": "synthetic.wav", "startBeat": 0, "lengthFrames": 96_000,
        "volumeEnvelope": [{"beat": 0.0, "value": 0.2}, {"beat": 4.0, "value": 0.8}]
    }]}]);
    std::fs::write(temp.path().join("project.json"), manifest.to_string()).unwrap();
    let session = ProjectSession::new(ProjectDocument::open(temp.path()).unwrap());
    let stamp = session.stamp();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
    control.play();
    let mut view = EnvelopeView::new();
    view.assets.waveforms.insert(
        "synthetic.wav".into(),
        view.assets.waveforms[SAMPLE].clone(),
    );
    let (output, _) = view.draw(&session, 0, 0.0, vec![]);
    let (output, _) = view.click(&session, 0, 0.0, &output, "Envelope");
    let line = envelope_path(&output);
    let start = line[0];
    let middle = start.lerp(*line.last().unwrap(), 0.5);
    let mut samples = [[0.0; 2]; 32];

    for from in [start, middle] {
        control.seek_beat(2.0);
        audio.process(&mut samples);
        let before = samples[0];
        assert!((before[0] - 0.25 * std::f32::consts::FRAC_1_SQRT_2 * 0.5).abs() < 1e-5);
        view.draw(
            &session,
            0,
            0.0,
            vec![Event::PointerMoved(from), button(from, true)],
        );
        let (_, edits) = view.draw(
            &session,
            0,
            0.0,
            vec![Event::PointerMoved(from - vec2(0.0, 20.0))],
        );
        assert!(edits.is_empty() && !session.can_undo());
        let (_, _, command) = view
            .editor
            .clip_envelope_preview(stamp)
            .expect("mouse drag reaches playback preview");
        let candidate = session
            .preview(stamp, std::slice::from_ref(command))
            .unwrap();
        let preview =
            ndms_engine::MidiPreview::prepare_clip_envelopes(candidate.document(), 48_000.0, 0, 0)
                .unwrap();
        control.preview_midi(graph, preview).unwrap();
        control.seek_beat(2.0);
        audio.process(&mut samples);
        assert!(
            samples[0][0] > before[0] + 0.005,
            "{before:?} → {:?}",
            samples[0]
        );

        let (_, edits) = view.draw(
            &session,
            0,
            0.0,
            vec![envelope_key(Key::Escape, Modifiers::NONE)],
        );
        assert!(edits.is_empty() && view.editor.clip_envelope_preview(stamp).is_none());
        control.cancel_midi_preview();
        control.seek_beat(2.0);
        audio.process(&mut samples);
        assert_eq!(samples[0], before);
        view.draw(&session, 0, 0.0, vec![button(from, false)]);
    }
    assert!(!session.can_undo());
}

#[test]
fn envelope_cleanup_previews_the_point_count_and_undo_restores_the_curve() {
    let initial = (0..=8)
        .map(|i| {
            json!({
                "beat": f64::from(i) * 0.5,
                "value": 0.2 + f64::from(i) * 0.075,
                "curve": 0.0
            })
        })
        .collect::<Vec<_>>();
    let mut session = session(json!({
        "sample": SAMPLE, "startBeat": 0, "lengthFrames": 96_000, "volumeEnvelope": initial
    }));
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 0.0, vec![]);
    let (output, _) = view.click(&session, 0, 0.0, &output, "Envelope");
    let (output, _) = view.click(&session, 0, 0.0, &output, "Edit envelope");
    let (output, _) = view.click(&session, 0, 0.0, &output, "Clean up");
    let amount = envelope_field(&output, "Simplify");
    let moved = amount + vec2(24.0, 0.0);
    view.draw(
        &session,
        0,
        0.0,
        vec![Event::PointerMoved(amount), button(amount, true)],
    );
    let (_, edits) = view.draw(&session, 0, 0.0, vec![Event::PointerMoved(moved)]);
    assert!(edits.is_empty());
    let (output, edits) = view.draw(&session, 0, 0.0, vec![button(moved, false)]);
    assert!(edits.is_empty() && !session.can_undo());
    assert!(output.shapes.iter().any(|shape| matches!(
        &shape.shape, Shape::Text(text) if text.galley.text() == "9 → 2 points"
    )));
    let (_, edits) = view.click(&session, 0, 0.0, &output, "Apply clean up");
    assert_eq!(edits.len(), 1);
    session.apply(session.stamp(), &edits).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"],
        json!([initial[0], initial[8]])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"],
        json!(initial)
    );
    assert!(!session.can_undo());
}

fn envelope_field(output: &FullOutput, label_name: &str) -> Pos2 {
    let labels = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Text(text) => Some((text.galley.text(), text.visual_bounding_rect())),
            _ => None,
        })
        .collect::<Vec<_>>();
    let label = labels
        .iter()
        .find(|(text, _)| *text == label_name)
        .unwrap()
        .1;
    labels
        .iter()
        .find(|(_, rect)| {
            rect.left() > label.right() && (rect.center().y - label.center().y).abs() < 3.0
        })
        .unwrap()
        .1
        .center()
}

#[test]
fn envelope_transform_amount_auditions_then_commits_once_and_cancels_when_stale() {
    let initial = json!([
        {"beat": 0.5, "value": 0.25},
        {"beat": 1.5, "value": 0.5},
        {"beat": 2.5, "value": 0.65}
    ]);
    let mut session = session(json!({
        "sample": SAMPLE, "startBeat": 0, "lengthFrames": 96_000, "volumeEnvelope": initial
    }));
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 0.0, vec![]);
    let (output, _) = view.click(&session, 0, 0.0, &output, "Envelope");
    let line = envelope_path(&output);
    let pointer = line[0].lerp(*line.last().unwrap(), 0.45) + vec2(0.0, 35.0);
    view.draw(
        &session,
        0,
        0.0,
        vec![
            Event::PointerMoved(pointer),
            button(pointer, true),
            button(pointer, false),
        ],
    );
    let (output, _) = view.draw(
        &session,
        0,
        0.0,
        vec![envelope_key(Key::A, Modifiers::COMMAND)],
    );
    let (output, _) = view.click(&session, 0, 0.0, &output, "Edit envelope");
    let (output, _) = view.click(&session, 0, 0.0, &output, "Transform");
    let field = envelope_field(&output, "Stretch time");
    let moved = field + vec2(20.0, 0.0);
    view.draw(
        &session,
        0,
        0.0,
        vec![Event::PointerMoved(field), button(field, true)],
    );
    assert!(
        view.draw(&session, 0, 0.0, vec![Event::PointerMoved(moved)])
            .1
            .is_empty()
    );
    let (_, _, pending) = view
        .editor
        .clip_envelope_preview(session.stamp())
        .expect("held transform auditions");
    let pending = pending.clone();
    let Command::SetClipEnvelope { clip, points, .. } = &pending else {
        panic!("expected envelope edit");
    };
    assert!(points[0].beat < 0.49 && points[2].beat > 2.51);
    assert_eq!(points[1].beat, 1.5);
    assert!((points[0].beat + points[2].beat - 3.0).abs() < 1e-10);
    assert!(!session.can_undo());
    let (_, edits) = view.draw(&session, 0, 0.0, vec![button(moved, false)]);
    assert_eq!(edits, std::slice::from_ref(&pending));
    assert!(view.editor.clip_envelope_preview(session.stamp()).is_none());
    session.apply(session.stamp(), &edits).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"],
        initial
    );

    let (output, _) = view.draw(&session, 0, 0.0, vec![]);
    view.click(&session, 0, 0.0, &output, "Edit envelope");
    view.draw(
        &session,
        0,
        0.0,
        vec![
            Event::PointerMoved(pointer),
            button(pointer, true),
            button(pointer, false),
        ],
    );
    let (output, _) = view.draw(
        &session,
        0,
        0.0,
        vec![envelope_key(Key::A, Modifiers::COMMAND)],
    );
    let (output, _) = view.click(&session, 0, 0.0, &output, "Edit envelope");
    let field = envelope_field(&output, "Stretch time");
    view.draw(
        &session,
        0,
        0.0,
        vec![Event::PointerMoved(field), button(field, true)],
    );
    view.draw(
        &session,
        0,
        0.0,
        vec![Event::PointerMoved(field + vec2(20.0, 0.0))],
    );
    assert!(view.editor.clip_envelope_preview(session.stamp()).is_some());
    session
        .apply(
            session.stamp(),
            &[Command::SetClipGain {
                clip: *clip,
                gain: 0.75,
            }],
        )
        .unwrap();
    assert!(
        view.draw(
            &session,
            0,
            0.0,
            vec![button(field + vec2(20.0, 0.0), false)]
        )
        .1
        .is_empty()
    );
    assert!(view.editor.clip_envelope_preview(session.stamp()).is_none());
    assert_eq!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"],
        initial
    );
}

#[test]
fn escape_during_envelope_amount_drag_preserves_the_time_selection() {
    let session = session(json!({
        "sample": SAMPLE, "startBeat": 0, "lengthFrames": 96_000,
        "volumeEnvelope": [{"beat": 0.0, "value": 0.25}, {"beat": 4.0, "value": 0.75}]
    }));
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 0.0, vec![]);
    let (output, _) = view.click(&session, 0, 0.0, &output, "Envelope");
    let path = envelope_path(&output);
    let start = path[0].lerp(*path.last().unwrap(), 0.25) + vec2(0.0, -20.0);
    let end = path[0].lerp(*path.last().unwrap(), 0.75) + vec2(0.0, -20.0);
    view.draw(
        &session,
        0,
        0.0,
        vec![
            Event::PointerMoved(start),
            envelope_click(start, Modifiers::SHIFT, true),
        ],
    );
    view.draw(&session, 0, 0.0, vec![Event::PointerMoved(end)]);
    view.draw(
        &session,
        0,
        0.0,
        vec![envelope_click(end, Modifiers::SHIFT, false)],
    );
    let (output, edits) = view.draw(&session, 0, 0.0, vec![Event::Copy]);
    assert!(edits.is_empty());
    assert!(
        view.editor
            .envelope_context(session.stamp())
            .unwrap()
            .can(EnvelopeCommand::ResetRange)
    );
    let (output, _) = view.click(&session, 0, 0.0, &output, "Edit envelope");
    let (output, _) = view.click(&session, 0, 0.0, &output, "Transform");
    let field = envelope_field(&output, "Tilt");
    let moved = field + vec2(20.0, 0.0);
    view.draw(
        &session,
        0,
        0.0,
        vec![Event::PointerMoved(field), button(field, true)],
    );
    assert!(
        view.draw(&session, 0, 0.0, vec![Event::PointerMoved(moved)])
            .1
            .is_empty()
    );
    assert!(view.editor.clip_envelope_preview(session.stamp()).is_some());
    assert!(
        view.draw(
            &session,
            0,
            0.0,
            vec![envelope_key(Key::Escape, Modifiers::NONE)]
        )
        .1
        .is_empty()
    );
    assert!(view.editor.clip_envelope_preview(session.stamp()).is_none());
    assert!(
        view.draw(&session, 0, 0.0, vec![button(moved, false)])
            .1
            .is_empty()
    );
    assert!(
        view.editor
            .envelope_context(session.stamp())
            .unwrap()
            .can(EnvelopeCommand::ResetRange)
    );
    assert!(!session.can_undo());
}

#[test]
fn envelope_reload_keeps_only_the_selected_occurrences_in_stable_order() {
    use ndms_session::{ClipEnvelopeLane, ClipEnvelopePoint as Point};
    let mut session = session(json!({
        "sample": SAMPLE, "startBeat": 0, "lengthFrames": 96_000,
        "volumeEnvelope":[
            {"beat":1., "value":0.2, "curve":0.25},
            {"beat":1., "value":0.2, "curve":0.25},
            {"beat":7., "value":0.4, "extra":"hidden"}
        ]
    }));
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 0.0, vec![]);
    let (output, _) = view.click(&session, 0, 0.0, &output, "Envelope");
    let line = envelope_path(&output);
    let at = line[0].lerp(*line.last().unwrap(), 0.5) - vec2(0.0, 20.0);
    view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(at), button(at, true), button(at, false)],
    );
    let (_, commands) = view.draw(
        &session,
        0,
        0.,
        vec![envelope_key(Key::A, Modifiers::COMMAND)],
    );
    assert!(commands.is_empty());
    let point = Point {
        beat: 1.,
        value: 0.2,
        curve: 0.25,
    };
    let new_curve = Point {
        curve: -0.5,
        ..point
    };
    let new_value = Point {
        value: 0.5,
        ..point
    };
    let hidden = Point {
        beat: 7.,
        value: 0.4,
        curve: 0.,
    };
    let clip = session
        .clip_id(
            session.track_id(0).unwrap(),
            ndms_session::ClipKind::Audio,
            0,
        )
        .unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetClipEnvelope {
                clip,
                lane: ClipEnvelopeLane::Volume,
                points: vec![point, new_curve, point, new_value, point, hidden],
            }],
        )
        .unwrap();
    let before = session.document().manifest().clone();
    let (_, commands) = view.draw(
        &session,
        0,
        0.,
        vec![envelope_key(Key::Delete, Modifiers::NONE)],
    );
    let [Command::SetClipEnvelope { points, .. }] = commands.as_slice() else {
        panic!("one envelope edit expected")
    };
    assert_eq!(points, &[new_curve, new_value, point, hidden]);
    let after = session.apply(session.stamp(), &commands).unwrap();
    let edited = session.document().manifest().clone();
    assert_eq!(
        edited["tracks"][0]["audioClips"][0]["volumeEnvelope"][3]["extra"],
        "hidden"
    );
    let undone = session.undo(after).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &edited);
}

#[test]
fn drawing_after_coincident_points_keeps_order_and_a_later_line_keeps_the_new_selection() {
    let mut session = session(json!({
        "sample":SAMPLE, "startBeat":0, "lengthFrames":96_000,
        "volumeEnvelope":[{"beat":1., "value":0.5}, {"beat":1., "value":0.5, "curve":0.3}]
    }));
    let mut view = EnvelopeView::new();
    view.editor.grid_settings.snap = true;
    let (output, _) = view.draw(&session, 0, 0., vec![]);
    let (output, _) = view.click(&session, 0, 0., &output, "Envelope");
    let (output, _) = view.click(&session, 0, 0., &output, "Draw");
    let line = envelope_path(&output);
    let from = line[0];
    let to = *line.last().unwrap();
    let point = from.lerp(to, 0.25) - vec2(0., 24.);
    view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(point), button(point, true)],
    );
    let (_, commands) = view.draw(&session, 0, 0., vec![button(point, false)]);
    let [Command::SetClipEnvelope { points, .. }] = commands.as_slice() else {
        panic!("draw inserts one point")
    };
    assert_eq!(points.len(), 3);
    assert!(points.iter().all(|p| p.beat == 1.));
    assert_eq!((points[0].curve, points[1].curve), (0., 0.3));
    assert!(points[2].value > 0.5);
    session.apply(session.stamp(), &commands).unwrap();

    let (output, _) = view.draw(&session, 0, 0., vec![]);
    view.click(&session, 0, 0., &output, "Line");
    let a = from.lerp(to, 0.5);
    let b = from.lerp(to, 0.75) + vec2(0., 16.);
    view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(a), button(a, true)],
    );
    let (_, commands) = view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(b), button(b, false)],
    );
    session.apply(session.stamp(), &commands).unwrap();
    let (_, commands) = view.draw(
        &session,
        0,
        0.,
        vec![envelope_key(Key::Delete, Modifiers::NONE)],
    );
    let [Command::SetClipEnvelope { points, .. }] = commands.as_slice() else {
        panic!("the drawn point remains selected")
    };
    // The line leaves a point at the old level before its start (EnvelopeLine.cs:29-34).
    assert_eq!(points.len(), 5);
    assert_eq!((points[0].curve, points[1].curve), (0., 0.3));
    assert!(points[2].beat > 1.);
}

fn wave_wheel(at: Pos2, delta: egui::Vec2, zoom: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(at),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta,
            modifiers: if zoom {
                Modifiers::CTRL
            } else {
                Modifiers::NONE
            },
        },
    ]
}

#[test]
fn zoomed_reversed_waveforms_anchor_scroll_trim_and_restore_the_sample_view() {
    for warp in [false, true] {
        let mut clip = json!({"sample":SAMPLE, "startBeat":4, "reversed":true,
            "lengthFrames":48000, "sourceOffsetFrames":24000});
        if warp {
            clip["warpEnabled"] = json!(1);
            clip["warpBeats"] = json!(4);
            clip["warpPlayStart"] = json!(1);
            clip["warpPlayEnd"] = json!(3);
            clip["warpMarkers"] =
                json!([{"beat":0,"src":24000},{"beat":2,"src":46000},{"beat":4,"src":72000}]);
        }
        let session = session(clip);
        let mut view = EnvelopeView::new();
        let (output, _) = view.draw(&session, 0, 4., vec![]);
        let rect = wave_rect(&output);
        let at = |x| rect.left_center().lerp(rect.right_center(), x);
        let has_line = |o: &FullOutput, color, x| {
            o.shapes.iter().any(|s| {
                matches!(&s.shape,Shape::LineSegment{points:[a,b],stroke}
                if a.x==b.x && stroke.color==color && (a.x-at(x).x).abs()<0.6)
            })
        };
        let (output, commands) =
            view.draw(&session, 0, 4., wave_wheel(at(0.25), vec2(0., 1.), true));
        assert!(commands.is_empty());
        // AudioClipEditorView.cs:875
        assert!(has_line(&output, role("TextStrong"), 0.25));
        assert!(has_line(&output, role("TextStrong"), 0.85));
        let (output, commands) =
            view.draw(&session, 0, 4., wave_wheel(at(0.4), vec2(-1., 0.), false));
        assert!(commands.is_empty());
        assert!(has_line(&output, role("TextStrong"), 0.13));
        if warp {
            let marks = warp_marks(&output, &[MUTED]);
            assert!(marks.iter().any(|mark| (mark.x - at(0.43).x).abs() < 0.6));
        }
        let (output, _) = view.click(&session, 0, 4., &output, "Envelope");
        assert!(has_line(&output, color(AMBER), 0.0));
        let (output, _) = view.click(&session, 0, 4., &output, "Sample");
        assert!(has_line(&output, role("TextStrong"), 0.13));
        let start = at(0.13);
        let end = at(0.43);
        view.draw(
            &session,
            0,
            4.,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        let (_, commands) = view.draw(&session, 0, 4., vec![Event::PointerMoved(end)]);
        assert!(commands.is_empty());
        let (_, commands) = view.draw(&session, 0, 4., vec![button(end, false)]);
        match &commands[..] {
            [Command::SetAudioClipWarpWindow { play_window, .. }] if warp => {
                assert!((play_window[1] - 2.).abs() < 1e-5)
            }
            [Command::SetAudioClipTrim { length_frames, .. }] if !warp => {
                assert_eq!(*length_frames, 24000)
            }
            _ => panic!("{commands:?}"),
        }
        assert_eq!(view.editor.take_seek(), None);
    }
}

#[test]
fn f0904_reversed_split_gain_matches_both_views_and_the_rendered_audio() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("samples")).unwrap();
    let mut frames = vec![[0.5, -0.5]; 96_000];
    frames[48_000..].fill([0.25, -0.25]);
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: frames.clone(),
    }
    .write_wav(&temp.path().join(SAMPLE))
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["bpm"] = json!(120);
    manifest["tracks"] = json!([{"type":0,"audioClips":[
        {"sample":SAMPLE,"startBeat":0,"lengthFrames":96000,"reversed":true}
    ]}]);
    std::fs::write(temp.path().join("project.json"), manifest.to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(temp.path()).unwrap());
    let track = session.track_id(0).unwrap();
    let at = |s: &ProjectSession, i| s.clip_id(track, ndms_session::ClipKind::Audio, i).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SplitAudioClipAtBeat {
                clip: at(&session, 0),
                beat: 2.,
                fade_at_cut: false,
            }],
        )
        .unwrap();
    let mut view = EnvelopeView::new();
    view.assets = assets(frames);
    let mut lane = Arrangement::default();
    lane.pixels_per_beat = 100.;
    let (out, _) = view.draw(&session, 1, 3., vec![]);
    let anchor = wave_rect(&out).center();
    view.draw(
        &session,
        1,
        3.,
        vec![Event::PointerMoved(anchor), Event::Zoom(4.)],
    );

    let mut measure = |session: &ProjectSession| {
        let song = Song::read(session, &view.assets);
        let ink = track_color(song.tracks[0].color).gamma_multiply(140. / 255.);
        let (arrangement, _) = frame(&view.ctx, vec![], |ui| {
            lane.show(
                ui,
                session,
                &song,
                &view.assets,
                (3., false),
                TrackMenu {
                    language: Language::English,
                    recent: &[],
                },
                &crate::mixer::CueOutput::Disabled,
            )
            .commands
        });
        let (editor, _) = view.draw(session, 1, 3., vec![]);
        // The inner vertices sit half a pixel inside the peak outline.
        let peaks = |output: &FullOutput| {
            output
                .shapes
                .iter()
                .filter_map(|s| {
                    let Shape::Mesh(mesh) = &s.shape else {
                        return None;
                    };
                    let mid = s.clip_rect.center().y;
                    let top = mesh
                        .vertices
                        .iter()
                        .filter(|v| v.color == ink && s.clip_rect.contains(v.pos))
                        .map(|v| v.pos.y)
                        .min_by(f32::total_cmp)?;
                    Some(mid - top + 0.5)
                })
                .collect::<Vec<_>>()
        };
        let lanes = peaks(&arrangement);
        let detail = peaks(&editor);
        assert_eq!(lanes.len(), 2);
        assert_eq!(detail.len(), 1);
        let pcm = ndms_engine::Renderer::prepare(session.document(), 48_000)
            .unwrap()
            .render(96_000, 128)
            .unwrap()
            .frames;
        [
            lanes[0],
            lanes[1],
            detail[0],
            pcm[24_000][0],
            pcm[72_000][0],
        ]
    };
    let before = measure(&session);
    assert!((before[1] / before[0] - 2.).abs() < 0.02, "{before:?}");
    assert!((before[4] / before[3] - 2.).abs() < 0.02, "{before:?}");
    session
        .apply(
            session.stamp(),
            &[Command::SetClipGain {
                clip: at(&session, 1),
                gain: 0.25,
            }],
        )
        .unwrap();
    let after = measure(&session);
    for (i, ratio) in [1., 0.25, 0.25, 1., 0.25].into_iter().enumerate() {
        assert!(
            (after[i] / before[i] - ratio).abs() < 0.02,
            "{before:?} -> {after:?}"
        );
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(measure(&session), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(measure(&session), after);
}

#[test]
fn sample_zoom_resolves_two_transients_inside_one_overview_bin_in_both_directions() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("samples")).unwrap();
    let mut frames = vec![[0.; 2]; 96_000];
    frames[48_001] = [0.9; 2];
    frames[48_009] = [0.8; 2];
    ndms_media::Audio {
        sample_rate: 48000,
        frames: frames.clone(),
    }
    .write_wav(&temp.path().join(SAMPLE))
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":0,"audioClips":[
        {"sample":SAMPLE,"lengthFrames":96000},
        {"sample":SAMPLE,"startBeat":4,"lengthFrames":96000,"warpEnabled":1,"warpBeats":4,"reversed":true,
        "warpMarkers":[{"src":0,"beat":0},{"src":48000,"beat":2},{"src":96000,"beat":4}]}
    ]}]);
    std::fs::write(temp.path().join("project.json"), manifest.to_string()).unwrap();
    let session = ProjectSession::new(ProjectDocument::open(temp.path()).unwrap());
    let mut view = EnvelopeView::new();
    view.assets = assets(frames);
    for index in [0, 1] {
        let (output, _) = view.draw(&session, index, 10., vec![]);
        let center = wave_rect(&output).center();
        let mut events = vec![Event::PointerMoved(center), Event::Zoom(4096.)];
        let start = std::time::Instant::now();
        loop {
            let (output, commands) = view.draw(&session, index, 10., std::mem::take(&mut events));
            assert!(commands.is_empty());
            let rect = wave_rect(&output);
            let mid = rect.center().y + WAVE_TOP * 0.5;
            let px = 8.; // Maximum zoom, in points per sample.
            let x =
                |sample: f32| rect.center().x + if index == 0 { px } else { -px } * (sample + 0.5);
            let has_peak = |frame| {
                output.shapes.iter().any(|s|matches!(&s.shape,Shape::Mesh(m) if m.vertices.iter().any(|v| (v.pos.x-x(frame)).abs()<0.75 && v.pos.y < mid - rect.height()*0.23)))
            };
            if has_peak(1.) && !has_peak(5.) && has_peak(9.) {
                // Seek on the second impulse. The cursor must cross its peak in
                // the same repaint, including in the reversed warp.
                let ruler = pos2(x(9.), rect.top() + 4.);
                let (seeking, edits) = view.draw(
                    &session,
                    index,
                    10.,
                    vec![Event::PointerMoved(ruler), button(ruler, true)],
                );
                assert!(edits.is_empty());
                let expected = if index == 0 {
                    2. + 9.5 / 24_000.
                } else {
                    6. - 9.5 / 24_000.
                };
                let beat = view.editor.take_seek().expect("ruler seek");
                assert!((beat - expected).abs() < 1e-6, "{beat} vs {expected}");
                assert!(seeking.shapes.iter().any(|shape| {
                    matches!(&shape.shape, Shape::LineSegment { points: [a,b], stroke }
                        if stroke.color == color(AMBER) && a.x == b.x && (a.x-ruler.x).abs() < 0.5
                        && a.y.min(b.y) <= rect.top()+1. && a.y.max(b.y) >= rect.bottom()-1.)
                }));
                let (_, edits) = view.draw(&session, index, beat, vec![button(ruler, false)]);
                assert!(edits.is_empty());
                assert!(!session.can_undo());
                break;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(5),
                "missing sample detail for clip {index}"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}
#[test]
fn loop_playhead_folds_back_to_material_and_split_uses_the_ruler_in_play_order() {
    for warp in [false, true] {
        for reverse in [false, true] {
            let mut clip = json!({"sample":SAMPLE,"startBeat":4,"lengthFrames":96000,"reversed":reverse,
                "loop":{"begin":0.5,"end":2.5,"offset":2.25,"duration":7.5},
                "volumeEnvelope":[{"beat":1.25,"value":0.4}]});
            if warp {
                clip["warpEnabled"] = json!(1);
                clip["warpBeats"] = json!(8);
                clip["warpPlayStart"] = json!(1.);
                clip["warpPlayEnd"] = json!(5.);
            }
            let session = session(clip);
            let mut view = EnvelopeView::new();
            let (output, _) = view.draw(&session, 0, 8.5, vec![]);
            let rect = wave_rect(&output);
            let at = |beat: f32| {
                rect.left_center().lerp(
                    rect.right_center(),
                    if warp {
                        (beat + if reverse { 3. } else { 1. }) / 8.
                    } else {
                        beat / 4.
                    },
                )
            };
            let line = |output: &FullOutput, at: Pos2| {
                output.shapes.iter().any(|s|matches!(&s.shape,Shape::LineSegment{points:[a,b],stroke} if a.x==b.x && stroke.color==color(AMBER) && (a.x-at.x).abs()<0.7 && (a.y-b.y).abs()>70.))
            };
            assert!(line(&output, at(1.25)));
            let ruler = pos2(at(2.).x, rect.top() + 4.);
            let (_, edits) = view.draw(
                &session,
                0,
                8.5,
                vec![Event::PointerMoved(ruler), button(ruler, true)],
            );
            assert!(edits.is_empty());
            assert_eq!(view.editor.take_seek(), Some(5.25));
            view.draw(&session, 0, 5.25, vec![button(ruler, false)]);
            let (output, _) = view.click(&session, 0, 5.25, &output, "Split");
            let cut = at(1.25);
            let (_, commands) = view.draw(
                &session,
                0,
                5.25,
                vec![
                    Event::PointerMoved(cut),
                    button(cut, true),
                    button(cut, false),
                ],
            );
            assert!(
                matches!(&commands[..],[Command::SplitAudioClipAtBeat{beat,..}] if (*beat-4.5).abs()<1e-5),
                "{commands:?}"
            );
            let (output, _) = view.click(&session, 0, 8.5, &output, "Envelope");
            let rect = wave_rect(&output);
            let x = rect.left() + rect.width() * 1.25 / 4.;
            assert!(line(&output, pos2(x, 0.)));
            assert!(output.shapes.iter().any(
                |s| matches!(&s.shape,Shape::Circle(c) if c.fill==themed(AMBER) && (c.center.x-x).abs()<0.6)
            ));
            let point = rect.left_center().lerp(rect.right_center(), 0.5);
            let (_, commands) = view.draw(
                &session,
                0,
                8.5,
                vec![Event::PointerMoved(point), button(point, true)],
            );
            assert!(
                matches!(&commands[..],[Command::SplitAudioClipAtBeat{beat,..}] if (*beat-5.25).abs()<1e-5),
                "{commands:?}"
            );
        }
    }
}

#[test]
fn zoomed_loop_marker_drag_only_commits_on_release_and_preserves_the_source_phase() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 48000,
        frames: vec![[0.2; 2]; 96000],
    }
    .write_wav(&root.path().join(SAMPLE))
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":0,"audioClips":[{
        "sample":SAMPLE,"startBeat":4,"lengthFrames":96000,"warpEnabled":1,"warpBeats":4,
        "warpPlayStart":0.5,"warpPlayEnd":3.5,"reversed":true,
        "warpMarkers":[{"src":0,"beat":0},{"src":54000,"beat":2},{"src":96000,"beat":4}],
        "loop":{"begin":0.25,"end":2.25,"duration":8,"offset":3.25}
    }]}]);
    std::fs::write(root.path().join("project.json"), manifest.to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(root.path()).unwrap());
    let before = session.document().manifest().clone();
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 8., vec![]);
    let rect = wave_rect(&output);
    let at = |x| rect.left_center().lerp(rect.right_center(), x);
    view.draw(
        &session,
        0,
        8.,
        vec![Event::PointerMoved(at(0.5)), Event::Zoom(2.)],
    );
    view.draw(&session, 0, 8., wave_wheel(at(0.5), vec2(0., -1.), false));
    let from = at(0.38);
    let to = at(0.63);
    for cancel in [true, false] {
        view.draw(
            &session,
            0,
            8.,
            vec![Event::PointerMoved(from), button(from, true)],
        );
        let (preview, commands) = view.draw(&session, 0, 8., vec![Event::PointerMoved(to)]);
        assert!(commands.is_empty());
        // AudioClipEditorView.cs:792 and 1904
        assert!(preview.shapes.iter().any(|s|matches!(&s.shape,Shape::LineSegment{points:[a,b],stroke} if a.x==b.x && stroke.color==role("AccentDim") && (a.x-to.x).abs()<0.5)));
        let mut events = vec![button(to, false)];
        if cancel {
            events.push(envelope_key(Key::Escape, Modifiers::NONE));
        }
        let (_, commands) = view.draw(&session, 0, 8., events);
        assert!(view.editor.take_seek().is_none());
        if cancel {
            assert!(commands.is_empty());
            assert!(!session.can_undo());
            continue;
        }
        assert_eq!(commands.len(), 1);
        session.apply(session.stamp(), &commands).unwrap();
        let after = session.document().manifest().clone();
        let clip = &after["tracks"][0]["audioClips"][0];
        assert_eq!(clip["loop"], before["tracks"][0]["audioClips"][0]["loop"]);
        assert!((clip["warpMarkers"][1]["beat"].as_f64().unwrap() - 1.5).abs() < 1e-5);
        assert_eq!(clip["warpMarkers"][1]["src"], 54000.);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn split_at_a_fractional_clip_start_uses_source_frames_or_the_local_warp_grid() {
    for warp in [false, true] {
        let mut clip = json!({"sample":SAMPLE, "startBeat":4.03, "reversed":true, "lengthFrames":96000,
            "loop":{"begin":0.25,"end":2.75,"offset":0.1,"duration":7.}});
        if warp {
            clip["warpEnabled"] = json!(1);
            clip["warpBeats"] = json!(4.);
            clip["warpPlayStart"] = json!(0.4);
            clip["warpPlayEnd"] = json!(3.75);
        }
        let session = session(clip);
        let mut view = EnvelopeView::new();
        view.editor.grid_settings.snap = true;
        let (output, _) = view.draw(&session, 0, 4.03, vec![]);
        let (output, _) = view.click(&session, 0, 4.03, &output, "Split");
        let rect = wave_rect(&output);
        let pointer = rect.left_center().lerp(rect.right_center(), 2.007 / 4.);
        let (_, commands) = view.draw(
            &session,
            0,
            4.03,
            vec![
                Event::PointerMoved(pointer),
                button(pointer, true),
                button(pointer, false),
            ],
        );
        let expected = 4.03 - 0.35 + if warp { 2. - 0.25 } else { 2.007 };
        assert!(
            matches!(&commands[..],[Command::SplitAudioClipAtBeat{beat,..}] if (*beat-expected).abs()<1e-5),
            "warp {warp}, expected {expected}, got {commands:?}"
        );
        assert!(!session.can_undo());
    }
}

#[test]
fn envelope_refits_after_reverse_until_the_user_zooms_manually() {
    let mut session = session(json!({"sample":SAMPLE,"startBeat":2., "lengthFrames":48000,
        "sourceOffsetFrames":12000, "volumeEnvelope":[{"beat":1.,"value":0.5}]}));
    let clip = session
        .clip_id(
            session.track_id(0).unwrap(),
            ndms_session::ClipKind::Audio,
            0,
        )
        .unwrap();
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 2., vec![]);
    let (output, _) = view.click(&session, 0, 2., &output, "Envelope");
    let rect = wave_rect(&output);
    let point_at = |output: &FullOutput, x: f32| {
        assert!(
            output.shapes.iter().any(
                |s| matches!(&s.shape, Shape::Circle(c) if c.fill==themed(AMBER) &&
            (c.center.x - rect.left() - x * rect.width()).abs() < 0.75)
            ),
            "point missing at {x}"
        );
    };
    point_at(&output, 0.5);
    session
        .apply(
            session.stamp(),
            &[Command::SetClipReversed {
                clip,
                reversed: true,
            }],
        )
        .unwrap();
    let (output, edits) = view.draw(&session, 0, 2., vec![]);
    assert!(edits.is_empty());
    point_at(&output, 0.5);
    view.draw(
        &session,
        0,
        2.,
        wave_wheel(
            rect.left_center().lerp(rect.right_center(), 0.25),
            vec2(0., 1.),
            true,
        ),
    );
    session.undo(session.stamp()).unwrap();
    let (_, edits) = view.draw(&session, 0, 2., vec![]);
    assert!(edits.is_empty());
    assert!((view.editor.audio_tools.view.zoom() - 2.4).abs() < 1e-6);
}

#[test]
fn shapes_command_targets_a_shift_drag_even_when_it_contains_no_points() {
    let mut session = session(json!({
        "sample": SAMPLE, "startBeat": 0, "lengthFrames": 96_000,
        "volumeEnvelope": [{"beat":0., "value":0.25}, {"beat":4., "value":0.75}]
    }));
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 0., vec![]);
    let (output, _) = view.click(&session, 0, 0., &output, "Envelope");
    let line = envelope_path(&output);
    let at = |t| line[0].lerp(*line.last().unwrap(), t) - vec2(0., 20.);
    let (start, end) = (at(0.25), at(0.75));
    for events in [
        vec![
            Event::PointerMoved(start),
            envelope_click(start, Modifiers::SHIFT, true),
        ],
        vec![Event::PointerMoved(end)],
        vec![envelope_click(end, Modifiers::SHIFT, false)],
    ] {
        assert!(view.draw(&session, 0, 0., events).1.is_empty());
    }
    let context = view.editor.envelope_context(session.stamp()).unwrap();
    assert!(context.can(EnvelopeCommand::ResetRange));
    view.editor
        .queue_envelope_command(context.target, EnvelopeCommand::InsertShape);
    assert!(view.draw(&session, 0, 0., vec![]).1.is_empty());
    let (output, _) = view.draw(&session, 0, 0., vec![]);
    assert!(output.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "Into range" && s.clip_rect.contains(t.visual_bounding_rect().center()))));
    assert!(!session.can_undo());
    let (_, commands) = view.click(&session, 0, 0., &output, "Insert shape");
    let [Command::SetClipEnvelope { points, .. }] = commands.as_slice() else {
        panic!("{commands:?}")
    };
    assert_eq!(points[0].value, 0.25);
    assert_eq!(points.last().unwrap().value, 0.75);
    for beat in [1., 3.] {
        assert!(
            points
                .iter()
                .any(|p| (p.beat - beat).abs() < 1e-5 && p.value == 0.2)
        );
    }
    session.apply(session.stamp(), &commands).unwrap();
    let inserted = session.document().manifest().clone();
    session.undo(session.stamp()).unwrap();
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &inserted);
}

/// `envelope.pasteBetween` has no key of its own (CommandCatalog.cs 151). The key that pastes
/// bounced audio passes an envelope (EnvelopeKeys.cs 20-25, MainWindow.Input.cs 247).
#[test]
fn f2043_an_envelope_leaves_the_key_for_bounced_audio_alone() {
    let session = session(json!({
        "sample": SAMPLE, "startBeat": 0, "lengthFrames": 96_000,
        "volumeEnvelope": [{"beat":0.0, "value":0.2}, {"beat":1.0, "value":0.35}]
    }));
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 0.0, vec![]);
    let (output, _) = view.click(&session, 0, 0.0, &output, "Envelope");
    let line = envelope_path(&output);
    let at = line[0].lerp(*line.last().unwrap(), 0.6) - vec2(0.0, 20.0);
    view.draw(
        &session,
        0,
        0.0,
        vec![envelope_click(at, Modifiers::NONE, true)],
    );
    view.draw(
        &session,
        0,
        0.0,
        vec![envelope_click(at, Modifiers::NONE, false)],
    );
    for key in [Key::A, Key::C] {
        view.draw(
            &session,
            0,
            0.0,
            vec![envelope_key(key, Modifiers::COMMAND)],
        );
    }
    let bounce = Modifiers::COMMAND | Modifiers::SHIFT;
    view.draw(&session, 0, 0.0, vec![envelope_key(Key::V, bounce)]);
    let left = |input: &egui::InputState| input.key_pressed(Key::V);
    assert!(view.ctx.input(left), "taken by the envelope");
}

#[test]
fn f2043_envelope_remapped_fine_motion_is_one_quarter_step_and_undoable() {
    let initial = json!([
        {"beat": 0.0, "value": 0.2, "curve": 0.35},
        {"beat": 1.0, "value": 0.35, "curve": -0.6},
        {"beat": 4.0, "value": 0.8, "curve": 0.0}
    ]);
    let mut session = session(json!({
        "sample": SAMPLE, "startBeat": 0, "lengthFrames": 96_000, "volumeEnvelope": initial
    }));
    let authored = |session: &ProjectSession| {
        session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"].clone()
    };
    let mut view = EnvelopeView::new();
    let (output, _) = view.draw(&session, 0, 0.0, vec![]);
    let (output, _) = view.click(&session, 0, 0.0, &output, "Envelope");
    let line = envelope_path(&output);
    let pointer = line[0].lerp(*line.last().unwrap(), 0.4) + vec2(0.0, 30.0);
    view.draw(
        &session,
        0,
        0.0,
        vec![
            Event::PointerMoved(pointer),
            button(pointer, true),
            button(pointer, false),
        ],
    );

    let chord = egui::KeyboardShortcut::new(Modifiers::NONE, Key::F7);
    let prefs = serde_json::from_value(json!({
        "shortcuts": {
            "envelope.moveUpFine": chord,
            // Nota EnvelopeKeys.cs 20: an envelope takes the edit keys as they are bound.
            "edit.selectAll": egui::KeyboardShortcut::new(Modifiers::NONE, Key::F3)
        }
    }))
    .unwrap();
    crate::settings::editor_keys::install(&view.ctx, &prefs);
    let mut keys = |key, mods| view.draw(&session, 0, 0.0, vec![envelope_key(key, mods)]).1;
    assert!(keys(Key::A, Modifiers::COMMAND).is_empty());
    assert!(
        keys(Key::F7, Modifiers::NONE).is_empty(),
        "selected by a fixed key"
    );
    assert!(keys(Key::F3, Modifiers::NONE).is_empty());
    assert!(keys(Key::ArrowUp, Modifiers::SHIFT).is_empty());
    let fine = keys(Key::F7, Modifiers::NONE);
    assert_eq!(fine.len(), 1);
    session.apply(session.stamp(), &fine).unwrap();
    assert!((authored(&session)[0]["value"].as_f64().unwrap() - 0.205).abs() < 1e-6);
    session.undo(session.stamp()).unwrap();
    assert_eq!(authored(&session), initial);
}

mod linked_edits;
mod split_channels;
