// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::arrangement::{Arrangement, Selection, add_track::TrackMenu};
use crate::settings::Language;
use crate::song::Waveform;
use eframe::egui::{Event, FullOutput, Modifiers, PointerButton, RawInput, Shape};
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
                    if mesh.vertices.iter().all(|v| {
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
