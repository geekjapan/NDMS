// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota KeyActionCatalog.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    Roll,
    Envelope,
}

use Scope::*;

type Row = (
    Shortcut,
    &'static str,
    &'static str,
    Scope,
    KeyboardShortcut,
);
type Bindings = [Option<KeyboardShortcut>; 2];

#[rustfmt::skip]
pub(super) const ROWS: &[Row] = &[
    (RollSplitNotes, "Split notes at playhead", "roll.splitNotes", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::I)),
    (RollJoinNotes, "Join notes", "roll.joinNotes", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::N)),
    (RollMoveLeft, "Move notes left", "roll.moveLeft", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowLeft)),
    (RollMoveRight, "Move notes right", "roll.moveRight", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowRight)),
    (RollTransposeUp, "Transpose up", "roll.transposeUp", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowUp)),
    (RollTransposeDown, "Transpose down", "roll.transposeDown", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowDown)),
    (RollOctaveUp, "Transpose notes up an octave", "roll.octaveUp", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::ArrowUp)),
    (RollOctaveDown, "Transpose notes down an octave", "roll.octaveDown", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::ArrowDown)),
    (RollShorten, "Shorten notes", "roll.shorten", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::ArrowLeft)),
    (RollLengthen, "Lengthen notes", "roll.lengthen", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::ArrowRight)),
    (RollVelocityUp, "Raise note velocity", "roll.velocityUp", Roll, KeyboardShortcut::new(Modifiers::ALT, Key::ArrowUp)),
    (RollVelocityDown, "Lower note velocity", "roll.velocityDown", Roll, KeyboardShortcut::new(Modifiers::ALT, Key::ArrowDown)),
    (RollVelocityUpFine, "Raise note velocity finely", "roll.velocityUpFine", Roll, KeyboardShortcut::new(Modifiers::ALT.plus(Modifiers::SHIFT), Key::ArrowUp)),
    (RollVelocityDownFine, "Lower note velocity finely", "roll.velocityDownFine", Roll, KeyboardShortcut::new(Modifiers::ALT.plus(Modifiers::SHIFT), Key::ArrowDown)),
    (RollFitNotes, "Fit to notes", "roll.fitNotes", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::F)),
    (RollFold, "Fold the piano roll", "roll.fold", Roll, KeyboardShortcut::new(Modifiers::ALT.plus(Modifiers::SHIFT), Key::F)),
    (RollQuantize, "Quantize notes", "roll.quantize", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::Q)),
    (ClipToolSelect, "Primary tool · Select", "clip.tool.select", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::Num1)),
    (ClipToolSecondarySelect, "Secondary tool · Select", "clip.tool.secondary.select", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::Num1)),
    (ClipToolDraw, "Primary tool · Draw", "clip.tool.draw", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::Num2)),
    (ClipToolSecondaryDraw, "Secondary tool · Draw", "clip.tool.secondary.draw", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::Num2)),
    (ClipToolPaint, "Primary tool · Paint", "clip.tool.paint", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::Num3)),
    (ClipToolSecondaryPaint, "Secondary tool · Paint", "clip.tool.secondary.paint", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::Num3)),
    (ClipToolLine, "Primary tool · Line", "clip.tool.line", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::Num4)),
    (ClipToolSecondaryLine, "Secondary tool · Line", "clip.tool.secondary.line", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::Num4)),
    (ClipToolErase, "Primary tool · Erase", "clip.tool.erase", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::Num5)),
    (ClipToolSecondaryErase, "Secondary tool · Erase", "clip.tool.secondary.erase", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::Num5)),
    (ClipToolSplit, "Primary tool · Split", "clip.tool.split", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::Num6)),
    (ClipToolSecondarySplit, "Secondary tool · Split", "clip.tool.secondary.split", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::Num6)),
    (ClipToolMute, "Primary tool · Mute", "clip.tool.mute", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::Num7)),
    (ClipToolSecondaryMute, "Secondary tool · Mute", "clip.tool.secondary.mute", Roll, KeyboardShortcut::new(Modifiers::SHIFT, Key::Num7)),
    (ClipToolHoldSecondary, "Hold secondary tool", "clip.tool.holdSecondary", Roll, KeyboardShortcut::new(Modifiers::NONE, Key::Tab)),
    (EnvelopeMoveLeft, "Move envelope points left", "envelope.moveLeft", Envelope, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowLeft)),
    (EnvelopeMoveLeftFine, "Move envelope points left finely", "envelope.moveLeftFine", Envelope, KeyboardShortcut::new(Modifiers::SHIFT, Key::ArrowLeft)),
    (EnvelopeMoveRight, "Move envelope points right", "envelope.moveRight", Envelope, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowRight)),
    (EnvelopeMoveRightFine, "Move envelope points right finely", "envelope.moveRightFine", Envelope, KeyboardShortcut::new(Modifiers::SHIFT, Key::ArrowRight)),
    (EnvelopeMoveUp, "Move envelope points up", "envelope.moveUp", Envelope, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowUp)),
    (EnvelopeMoveUpFine, "Move envelope points up finely", "envelope.moveUpFine", Envelope, KeyboardShortcut::new(Modifiers::SHIFT, Key::ArrowUp)),
    (EnvelopeMoveDown, "Move envelope points down", "envelope.moveDown", Envelope, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowDown)),
    (EnvelopeMoveDownFine, "Move envelope points down finely", "envelope.moveDownFine", Envelope, KeyboardShortcut::new(Modifiers::SHIFT, Key::ArrowDown)),
];

pub(super) fn row(id: Shortcut) -> Option<&'static Row> {
    ROWS.iter().find(|entry| entry.0 == id)
}

pub(super) fn distinct_scopes(a: Shortcut, b: Shortcut) -> bool {
    matches!((row(a), row(b)), (Some(left), Some(right)) if left.3 != right.3 && !left.2.starts_with("clip.tool.") && !right.2.starts_with("clip.tool."))
}

fn key(scope: Scope, binding: KeyboardShortcut) -> egui::Id {
    egui::Id::new(("focused editor keys", scope as u8, binding))
}

pub(crate) fn install(ctx: &Context, prefs: &Preferences) {
    clip_keys::install_menu_keys(ctx, prefs);
    ctx.data_mut(|data| {
        for (id, scope, default) in ROWS
            .iter()
            .map(|&(id, _, _, scope, default)| (id, scope, default))
            .chain(
                [EditDuplicate, EditSelectAll, EditDelete]
                    .map(|id| (id, Roll, id.clip_default().unwrap())),
            )
            .chain(
                [
                    EditDuplicate,
                    EditSelectAll,
                    EditDelete,
                    EditCut,
                    EditCopy,
                    EditPaste,
                ]
                .map(|id| (id, Envelope, id.clip_default().unwrap())),
            )
        {
            let key = key(scope, default);
            let bindings = prefs.bindings(id);
            if id != EditDelete && bindings == [Some(default), None] {
                data.remove::<Bindings>(key);
            } else {
                data.insert_temp(key, bindings);
            }
        }
    });
}

pub(crate) fn bindings(
    ctx: &Context,
    scope: Scope,
    modifiers: Modifiers,
    logical: Key,
) -> Bindings {
    let default = KeyboardShortcut::new(modifiers, logical);
    ctx.data(|data| data.get_temp(key(scope, default)))
        .unwrap_or([
            Some(default),
            (logical == Key::Backspace)
                .then_some(KeyboardShortcut::new(Modifiers::NONE, Key::Delete)),
        ])
}

pub(crate) fn label(ctx: &Context, modifiers: Modifiers, logical: Key) -> String {
    bindings(ctx, Roll, modifiers, logical)
        .into_iter()
        .flatten()
        .next()
        .map(|binding| ctx.format_shortcut(&binding))
        .unwrap_or_default()
}

pub(crate) fn accept_input(input: &InputState) -> bool {
    input.focused
        && input.viewport().minimized != Some(true)
        && !input
            .events
            .iter()
            .any(|event| matches!(event, Event::Ime(_) | Event::WindowFocused(false)))
}
