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
    let Some(sources) = model::midi_slots(session, target) else {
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
    let missing = sources.iter().filter(|source| source.is_none()).count();
    if missing > 1 {
        let caption = match language {
            Language::English => format!("Disconnect {missing} missing MIDI sources"),
            Language::Japanese => format!("不明な MIDI 送信元 {missing} 件を切断"),
        };
        if ui.button(caption).clicked() {
            input.commands.push(Command::SetTrackMidiSources {
                track,
                sources: sources.into_iter().flatten().collect(),
            });
            ui.close();
        }
        return;
    }
    for (slot, &source) in sources.iter().enumerate() {
        // Resolve the broken slot first. All remaining IDs can then be saved intact.
        if missing != 0 && source.is_some() {
            continue;
        }
        let name = strips
            .iter()
            .find(|strip| Some(strip.id) == source)
            .map(|strip| strip.name.as_str())
            .unwrap_or(match language {
                Language::English => "Missing MIDI source",
                Language::Japanese => "不明な MIDI 送信元",
            });
        ui.push_id(slot, |ui| {
            ui.strong(format!("{name} → {}", target.name));
            let caption = match language {
                Language::English => format!("MIDI source · {name}"),
                Language::Japanese => format!("MIDI 送信元 · {name}"),
            };
            ui.collapsing(caption, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(210.0)
                    .show(ui, |ui| {
                        for choice in strips.iter().filter(|other| {
                            other.data["type"] == 1
                                && other.id != track
                                && (Some(other.id) == source || !sources.contains(&Some(other.id)))
                        }) {
                            if ui
                                .selectable_label(Some(choice.id) == source, &choice.name)
                                .clicked()
                                && Some(choice.id) != source
                            {
                                let mut updated = sources.clone();
                                updated[slot] = Some(choice.id);
                                input.commands.push(Command::SetTrackMidiSources {
                                    track,
                                    sources: updated.into_iter().flatten().collect(),
                                });
                                ui.close();
                            }
                        }
                    });
            });
            let disconnect = match language {
                Language::English => format!("Disconnect {name}"),
                Language::Japanese => format!("{name} を切断"),
            };
            if ui.button(disconnect).clicked() {
                let mut updated = sources.clone();
                updated.remove(slot);
                input.commands.push(Command::SetTrackMidiSources {
                    track,
                    sources: updated.into_iter().flatten().collect(),
                });
                ui.close();
            }
        });
    }
}
