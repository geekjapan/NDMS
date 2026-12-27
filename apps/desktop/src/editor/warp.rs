// SPDX-License-Identifier: AGPL-3.0-only
// Warp marker gestures follow Nota AudioClipEditorView.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::ops::Range;

use eframe::egui::{self, Key, Rect, Sense, Stroke, Ui, pos2, vec2};
use ndms_session::{
    ClipAdsr, ClipId, ClipWarp, ClipWarpMode, Command, Stamp, WarpMarker, audio_warp_editable,
};

use super::{SelectedClip, audio_view, edit_waveform_adsr, number, paint_audio_ruler};
use crate::edit_grid::{EditGrid, GridSettings, PhraseBars};
use crate::song::{ClipContent, Waveform, array};
use crate::theme::{AMBER, GRID, SUBTLE, WELL, WaveformStyle, color, secondary, track_color};
use serde_json::Value;

const MODE_LABELS: [&str; 6] = [
    "Beats",
    "Tones",
    "Texture",
    "Complex",
    "Complex Pro",
    "Re-Pitch",
];

pub(super) struct MarkerDrag {
    clip: ClipId,
    stamp: Stamp,
    index: usize,
}

pub(super) fn controls(
    ui: &mut Ui,
    target: SelectedClip<'_>,
    source: Range<f64>,
    out: &mut Vec<Command>,
) -> Option<ClipWarp> {
    let clip = target.id;
    let enabled = target.data["warpEnabled"].as_i64().unwrap_or(0) != 0;
    let editable = audio_warp_editable(target.data);
    let mapping = read_mapping(
        target.data,
        source,
        target.clip.end - target.clip.start,
        enabled,
    );
    let mode = ClipWarpMode::from_clip(target.data).ok();
    ui.horizontal_wrapped(|ui| {
        let mut warp = enabled;
        if ui
            .add_enabled(
                editable && mode.is_some() && (enabled || mapping.is_some()),
                egui::Checkbox::new(&mut warp, "Warp"),
            )
            .changed()
        {
            out.push(Command::SetAudioClipWarp {
                clip,
                warp: if warp { mapping.clone() } else { None },
            });
        }
        let mut selected = mode;
        ui.add_enabled_ui(editable, |ui| {
            let label = ui.label(secondary("Warp mode"));
            egui::ComboBox::from_id_salt("warp-mode")
                .selected_text(mode.map_or("Unknown mode", |mode| MODE_LABELS[mode as usize]))
                .show_ui(ui, |ui| {
                    for mode in ClipWarpMode::ALL {
                        ui.selectable_value(&mut selected, Some(mode), MODE_LABELS[mode as usize]);
                    }
                })
                .response
                .labelled_by(label.id);
        });
        if let Some(next) = selected.filter(|next| Some(*next) != mode) {
            out.push(Command::SetAudioClipWarpMode { clip, mode: next });
        }
    });
    if enabled { mapping } else { None }
}

pub(crate) fn read_mapping(
    data: &Value,
    source: Range<f64>,
    default_beats: f64,
    enabled: bool,
) -> Option<ClipWarp> {
    let mut markers = array(&data["warpMarkers"])
        .iter()
        .map(|point| {
            Some(WarpMarker {
                beat: point["beat"].as_f64()?,
                source_frame: point["src"].as_f64()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let mut beats = number(&data["warpBeats"], 0.0);
    if !enabled && markers.is_empty() && beats <= 0.0 {
        beats = default_beats;
    }
    if markers.len() < 2 {
        if !beats.is_finite() || beats <= 0.0 || source.is_empty() {
            return None;
        }
        markers = vec![
            WarpMarker {
                beat: 0.0,
                source_frame: source.start,
            },
            WarpMarker {
                beat: beats,
                source_frame: source.end,
            },
        ];
    } else {
        markers.sort_by(|a, b| a.source_frame.total_cmp(&b.source_frame));
        beats = markers.last()?.beat;
        if markers[0].beat < 0.0
            || markers[0].source_frame < 0.0
            || !markers.windows(2).all(|pair| {
                pair[0].beat < pair[1].beat && pair[0].source_frame < pair[1].source_frame
            })
        {
            return None;
        }
    }
    Some(ClipWarp { beats, markers })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Warp edits use the shared clip grid and retain the active marker gesture"
)]
pub(super) fn waveform(
    ui: &mut Ui,
    target: SelectedClip<'_>,
    wave: &Waveform,
    mut mapping: ClipWarp,
    position: f64,
    settings: &mut GridSettings,
    show_time: bool,
    drag: &mut Option<MarkerDrag>,
    adsr: (&mut Option<audio_view::AdsrDrag>, bool, Option<ClipAdsr>),
    out: &mut Vec<Command>,
) {
    settings.control(
        ui,
        f64::from(ui.available_width()) / mapping.beats,
        target
            .song
            .meter
            .at_beat(target.clip.start)
            .marker
            .beats_per_bar(),
        false,
    );
    let (rect, response) = ui.allocate_exact_size(
        vec2(
            ui.available_width(),
            ui.available_height().clamp(55.0, 250.0),
        ),
        Sense::click_and_drag(),
    );
    let response = response.on_hover_text("Drag a marker to change its beat. Double-click to add or remove a marker. Hold Alt to turn off snap.");
    let stamp = target.session.stamp();
    let editable = audio_warp_editable(target.data);
    let ClipContent::Audio { reverse, gain, .. } = target.clip.content else {
        return;
    };
    let total = mapping.beats;
    let mirror = |beat| if reverse { total - beat } else { beat };
    let screen_x = |played: f64| rect.left() + rect.width() * (played / total) as f32;
    let x = |content| screen_x(mirror(content));
    let [begin, end] = play_window(target.data, total);
    let played_start = if reverse { total - end } else { begin };
    let length = end - begin;
    let frame = audio_view::AdsrFrame {
        rect: Rect::from_min_max(
            pos2(
                screen_x(played_start).max(rect.left() + 5.0),
                rect.top() + super::TIME_HEADER + 5.0,
            ),
            pos2(
                screen_x(played_start + length).min(rect.right() - 5.0),
                rect.bottom() - 5.0,
            ),
        ),
        length,
    };
    let (adsr_drag, adsr_handles, value_preview) = adsr;
    let edit = edit_waveform_adsr(
        &response,
        adsr_drag,
        target,
        frame,
        (adsr_handles, value_preview),
        out,
    );
    let grid = EditGrid {
        meter: &target.song.meter,
        settings: *settings,
        zoom: f64::from(rect.width()) / mapping.beats,
    };
    let mut changed = false;
    let mut commit = false;
    if edit.owns_pointer || !editable || ui.input(|input| input.key_pressed(Key::Escape)) {
        *drag = None;
    } else {
        let at = |px: f32| {
            let played = f64::from((px - rect.left()) / rect.width()).clamp(0.0, 1.0) * total;
            if ui.input(|input| input.modifiers.alt) {
                mirror(played)
            } else {
                grid.snap(target.clip.start + mirror(played)) - target.clip.start
            }
        };
        let hit = |px: f32| {
            mapping.markers[1..mapping.markers.len() - 1]
                .iter()
                .enumerate()
                .map(|(i, mark)| (i + 1, (x(mark.beat) - px).abs()))
                .filter(|(_, distance)| *distance <= 7.0)
                .min_by(|(_, a), (_, b)| a.total_cmp(b))
                .map(|(index, _)| index)
        };
        if response.double_clicked()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            if let Some(index) = hit(pointer.x) {
                mapping.markers.remove(index);
                commit = true;
            } else {
                let beat = at(pointer.x);
                let index = mapping.markers.partition_point(|marker| marker.beat < beat);
                if index > 0 && index < mapping.markers.len() && beat < mapping.markers[index].beat
                {
                    let source_frame = source_at(&mapping.markers, beat);
                    mapping
                        .markers
                        .insert(index, WarpMarker { beat, source_frame });
                    commit = true;
                }
            }
        } else if response.drag_started()
            && let Some(index) = ui
                .input(|input| input.pointer.press_origin())
                .and_then(|pos| hit(pos.x))
        {
            *drag = Some(MarkerDrag {
                clip: target.id,
                stamp,
                index,
            });
        }
        if let Some(active) = drag
            .as_ref()
            .filter(|active| active.clip == target.id && active.stamp == stamp)
            && let Some(pointer) = response.interact_pointer_pos()
            && (response.dragged() || response.drag_stopped())
        {
            let lo = mapping.markers[active.index - 1].beat;
            let hi = mapping.markers[active.index + 1].beat;
            let gap = ((hi - lo) / 4.0).min(1e-3);
            let beat = at(pointer.x).clamp(lo + gap, hi - gap);
            let marker = &mut mapping.markers[active.index];
            changed = beat > lo && beat < hi && beat != marker.beat;
            if changed {
                marker.beat = beat;
                commit = response.drag_stopped();
            }
        }
        if !response.dragged() {
            *drag = None;
        }
    }

    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 4.0, WELL);
    let origin = target.clip.start;
    let first = origin - played_start;
    let lines = grid.lines(origin, origin + total, PhraseBars::Off);
    for beat in lines
        .subdivisions
        .into_iter()
        .chain(lines.bars.into_iter().map(|(_, beat)| beat))
    {
        painter.vline(x(beat - origin), rect.y_range(), Stroke::new(1.0, GRID));
    }

    let wave_area =
        Rect::from_min_max(pos2(rect.left(), rect.top() + super::TIME_HEADER), rect.max);
    let played_at = |x: f32| f64::from((x - rect.left()) / rect.width()) * total;
    audio_view::waveform(
        &painter,
        wave_area,
        wave,
        WaveformStyle::Smooth,
        track_color(target.track.color),
        |x| source_at(&mapping.markers, mirror(played_at(x))),
        |x| {
            let played = played_at(x) - played_start;
            let level = if (0.0..=length).contains(&played) {
                audio_view::gain_at(edit.preview, played, length)
            } else {
                1.0
            };
            gain as f32 * level
        },
    );
    frame.paint(&painter, &edit, adsr_handles, color(SUBTLE));
    paint_audio_ruler(
        &painter,
        rect,
        target.song,
        show_time,
        [first, first + total],
        |beat| screen_x(beat - first),
    );
    if (0.0..=length).contains(&(position - origin)) {
        painter.vline(
            screen_x(position - first),
            rect.y_range(),
            Stroke::new(1.0, SUBTLE),
        );
    }
    for (index, mark) in mapping.markers.iter().enumerate() {
        let color = if changed && drag.as_ref().is_some_and(|active| active.index == index) {
            SUBTLE
        } else {
            AMBER
        };
        painter.vline(x(mark.beat), rect.y_range(), Stroke::new(1.0, color));
    }
    if commit {
        out.push(Command::SetAudioClipWarp {
            clip: target.id,
            warp: Some(mapping),
        });
    }
}

pub(crate) fn play_window(clip: &Value, total: f64) -> [f64; 2] {
    let end = number(&clip["warpPlayEnd"], 0.0);
    if end <= 0.0 {
        return [0.0, total];
    }
    let minimum = total.min(1e-4);
    let begin = number(&clip["warpPlayStart"], 0.0).clamp(0.0, total - minimum);
    [begin, end.clamp((begin + minimum).min(total), total)]
}

pub(crate) fn source_at(markers: &[WarpMarker], beat: f64) -> f64 {
    let next = markers.partition_point(|marker| marker.beat <= beat);
    if next == 0 {
        return markers[0].source_frame;
    }
    let a = markers[next - 1];
    let Some(b) = markers.get(next) else {
        return a.source_frame;
    };
    let progress = (beat - a.beat) / (b.beat - a.beat);
    a.source_frame + progress * (b.source_frame - a.source_frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, pos2};
    use ndms_project::ProjectDocument;
    use ndms_session::{ClipKind, ProjectSession};
    use serde_json::json;

    use crate::arrangement::Selection;
    use crate::editor::Editor;
    use crate::song::{Assets, Song};

    #[test]
    fn moving_markers_keeps_source_frames_and_each_selected_warp_mode() {
        const SAMPLE: &str = "samples/pulse.wav";
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("warp.nota");
        std::fs::create_dir_all(bundle.join("samples")).unwrap();
        let mut frames = vec![[0.0; 2]; 48_000];
        for (i, frame) in frames[22_000..26_000].iter_mut().enumerate() {
            frame[0] = 0.25 * (i as f32 * std::f32::consts::TAU / 96.0).sin();
        }
        frames[24_000][0] = 0.75;
        let input = ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        };
        input.write_wav(&bundle.join(SAMPLE)).unwrap();
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type":0,"pan":-1,"audioClips":[{
            "sample":SAMPLE,"startBeat":0,"lengthFrames":48000,"warpEnabled":1,"warpMode":0,
            "warpBeats":2,"warpPlayStart":0.125,"warpPlayEnd":1.875,
            "warpMarkers":[{"src":0,"beat":0},{"src":24000,"beat":1},{"src":48000,"beat":2}]
        }]}]);
        std::fs::write(
            bundle.join("project.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install(&ctx);
        let mut assets = Assets::empty(false);
        assets.waveforms.insert(
            SAMPLE.into(),
            Ok(std::sync::Arc::new(Waveform::from_audio(input))),
        );
        let mut editor = Editor::default();
        let mut frame = |session: &ProjectSession, events| {
            let song = Song::read(session, &assets);
            let mut edits = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(760.0, 360.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        edits = editor.show(
                            ui,
                            session,
                            &song,
                            &assets,
                            Some(Selection {
                                track,
                                clip: Some(0),
                            }),
                            0.0,
                        );
                    });
                },
            );
            (output, edits)
        };
        let center = |node: &egui::accesskit::Node| {
            let bounds = node.bounds().unwrap();
            pos2(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            )
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        let render = |document: &ProjectDocument| {
            ndms_engine::Renderer::prepare(document, 48_000)
                .unwrap()
                .render(48_000, 256)
                .unwrap()
                .frames
        };
        let (screen, _) = frame(&session, vec![]);
        let warp = screen
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| {
                node.label() == Some("Warp") && node.supports_action(egui::accesskit::Action::Click)
            })
            .expect("Warp section")
            .0;
        let (_, edits) = frame(
            &session,
            vec![Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target: warp,
                    data: None,
                },
            )],
        );
        assert!(edits.is_empty());
        for (code, mode) in ClipWarpMode::ALL.into_iter().enumerate() {
            let name = MODE_LABELS[code];
            if code != 0 {
                let (screen, _) = frame(&session, vec![]);
                let tree = screen.platform_output.accesskit_update.unwrap();
                let label = tree
                    .nodes
                    .iter()
                    .find(|(_, node)| {
                        node.role() == egui::accesskit::Role::Label
                            && node.value() == Some("Warp mode")
                    })
                    .unwrap()
                    .0;
                let chooser = tree
                    .nodes
                    .iter()
                    .find(|(_, node)| node.labelled_by().contains(&label))
                    .map(|(_, node)| center(node))
                    .unwrap();
                let _ = frame(
                    &session,
                    vec![Event::PointerMoved(chooser), button(chooser, true)],
                );
                let (_, edits) = frame(&session, vec![button(chooser, false)]);
                assert!(edits.is_empty());
                let (screen, _) = frame(&session, vec![]);
                let tree = screen.platform_output.accesskit_update.unwrap();
                let item = tree
                    .nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(name))
                    .map(|(_, node)| center(node))
                    .unwrap_or_else(|| panic!("warp mode menu did not show {name}"));
                let _ = frame(
                    &session,
                    vec![Event::PointerMoved(item), button(item, true)],
                );
                let (_, edits) = frame(&session, vec![button(item, false)]);
                assert_eq!(edits, [Command::SetAudioClipWarpMode { clip, mode }]);
                session.apply(session.stamp(), &edits).unwrap();
            }
            let (screen, _) = frame(&session, vec![]);
            let mut lines = screen.shapes.iter().filter_map(|shape| match shape.shape {
                Shape::LineSegment {
                    points: [a, b],
                    stroke,
                } if stroke.color == AMBER && a.x == b.x => Some(a.lerp(b, 0.5)),
                _ => None,
            });
            let (left, middle, right) = (
                lines.next().unwrap(),
                lines.next().unwrap(),
                lines.next().unwrap(),
            );
            let destination = left.lerp(right, if code % 2 == 0 { 0.375 } else { 0.75 });
            let before = session.stamp();
            let (_, edits) = frame(
                &session,
                vec![Event::PointerMoved(middle), button(middle, true)],
            );
            assert!(edits.is_empty());
            let (_, edits) = frame(&session, vec![Event::PointerMoved(destination)]);
            assert!(edits.is_empty());
            let (_, edits) = frame(&session, vec![button(destination, false)]);
            let [
                Command::SetAudioClipWarp {
                    clip: edited,
                    warp: Some(mapping),
                },
            ] = edits.as_slice()
            else {
                panic!("expected one committed marker edit: {edits:?}");
            };
            let expected = if code % 2 == 0 { 0.75 } else { 1.5 };
            assert_eq!(*edited, clip);
            assert_eq!(
                mapping.markers[1],
                WarpMarker {
                    beat: expected,
                    source_frame: 24_000.0
                }
            );
            session.apply(before, &edits).unwrap();
            let data = session.document().manifest()["tracks"][0]["audioClips"][0].clone();
            assert_eq!(data["warpMode"], code);
            assert_eq!(data["warpPlayStart"], 0.125);
            assert_eq!(data["warpPlayEnd"], 1.875);
            assert_eq!(data["warpMarkers"][1]["beat"], expected);
            let pcm = render(session.document());
            assert!(pcm[..42_000].iter().any(|frame| frame[0] != 0.0));
            assert!(pcm[42_000..].iter().all(|frame| *frame == [0.0; 2]));
            if mode == ClipWarpMode::RePitch {
                assert_eq!(pcm[33_000], [0.75, 0.0]);
            }
            session.undo(session.stamp()).unwrap();
            let previous = &session.document().manifest()["tracks"][0]["audioClips"][0];
            assert_eq!(previous["warpMode"], code);
            assert_ne!(previous["warpMarkers"][1]["beat"], expected);
            session.redo(session.stamp()).unwrap();
        }

        let pcm = render(session.document());
        let destination = temp.path().join("saved.nota");
        ndms_storage::save_as(session.document(), &destination).unwrap();
        let saved = ProjectDocument::open(&destination).unwrap();
        assert_eq!(render(&saved), pcm);
    }
}
