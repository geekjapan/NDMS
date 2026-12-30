// SPDX-License-Identifier: AGPL-3.0-only
// Audio envelope choices and resets follow Nota EnvelopeMenus.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::settings::loc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Points(Lane),
    Adsr,
}

const AUDIO: &[Kind] = &[
    Kind::Points(Lane::Volume),
    Kind::Points(Lane::Pan),
    Kind::Adsr,
];
const MIDI: &[Kind] = &[Kind::Points(Lane::Velocity), Kind::Points(Lane::Volume)];

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Points(lane) => lane_label(lane),
            Self::Adsr => "ADSR",
        }
    }

    fn active(self, data: &Value) -> bool {
        match self {
            Self::Points(lane) => !array(&data[lane.field()]).is_empty(),
            Self::Adsr => audio_view::read_adsr(data) != ClipAdsr::default(),
        }
    }

    fn reset(self, clip: ClipId) -> Command {
        match self {
            Self::Points(lane) => command(clip, lane, Vec::new()),
            Self::Adsr => Command::SetAudioClipAdsr {
                clip,
                adsr: ClipAdsr::default(),
            },
        }
    }
}

impl AudioTools {
    fn kinds(&self) -> &'static [Kind] {
        if self.roll.is_some() { MIDI } else { AUDIO }
    }

    pub(super) fn lane(&self) -> Option<Lane> {
        match self.kind? {
            Kind::Points(lane) => Some(lane),
            Kind::Adsr => None,
        }
    }

    /// Back to the clip's notes or sample.
    pub(in crate::editor) fn close(&mut self, panel: &mut side_panel::Panel) {
        if self.kind.take().is_some() {
            self.clear_target();
            panel.lead(None);
        }
    }

    pub(in crate::editor) fn adsr(&self) -> bool {
        self.kind == Some(Kind::Adsr)
    }

    pub(super) fn reset(&mut self, target: SelectedClip<'_>, kind: Option<Kind>) -> Vec<Command> {
        self.clear_target();
        self.kinds()
            .iter()
            .filter(|k| kind.is_none_or(|wanted| **k == wanted) && k.active(target.data))
            .map(|k| k.reset(target.id))
            .collect()
    }

    pub(super) fn picker(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        panel: &mut side_panel::Panel,
        out: &mut Vec<Command>,
    ) {
        let prior = self.kind;
        let kinds = self.kinds();
        let [material, envelope] = if self.roll.is_some() {
            ["Notes", "Envelopes"]
        } else {
            ["Sample", "Envelope"]
        };
        if panel.adsr_selected() {
            self.kind = Some(Kind::Adsr);
        }
        let shown = ui.selectable_label(self.kind.is_none(), loc(material));
        if self.roll.is_some() {
            // The side panel has a section of the same name.
            shown.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    true,
                    self.kind.is_none(),
                    "Edit notes",
                )
            });
        }
        if shown.clicked() {
            self.kind = None;
        }
        if ui
            .selectable_label(self.kind.is_some(), loc(envelope))
            .clicked()
        {
            self.kind = Some(self.last_kind.unwrap_or(kinds[0]));
        }
        if let Some(kind) = &mut self.kind {
            egui::ComboBox::from_id_salt("clip-envelope-kind")
                .selected_text(kind.label())
                .show_ui(ui, |ui| {
                    for &choice in kinds {
                        ui.horizontal(|ui| {
                            ui.selectable_value(kind, choice, choice.label());
                            let detail = match choice {
                                Kind::Points(lane) => {
                                    array(&target.data[lane.field()]).len().to_string()
                                }
                                Kind::Adsr if choice.active(target.data) => "On".into(),
                                Kind::Adsr => "Off".into(),
                            };
                            ui.weak(detail);
                        });
                    }
                });
            self.last_kind = Some(*kind);
            ui.menu_button(loc("Reset"), |ui| {
                for &choice in kinds {
                    if ui
                        .add_enabled(
                            choice.active(target.data),
                            egui::Button::new(format!("Reset {}", choice.label())),
                        )
                        .clicked()
                    {
                        out.extend(self.reset(target, Some(choice)));
                        ui.close();
                    }
                }
                ui.separator();
                if ui
                    .add_enabled(
                        kinds.iter().any(|k| k.active(target.data)),
                        egui::Button::new(loc("Reset all envelopes")),
                    )
                    .clicked()
                {
                    out.extend(self.reset(target, None));
                    ui.close();
                }
            });
        }
        if prior != self.kind {
            self.clear_target();
            if self.roll.is_some() && panel.picked == Section::Generate {
                panel.pick(Section::Notes);
            }
            panel.lead(self.kind.map(|kind| match kind {
                Kind::Points(_) => Section::EnvelopePoints,
                Kind::Adsr => Section::Adsr,
            }));
        }
    }
}
