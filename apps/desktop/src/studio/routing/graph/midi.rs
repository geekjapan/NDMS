// SPDX-License-Identifier: AGPL-3.0-only
// Global MIDI inspector adapted from Nota ModularView.GlobalMidi.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::{Command, Language, ProjectSession, Strip, StudioInput, TrackId, Ui, egui, model};

pub(super) fn hint(language: Language) -> &'static str {
    match language {
        Language::English => "Drag to another instrument’s MIDI input. Press Esc to cancel.",
        Language::Japanese => "別の楽器の MIDI 入力へドラッグします。Esc でキャンセルできます。",
    }
}

pub(super) fn inspect(
    ui: &mut Ui,
    session: &ProjectSession,
    strips: &[Strip<'_>],
    track: TrackId,
    language: Language,
    input: &mut StudioInput,
) {
    let Some(target) = strips.iter().find(|strip| strip.id == track) else {
        return;
    };
    let Some(sources) = model::midi_sources(session, target) else {
        ui.label(match language {
            Language::English => "Missing source. Review MIDI sources in the mixer.",
            Language::Japanese => "送信元がありません。ミキサーで MIDI 送信元を確認してください。",
        });
        return;
    };
    if sources.is_empty() {
        ui.label(match language {
            Language::English => "Drag another track’s MIDI output here.",
            Language::Japanese => "別のトラックの MIDI 出力をここへドラッグします。",
        });
    }
    for (slot, &source) in sources.iter().enumerate() {
        let Some(from) = strips.iter().find(|strip| strip.id == source) else {
            continue;
        };
        ui.push_id(source, |ui| {
            ui.strong(format!("{} → {}", from.name, target.name));
            let caption = match language {
                Language::English => format!("MIDI source · {}", from.name),
                Language::Japanese => format!("MIDI 送信元 · {}", from.name),
            };
            ui.collapsing(caption, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(210.0)
                    .show(ui, |ui| {
                        for choice in strips.iter().filter(|other| {
                            other.data["type"] == 1
                                && other.id != track
                                && (other.id == source || !sources.contains(&other.id))
                        }) {
                            if ui
                                .selectable_label(choice.id == source, &choice.name)
                                .clicked()
                                && choice.id != source
                            {
                                let mut updated = sources.clone();
                                updated[slot] = choice.id;
                                input.commands.push(Command::SetTrackMidiSources {
                                    track,
                                    sources: updated,
                                });
                                ui.close();
                            }
                        }
                    });
            });
            let disconnect = match language {
                Language::English => format!("Disconnect {}", from.name),
                Language::Japanese => format!("{} を切断", from.name),
            };
            if ui.button(disconnect).clicked() {
                let mut updated = sources.clone();
                updated.remove(slot);
                input.commands.push(Command::SetTrackMidiSources {
                    track,
                    sources: updated,
                });
                ui.close();
            }
        });
    }
}
