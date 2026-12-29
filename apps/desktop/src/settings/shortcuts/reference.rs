// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ShortcutLayout.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

type Group = (&'static str, &'static [(&'static str, &'static str)]);

#[rustfmt::skip]
const GROUPS: &[Group] = &[
    ("View", &[
        ("Double-click a panel edge", "Reset panel size (Browser, Mixer or detail panel)"),
        ("Double-click a track header", "Open the track's devices"),
        ("Double-click a clip", "Open the clip editor"),
        ("Drag the track list edge", "Resize track headers"),
    ]),
    ("Transport", &[
        ("Double-click loop brace", "Toggle loop playback"),
        ("Drag loop brace or either edge", "Move the loop or change its length"),
        ("Right-click ruler", "Open loop and selection commands"),
        ("Click position readout", "Switch between bars and time"),
        ("Right-click metronome", "Set the count-in"),
    ]),
    ("Arrangement", &[
        ("Ctrl+drag clip body", "Duplicate the selected clips"),
        ("Ctrl+Shift+drag clip body", "Create linked copies"),
        ("Drag bottom-right clip corner", "Loop the clip"),
        ("Alt+drag looped clip", "Slip the source without moving the clip"),
        ("Alt+drag MIDI clip edge", "Stretch an independent, non-looped clip"),
        ("Drag below the last track", "Move clips to new tracks"),
        ("Shift+drag empty space", "Select a time range"),
        ("Ctrl+drag beat in Tempo lane", "Align the grid to audio"),
        ("Ctrl+wheel", "Zoom time around the pointer"),
        ("Ctrl+Alt+wheel", "Resize one track over its header, all tracks elsewhere"),
        ("Shift+click / Ctrl+click headers", "Select a range or toggle a track"),
        ("Drag track bottom edge", "Resize selected tracks or returns"),
        ("Alt+drag track bottom edge", "Resize all tracks"),
        ("Double-click track bottom edge", "Reset track height"),
        ("Drag the Sections lane", "Mark a section"),
        ("Click / double-click section", "Jump to the section or rename it"),
        ("Drag / right-click section", "Move the section or open section commands"),
        ("Alt+drag section", "Move only the section marker"),
        ("Drag overview strip / edge", "Scroll or zoom the timeline"),
        ("Double-click overview", "Fit the project"),
        ("Click a group's Link button", "Link its tracks for arming and clip edits"),
        ("Alt+click a clip or Arm in a linked group", "Act on that clip or track alone"),
    ]),
    ("Grid", &[
        ("Alt while dragging", "Ignore grid snap"),
        ("Drag time signature marker", "Move a meter change"),
        ("Double-click / right-click meter track", "Add a meter change or open its menu"),
        ("Grid keys over ADSR or an unwarped clip", "Change the Arrangement grid"),
    ]),
    ("Session", &[
        ("Drag a clip / scene", "Move a slot or reorder scenes"),
        ("Alt+drag a clip", "Copy it to another slot"),
        ("Alt+click a queued launch", "Cancel the launch"),
        ("Double-click a slot", "Edit the clip or create one in an empty slot"),
        ("Double-click a header", "Rename the track"),
        ("Right-click header or grid", "Open track and scene commands"),
    ]),
    ("Piano roll", &[
        ("Wheel over a note", "Change note velocity"),
        ("Ctrl+drag note center", "Duplicate selected notes"),
        ("Middle-button drag", "Pan time and pitch"),
        ("Drag upper part of a note", "Adjust velocity across selected notes"),
        ("Drag note edge", "Change start or length"),
        ("Double-click empty grid / note", "Add or delete a note"),
        ("Double-click and hold, then drag", "Move the new note, Shift for length, Ctrl for velocity"),
        ("Drag MIDI clip boundary", "Resize the clip or change slot length"),
        ("Click or drag ruler / playhead", "Seek or scrub in Arrangement"),
        ("Drag velocity stem", "Adjust velocity, Shift+click to extend selection"),
        ("Double-click / right-click stem", "Reset velocity or open its menu"),
        ("Drag / double-click in an MPE lane", "Draw expression or insert a point"),
        ("Click bend range", "Set pitch bend range"),
        ("Click controller tab or lane menu", "Show or choose a controller lane"),
        ("Drag a controller or sustain lane", "Draw a curve or pedal block"),
        ("Drag lane divider", "Resize a lane"),
        ("Click clip strip", "Choose the active clip"),
        ("Ctrl+Alt+wheel / Alt+pinch", "Zoom pitch rows"),
        ("Click a piano key", "Audition the pitch, Ctrl to select its notes"),
        ("Drag piano keys", "Zoom rows, Shift to glide"),
    ]),
    ("Clip tools", &[
        ("Right-click a tool", "Choose the secondary tool"),
        ("Drag / double-click segment handle", "Bend or straighten a curve"),
        ("Drag empty envelope space", "Select envelope points"),
        ("Shift+drag envelope", "Select a time range"),
        ("Drag points / selection handles", "Move points, stretch time or scale values"),
        ("Right-click envelope", "Open point and range commands"),
    ]),
    ("Pattern", &[
        ("Click / drag steps", "Toggle a step or paint a row"),
        ("Shift+click a step", "Toggle its accent"),
        ("Shift+drag steps", "Set step velocity"),
        ("Ctrl+wheel over a step", "Nudge step velocity"),
        ("Click / double-click row header", "Audition or edit a row"),
        ("Click resolution", "Choose the step size"),
    ]),
    ("Audio clip editor", &[
        ("Drag an ADSR handle", "Adjust attack, decay, sustain or release"),
        ("Alt+drag an ADSR handle", "Bend an envelope stage"),
        ("Double-click waveform", "Add a warp marker"),
        ("Drag warp marker / BPM", "Align audio or adjust segment tempo"),
    ]),
    ("Devices", &[
        ("Shift+click / Ctrl+click headers", "Select a range or toggle a device"),
        ("Drag selected device headers", "Reorder devices or move them to another chain"),
        ("Drag a device onto a track", "Move it there, Alt to copy"),
        ("Right-click a device header", "Open device commands"),
        ("Wheel over device chain", "Scroll through devices"),
        ("Drag a knob or slider", "Adjust the value, Shift for fine control"),
        ("Alt+click control or graph handle", "Type a value"),
        ("Double-click a control", "Reset to default"),
        ("Right-click a control", "Type or reset its value"),
        ("Double-click a modulation cell", "Clear the route"),
        ("Click / double-click a Sampler slice", "Audition or add a slice"),
        ("Drag / double-click a slice marker", "Move or remove the marker"),
        ("Wheel over Sampler waveform", "Zoom the sample"),
        ("Double-click EQ graph", "Add a band"),
        ("Ctrl+drag / wheel over EQ band", "Adjust Q"),
        ("Drag a spectrum peak", "Add a narrow band at the peak"),
        ("Shift+drag EQ band", "Fine adjustment"),
        ("Alt+drag EQ band", "Adjust dynamic range"),
        ("Shift+click EQ band", "Select multiple bands"),
        ("Drag an audio clip onto Sampler", "Load the clip as a sample"),
        ("Click / Shift+click / Alt+click a Rhythm step", "Toggle the step, its accent or a quiet hit"),
        ("Click a Rhythm voice", "Select and audition it"),
        ("Alt+click a Consort jack", "Remove its cables"),
    ]),
    ("Racks", &[
        ("Drag zone edge", "Set a chain's key or velocity range"),
        ("Hover over zones", "Preview the matching chains"),
        ("Double-click chain or macro", "Rename it"),
        ("Right-click macro", "Map a parameter"),
        ("Drag a device header", "Move the device between chains"),
    ]),
    ("Modular", &[
        ("Space+drag", "Pan the canvas"),
        ("Drag jack to jack", "Connect compatible ports"),
        ("Drag a signal cable", "Change the connection"),
    ]),
    ("Browser", &[
        ("Enter", "Open the selected folder or item"),
        ("Double-click an instrument", "Replace the selected track's instrument"),
        ("Alt+double-click an instrument", "Create a track"),
        ("↑ ↓", "Select and audition the next item with Auto on"),
        ("Click preview waveform", "Play from the pointer"),
        ("Wheel over Demo input", "Step through the demo tracks"),
        ("Click Wave / Spec", "Switch the preview display"),
        ("Alt+click preview volume", "Type the preview level"),
    ]),
    ("Command palette", &[
        ("↑ ↓ / PgUp PgDn", "Navigate results"),
        ("Enter / Esc", "Apply or return to the previous view"),
        ("Ctrl+Enter", "Create a track for an instrument"),
        ("Alt+Enter", "Replace the selected device"),
        ("Shift+Enter", "Apply and keep the palette open"),
        ("Tab / Shift+Tab", "Change the result filter"),
        ("> @ + # ~", "Filter by category at the start of a query"),
    ]),
    ("Navigation", &[
        ("Tab / Enter / Esc", "Text and list navigation"),
        ("↑ ↓ ← → / Enter", "Navigate the file list / activate a row"),
    ]),
];

pub(super) fn show(ui: &mut egui::Ui, translation: &Translation, filter: &str) -> bool {
    let mut shown = false;
    for &(group, rows) in GROUPS {
        let mut heading = false;
        let menu = (group == "View" && cfg!(not(target_os = "macos")))
            .then_some(("Press and release Alt", "Open the menu"));
        for &(keys, action) in menu.iter().chain(rows) {
            let gesture = if cfg!(target_os = "macos") {
                keys.replace("Ctrl+", "Cmd+").replace("Alt+", "Option+")
            } else {
                keys.to_owned()
            };
            let name = translation.text(action);
            let category = translation.text(group);
            if !filter.is_empty()
                && !matches_search(
                    &format!("mouse {category} {group} {name} {action} {gesture}"),
                    filter,
                )
            {
                continue;
            }
            if !heading {
                ui.strong(category);
                heading = true;
                shown = true;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(gesture);
                ui.small(name);
            });
        }
    }
    shown
}
