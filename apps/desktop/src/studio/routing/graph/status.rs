// SPDX-License-Identifier: AGPL-3.0-only
// Patch hints and refusals adapted from Nota ModularView.GlobalMidi.cs and
// ModularView.GlobalRouting.cs. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::ProjectSession;

use super::{
    Graph, Jack, Language, NodeId, Port, Rect, Sense, Strip, Stroke, Ui, Vec2, egui, model, theme,
};

pub(super) fn hint(jack: Jack, language: Language) -> &'static str {
    use Language::{English, Japanese};
    match (jack, language) {
        (Jack::Midi, English) => "Drag to another instrument’s MIDI input. Press Esc to cancel.",
        (Jack::Midi, Japanese) => {
            "別の楽器の MIDI 入力へドラッグします。Esc でキャンセルできます。"
        }
        (Jack::Cv, English) => "Drag to a CV input. Press Esc to cancel.",
        (Jack::Cv, Japanese) => "CV 入力へドラッグします。Esc でキャンセルできます。",
        (Jack::Sidechain, English) => {
            "Drag to the sidechain input of a device on another track. Press Esc to cancel."
        }
        (Jack::Sidechain, Japanese) => {
            "別のトラックにあるデバイスのサイドチェイン入力へドラッグします。Esc でキャンセルできます。"
        }
        (Jack::Send, English) => "Drag to a return track’s audio input. Press Esc to cancel.",
        (Jack::Send, Japanese) => {
            "リターントラックのオーディオ入力へドラッグします。Esc でキャンセルできます。"
        }
        (_, English) => "Drag to another track’s audio input or to Master. Press Esc to cancel.",
        (_, Japanese) => {
            "別のトラックのオーディオ入力か Master へドラッグします。Esc でキャンセルできます。"
        }
    }
}

/// Why a released cable made no route.
#[derive(Clone, Copy)]
pub(super) enum Refusal {
    Cancelled,
    Loop,
    Main,
    Send,
    Sidechain,
    Midi,
    MissingMidi,
    Cv,
    ModulatorInput,
}

impl Refusal {
    /// The reason for a cable that `Graph::command` or the CV editor did not accept.
    /// A cable that is already there needs none.
    pub(super) fn of(
        graph: &Graph,
        session: &ProjectSession,
        strips: &[Strip<'_>],
        from: Port,
        to: Port,
    ) -> Option<Self> {
        if graph
            .wires
            .iter()
            .any(|wire| wire.from == from && wire.to == to)
        {
            return None;
        }
        let owner = |id| graph.nodes.iter().find(|node| node.id == id)?.owner;
        let target = owner(to.0);
        let same_track = target.is_some() && owner(from.0) == target;
        let audio_input = to.1 == Jack::Audio && matches!(to.0, NodeId::Input(_));
        Some(match from.1 {
            Jack::Main if audio_input && same_track => Self::Loop,
            Jack::Main => Self::Main,
            Jack::Send if audio_input && same_track && model::is_return(strips, target) => {
                Self::Loop
            }
            Jack::Send => Self::Send,
            Jack::Sidechain => Self::Sidechain,
            Jack::Midi
                if to.1 == Jack::Midi
                    && !same_track
                    && target.is_some_and(|track| Graph::is_instrument(session, to.0, track)) =>
            {
                Self::MissingMidi
            }
            Jack::Midi => Self::Midi,
            _ if matches!(to.1, Jack::CvA | Jack::CvB) => Self::ModulatorInput,
            _ => Self::Cv,
        })
    }

    fn text(self, language: Language) -> &'static str {
        use Language::{English, Japanese};
        match (self, language) {
            (Self::Cancelled, English) => "Connection cancelled.",
            (Self::Cancelled, Japanese) => "接続をキャンセルしました。",
            (Self::Loop, English) => "This connection would make an audio loop.",
            (Self::Loop, Japanese) => "この接続ではオーディオがループします。",
            (Self::Main, English) => "Connect Main to another track’s audio input or to Master.",
            (Self::Main, Japanese) => {
                "Main は、別のトラックのオーディオ入力か Master へつなぎます。"
            }
            (Self::Send, English) => "Connect Send to a return track’s audio input.",
            (Self::Send, Japanese) => "Send は、リターントラックのオーディオ入力へつなぎます。",
            (Self::Sidechain, English) => {
                "Connect Sidechain to the sidechain input of a device on another track."
            }
            (Self::Sidechain, Japanese) => {
                "Sidechain は、別のトラックにあるデバイスのサイドチェイン入力へつなぎます。"
            }
            (Self::Midi, English) => "Connect MIDI to another instrument’s MIDI input.",
            (Self::Midi, Japanese) => "MIDI は、別の楽器の MIDI 入力へつなぎます。",
            (Self::MissingMidi, English) => {
                "This instrument has a missing MIDI source. Click its MIDI input to disconnect it."
            }
            (Self::MissingMidi, Japanese) => {
                "この楽器には不明な MIDI 送信元があります。MIDI 入力を押して切断してください。"
            }
            (Self::Cv, English) => "Connect CV to a CV input.",
            (Self::Cv, Japanese) => "CV は、CV 入力へつなぎます。",
            (Self::ModulatorInput, English) => {
                "This input takes CV from another modulator on the same track."
            }
            (Self::ModulatorInput, Japanese) => {
                "この入力には、同じトラックの別のモジュレーターをつなぎます。"
            }
        }
    }

    /// Drawn over the diagram, so that it never moves the jacks under the pointer. It is only
    /// painted there: a widget in a higher layer would keep a drag from the jacks behind it.
    pub(super) fn show(self, ui: &Ui, diagram: Rect, language: Language) {
        let id = egui::Id::new("modular-refusal");
        let text = self.text(language);
        let layer = egui::LayerId::new(egui::Order::Middle, id);
        let painter = ui.ctx().layer_painter(layer).with_clip_rect(diagram);
        let padding = Vec2::new(8.0, 5.0);
        let galley = painter.layout(
            text.to_owned(),
            theme::readable(12.0),
            theme::role("TextPrimary"),
            (diagram.width() - 40.0).max(0.0),
        );
        let corner = diagram.left_bottom() + egui::vec2(8.0, -8.0);
        let rect = egui::Align2::LEFT_BOTTOM.anchor_size(corner, galley.size() + 2.0 * padding);
        painter.rect(
            rect,
            3.0,
            theme::role("SurfaceCard"), // ModularView.cs:1962
            Stroke::new(1.0, theme::role("BorderStrong")),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.min + padding, galley, theme::role("TextPrimary"));
        ui.interact(rect, id, Sense::hover())
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text));
    }
}
