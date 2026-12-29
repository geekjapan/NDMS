// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota SessionView.Inspector.cs and SessionView.Grid.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Align2, Ui};
use ndms_session::{Command, SessionLandingRule, SessionTakeLength};
use serde_json::Value;

use super::slot_length::Meter;
use super::{GridControls, SessionGrid, TrackColumn};
use crate::settings::Language;
use crate::song::array;
use crate::studio::{authoring::Target, index};
use crate::theme::menu::{self, Glyph};
use crate::theme::{self, MUTED, color};

const TAKE_BARS: [u8; 6] = [1, 2, 3, 4, 8, 16];
/// The rule follows the Session's launch quantization.
const GLOBAL_QUANT: f64 = -1.;

/// What an empty slot prepares for the next take recorded into it.
pub(in crate::studio) struct NextTake {
    pub(in crate::studio) length: SessionTakeLength,
    pub(in crate::studio) landing: SessionLandingRule,
}

impl NextTake {
    pub(in crate::studio) fn read(track: &Value, scene: usize) -> Self {
        let row = |field: &str| {
            array(&track[field])
                .iter()
                .find(|row| index(&row["scene"]).unwrap_or(0) == scene)
                .unwrap_or(&Value::Null)
        };
        let length = row("sessionTakeLengths");
        let part = |field: &str| length[field].as_u64().unwrap_or(0).min(255) as u8;
        let landing = row("sessionLandingRules");
        let quant_beats = landing["quantBeats"].as_f64().unwrap_or(GLOBAL_QUANT);
        Self {
            length: match length["mode"].as_u64() {
                Some(1) => SessionTakeLength::Open,
                Some(2) => SessionTakeLength::Fixed {
                    bars: part("bars"),
                    beats: part("beats"),
                },
                _ => SessionTakeLength::Global,
            },
            landing: match landing["action"].as_u64() {
                Some(1) => SessionLandingRule::NextScene { quant_beats },
                Some(2) => SessionLandingRule::Scene {
                    target: index(&landing["targetScene"]).unwrap_or(0),
                    quant_beats,
                },
                _ => SessionLandingRule::Off,
            },
        }
    }
}

fn bars_text(meter: Meter, beats: f64, language: Language) -> String {
    let bar = f64::from(meter.0);
    let (bars, rest) = ((beats / bar).floor(), beats % bar);
    let mut parts = Vec::new();
    for (count, one, many, unit) in [(bars, "bar", "bars", "小節"), (rest, "beat", "beats", "拍")]
    {
        if count > 0. {
            parts.push(match language {
                Language::Japanese => format!("{count} {unit}"),
                Language::English if count == 1. => format!("1 {one}"),
                Language::English => format!("{count} {many}"),
            });
        }
    }
    parts.join(" ")
}

fn open_ended(language: Language) -> &'static str {
    match language {
        Language::English => "Open",
        Language::Japanese => "停止まで",
    }
}

fn length_text(
    grid: &SessionGrid,
    meter: Meter,
    length: SessionTakeLength,
    language: Language,
) -> String {
    match length {
        SessionTakeLength::Global => {
            let fixed = match grid.record_length {
                beats if beats > 0. => bars_text(meter, beats, language),
                _ => open_ended(language).to_owned(),
            };
            format!("{} ({fixed})", language.text("Global"))
        }
        SessionTakeLength::Open => open_ended(language).to_owned(),
        SessionTakeLength::Fixed { bars, beats } => bars_text(
            meter,
            f64::from(bars) * f64::from(meter.0) + f64::from(beats),
            language,
        ),
    }
}

fn scene_name(grid: &SessionGrid, scene: usize, language: Language) -> String {
    grid.scenes.get(&scene).map_or_else(
        || format!("{} {}", language.text("Scene"), scene + 1),
        |scene| scene.name.clone(),
    )
}

/// The slot's own take length and landing, in the corners of its empty cell.
pub(super) fn paint(
    ui: &Ui,
    grid: &SessionGrid,
    meter: Meter,
    track: &TrackColumn,
    scene: usize,
    rect: egui::Rect,
    language: Language,
) {
    let Some(take) = track.next_takes.get(&scene) else {
        return;
    };
    let rect = rect.shrink2(egui::vec2(6., 2.));
    let write = |corner: egui::Pos2, align, text: String| {
        ui.painter().with_clip_rect(rect).text(
            corner,
            align,
            text,
            theme::numeric(9.),
            color(MUTED),
        );
    };
    if take.length != SessionTakeLength::Global {
        let text = length_text(grid, meter, take.length, language);
        write(rect.right_top(), Align2::RIGHT_TOP, text);
    }
    let target = match take.landing {
        SessionLandingRule::Off => return,
        SessionLandingRule::NextScene { .. } => language.text("Next scene").to_owned(),
        SessionLandingRule::Scene { target, .. } => scene_name(grid, target, language),
    };
    write(
        rect.left_bottom(),
        Align2::LEFT_BOTTOM,
        format!("→ {target}"),
    );
}

impl GridControls<'_> {
    pub(super) fn next_take_menu(
        &mut self,
        ui: &mut Ui,
        grid: &SessionGrid,
        column: &TrackColumn,
        scene: usize,
    ) {
        let track = column.id;
        let language = self.track_menu.language;
        let meter = grid.slot_meter(self.launch);
        let default = NextTake::read(&Value::Null, scene);
        let take = column.next_takes.get(&scene).unwrap_or(&default);

        let mut length = None;
        let current = length_text(grid, meter, take.length, language);
        let title = language.text("Take length");
        menu::value_submenu(ui, Glyph::Cycle, title, &current, |ui| {
            let fixed = TAKE_BARS.map(|bars| SessionTakeLength::Fixed { bars, beats: 0 });
            for choice in [SessionTakeLength::Global, SessionTakeLength::Open]
                .into_iter()
                .chain(fixed)
            {
                let label = length_text(grid, meter, choice, language);
                if menu::choice(ui, &label, choice == take.length) {
                    length = Some(choice);
                }
            }
        });
        if let Some(length) = length {
            self.pick(Target::Slot { track, scene });
            self.input.commands.push(Command::SetSessionSlotTakeLength {
                track,
                scene,
                length,
            });
        }

        let launch = |target| match language {
            Language::English => format!("Launch {}", scene_name(grid, target, language)),
            Language::Japanese => format!("{}を起動", scene_name(grid, target, language)),
        };
        let off = language.text("Off");
        let next = language.text("Launch the next scene");
        let (current, chosen, quant_beats) = match take.landing {
            SessionLandingRule::Off => (off.to_owned(), 0, GLOBAL_QUANT),
            SessionLandingRule::NextScene { quant_beats } => (next.to_owned(), 1, quant_beats),
            SessionLandingRule::Scene {
                target,
                quant_beats,
            } => (launch(target), target + 2, quant_beats),
        };
        let mut picked = None;
        let title = language.text("When the take lands");
        menu::value_submenu(ui, Glyph::Follow, title, &current, |ui| {
            let height = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical().max_height(320.).show_rows(
                ui,
                height,
                grid.scene_count + 2,
                |ui, rows| {
                    for row in rows {
                        let label = match row {
                            0 => off.to_owned(),
                            1 => next.to_owned(),
                            row => launch(row - 2),
                        };
                        if menu::choice(ui, &label, row == chosen) {
                            picked = Some(row);
                        }
                    }
                },
            );
        });
        if let Some(row) = picked {
            self.pick(Target::Slot { track, scene });
            self.input
                .commands
                .push(Command::SetSessionSlotLandingRule {
                    track,
                    scene,
                    rule: match row {
                        0 => SessionLandingRule::Off,
                        1 => SessionLandingRule::NextScene { quant_beats },
                        row => SessionLandingRule::Scene {
                            target: row - 2,
                            quant_beats,
                        },
                    },
                });
        }
    }
}
