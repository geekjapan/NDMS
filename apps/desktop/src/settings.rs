// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, InputState, Key, KeyboardShortcut, Modifiers};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

mod appearance;
mod browser_text;
mod clip_keys;
pub(crate) use appearance::catalog_theme_card;
pub(crate) use clip_keys::{default_key, shown_key};
pub(crate) mod connections;
pub(crate) mod editor_keys;
pub(crate) mod graphics;
pub(crate) mod input_setup;
pub(crate) mod keys;
pub(crate) mod plugin_scan;
pub(crate) mod plugin_visibility;
mod shortcuts;
pub(crate) mod storage;
mod translations;
pub(crate) mod updates;
pub(crate) use clip_keys::pressed;
pub(crate) use translations::{Translation, loc, loc_count, loc_format};
#[cfg(test)]
mod user_theme_tests;
use keys::{FUNCTION_KEYS, is_chord, is_pressed, take_presses};
use shortcuts::Slot;

use crate::{
    arrangement::add_track::StartingInstrument, editor::EnvelopeCommand, scripting::PaletteTool,
    theme,
};

const MAX_PERFORMANCE_MIDI_INPUTS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum Shortcut {
    New,
    Open,
    Save,
    SaveAs,
    #[serde(rename = "file.saveVersion")]
    SaveVersionWithNote,
    Export,
    Quit,
    #[serde(rename = "view.palette")]
    CommandPalette,
    #[serde(rename = "view.openMenu")]
    OpenMenu,
    #[serde(rename = "view.fullscreen")]
    Fullscreen,
    #[serde(rename = "view.automation")]
    AutomationMode,
    #[serde(rename = "view.maximizeDetail")]
    MaximizeClip,
    #[serde(rename = "view.assistant")]
    ToggleAssistant,
    Undo,
    Redo,
    #[serde(rename = "edit.pasteBounced")]
    PasteBounced,
    Consolidate,
    GroupTracks,
    UngroupTracks,
    Rename,
    Home,
    Play,
    #[serde(rename = "transport.playPause")]
    PlayPause,
    Stop,
    Record,
    #[serde(rename = "transport.retryTake")]
    RetryTake,
    Metronome,
    Loop,
    #[serde(rename = "view.showPlayhead")]
    ShowPlayhead,
    #[serde(rename = "transport.loopRecordMode")]
    LoopRecordMode,
    ZoomOut,
    ZoomIn,
    #[serde(rename = "browser.back")]
    BrowserBack,
    #[serde(rename = "browser.forward")]
    BrowserForward,
    #[serde(rename = "browser.up")]
    BrowserUp,
    #[serde(rename = "browser.editPath")]
    BrowserEditPath,
    PianoC,
    PianoCs,
    PianoD,
    PianoDs,
    PianoE,
    PianoF,
    PianoFs,
    PianoG,
    PianoGs,
    PianoA,
    PianoAs,
    PianoB,
    PianoHighC,
    OctaveDown,
    OctaveUp,
    VelocityDown,
    VelocityUp,
    #[serde(rename = "envelope.selectAll")]
    EnvelopeSelectAll,
    #[serde(rename = "envelope.invertSelection")]
    EnvelopeInvertSelection,
    #[serde(rename = "envelope.clearSelection")]
    EnvelopeClearSelection,
    #[serde(rename = "envelope.pasteBetween")]
    EnvelopePasteBetween,
    #[serde(rename = "envelope.reverseTime")]
    EnvelopeReverseTime,
    #[serde(rename = "envelope.flipValues")]
    EnvelopeFlipValues,
    #[serde(rename = "envelope.insertShape")]
    EnvelopeInsertShape,
    #[serde(rename = "envelope.cleanUp")]
    EnvelopeCleanUp,
    #[serde(rename = "envelope.reset")]
    EnvelopeReset,
    #[serde(rename = "envelope.resetRange")]
    EnvelopeResetRange,
    #[serde(rename = "envelope.resetAll")]
    EnvelopeResetAll,
    #[serde(rename = "session.selectUp")]
    SessionSelectUp,
    #[serde(rename = "session.selectDown")]
    SessionSelectDown,
    #[serde(rename = "session.selectLeft")]
    SessionSelectLeft,
    #[serde(rename = "session.selectRight")]
    SessionSelectRight,
    #[serde(rename = "file.saveVersionAs")]
    SaveVersion,
    #[serde(rename = "file.import")]
    ImportAudio,
    #[serde(rename = "view.arrangement")]
    ShowArrangement,
    #[serde(rename = "view.session")]
    ShowSession,
    #[serde(rename = "view.modular")]
    ShowModular,
    #[serde(rename = "view.mixer")]
    ShowMixer,
    #[serde(rename = "view.mixerFloat")]
    FloatMixer,
    #[serde(rename = "view.midiRoutes")]
    MidiRoutes,
    #[serde(rename = "view.connectPhone")]
    ConnectPhone,
    #[serde(rename = "view.articulationMaps")]
    ArticulationMaps,
    #[serde(rename = "view.toggleBrowser")]
    ToggleBrowser,
    #[serde(rename = "view.toggleDetail")]
    ToggleDetail,
    #[serde(rename = "view.showDevices")]
    ShowDevices,
    #[serde(rename = "view.toggleMeterTrack")]
    ToggleMeterTrack,
    #[serde(rename = "view.follow")]
    Follow,
    #[serde(rename = "view.headersRight")]
    HeadersRight,
    #[serde(rename = "view.history")]
    History,
    #[serde(rename = "view.menuBar")]
    MenuBar,
    #[serde(rename = "transport.armOnSelect")]
    ArmOnSelect,
    #[serde(rename = "transport.tempoDown")]
    TempoDown,
    #[serde(rename = "transport.tempoUp")]
    TempoUp,
    #[serde(rename = "track.newInstrument")]
    NewInstrument,
    #[serde(rename = "track.newAudio")]
    NewAudio,
    #[serde(rename = "track.newReturn")]
    NewReturn,
    #[serde(rename = "session.launchScene")]
    LaunchScene,
    #[serde(rename = "session.stopAll")]
    StopAll,
    #[serde(rename = "session.insertScene")]
    InsertScene,
    #[serde(rename = "session.toggleSlot")]
    ToggleSlot,
    #[serde(rename = "session.stopTrack")]
    StopTrack,
    #[serde(rename = "prefs.open")]
    SettingsOpen,
    #[serde(rename = "prefs.audio")]
    AudioSettings,
    #[serde(rename = "prefs.inputs")]
    InputSettings,
    #[serde(rename = "prefs.midi")]
    MidiSettings,
    #[serde(rename = "prefs.gamepads")]
    GamepadSettings,
    #[serde(rename = "prefs.remote")]
    RemoteSettings,
    #[serde(rename = "prefs.mcp")]
    McpSettings,
    #[serde(rename = "prefs.assistant")]
    AssistantSettings,
    #[serde(rename = "prefs.plugins")]
    PluginSettings,
    #[serde(rename = "prefs.downloads")]
    Downloads,
    #[serde(rename = "prefs.library")]
    LibrarySettings,
    #[serde(rename = "prefs.appearance")]
    AppearanceSettings,
    #[serde(rename = "prefs.connections")]
    ConnectionsSettings,
    #[serde(rename = "device.editScript")]
    EditScript,
    #[serde(rename = "prefs.layout")]
    LayoutSettings,
    #[serde(rename = "prefs.graphics")]
    GraphicsSettings,
    #[serde(rename = "prefs.language")]
    LanguageSettings,
    #[serde(rename = "prefs.editing")]
    EditingSettings,
    #[serde(rename = "prefs.shortcuts")]
    KeySettings,
    #[serde(rename = "prefs.updates")]
    UpdateSettings,
    #[serde(rename = "help.docs")]
    Documentation,
    #[serde(rename = "help.whatsNew")]
    WhatsNew,
    #[serde(rename = "help.checkUpdates")]
    CheckUpdates,
    #[serde(rename = "help.about")]
    About,
    #[serde(rename = "view.toggleOverview")]
    ToggleOverview,
    #[serde(rename = "view.clipNames")]
    ClipNames,
    #[serde(rename = "grid.narrower")]
    GridNarrower,
    #[serde(rename = "grid.wider")]
    GridWider,
    #[serde(rename = "grid.triplets")]
    GridTriplets,
    #[serde(rename = "grid.snap")]
    GridSnap,
    #[serde(rename = "grid.adaptive")]
    GridAdaptive,
    #[serde(rename = "view.toggleSections")]
    ToggleSections,
    #[serde(rename = "edit.lockEnvelopes")]
    LockEnvelopes,
    #[serde(rename = "edit.resetSectionName")]
    ResetSection,
    #[serde(rename = "edit.moveSectionEarlier")]
    EarlierSection,
    #[serde(rename = "edit.moveSectionLater")]
    LaterSection,
    #[serde(rename = "edit.duplicateSectionWithContent")]
    DuplicateSection,
    #[serde(rename = "edit.deleteSectionWithContent")]
    DeleteSection,
    #[serde(rename = "transport.tapTempo")]
    TapTempo,
    #[serde(rename = "roll.trackMode")]
    ClipTrackMode,
    #[serde(rename = "roll.editSelected")]
    EditSelected,
    #[serde(rename = "edit.fadeSplits")]
    FadeSplits,
    #[serde(rename = "device.importSaved")]
    ImportCustom,
    #[serde(rename = "device.importPreset")]
    ImportPreset,
    #[serde(rename = "view.scripts")]
    ShowScripts,
    #[serde(rename = "device.focusNext")]
    FocusNext,
    #[serde(rename = "device.focusPrevious")]
    FocusPrevious,
    #[serde(rename = "modular.fit")]
    ModularFit,
    #[serde(rename = "modular.bypass")]
    ModularBypass,
    #[serde(rename = "edit.cancel")]
    EditCancel,
    #[serde(rename = "view.cycleDetailTab")]
    CycleDetailTab,
    #[serde(rename = "devices.group")]
    GroupDevices,
    #[serde(rename = "devices.ungroup")]
    UngroupDevices,
    #[serde(rename = "session.launchSelection")]
    LaunchSelection,
    #[serde(rename = "session.rename")]
    RenameSession,
    #[serde(rename = "roll.splitNotes")]
    RollSplitNotes,
    #[serde(rename = "roll.joinNotes")]
    RollJoinNotes,
    #[serde(rename = "roll.moveLeft")]
    RollMoveLeft,
    #[serde(rename = "roll.moveRight")]
    RollMoveRight,
    #[serde(rename = "roll.transposeUp")]
    RollTransposeUp,
    #[serde(rename = "roll.transposeDown")]
    RollTransposeDown,
    #[serde(rename = "roll.octaveUp")]
    RollOctaveUp,
    #[serde(rename = "roll.octaveDown")]
    RollOctaveDown,
    #[serde(rename = "roll.shorten")]
    RollShorten,
    #[serde(rename = "roll.lengthen")]
    RollLengthen,
    #[serde(rename = "roll.velocityUp")]
    RollVelocityUp,
    #[serde(rename = "roll.velocityDown")]
    RollVelocityDown,
    #[serde(rename = "roll.velocityUpFine")]
    RollVelocityUpFine,
    #[serde(rename = "roll.velocityDownFine")]
    RollVelocityDownFine,
    #[serde(rename = "roll.fold")]
    RollFold,
    #[serde(rename = "roll.quantize")]
    RollQuantize,
    #[serde(rename = "clip.tool.select")]
    ClipToolSelect,
    #[serde(rename = "clip.tool.secondary.select")]
    ClipToolSecondarySelect,
    #[serde(rename = "clip.tool.draw")]
    ClipToolDraw,
    #[serde(rename = "clip.tool.secondary.draw")]
    ClipToolSecondaryDraw,
    #[serde(rename = "clip.tool.paint")]
    ClipToolPaint,
    #[serde(rename = "clip.tool.secondary.paint")]
    ClipToolSecondaryPaint,
    #[serde(rename = "clip.tool.line")]
    ClipToolLine,
    #[serde(rename = "clip.tool.secondary.line")]
    ClipToolSecondaryLine,
    #[serde(rename = "clip.tool.erase")]
    ClipToolErase,
    #[serde(rename = "clip.tool.secondary.erase")]
    ClipToolSecondaryErase,
    #[serde(rename = "clip.tool.split")]
    ClipToolSplit,
    #[serde(rename = "clip.tool.secondary.split")]
    ClipToolSecondarySplit,
    #[serde(rename = "clip.tool.mute")]
    ClipToolMute,
    #[serde(rename = "clip.tool.secondary.mute")]
    ClipToolSecondaryMute,
    #[serde(rename = "clip.tool.holdSecondary")]
    ClipToolHoldSecondary,
    #[serde(rename = "envelope.moveLeft")]
    EnvelopeMoveLeft,
    #[serde(rename = "envelope.moveLeftFine")]
    EnvelopeMoveLeftFine,
    #[serde(rename = "envelope.moveRight")]
    EnvelopeMoveRight,
    #[serde(rename = "envelope.moveRightFine")]
    EnvelopeMoveRightFine,
    #[serde(rename = "envelope.moveUp")]
    EnvelopeMoveUp,
    #[serde(rename = "envelope.moveUpFine")]
    EnvelopeMoveUpFine,
    #[serde(rename = "envelope.moveDown")]
    EnvelopeMoveDown,
    #[serde(rename = "envelope.moveDownFine")]
    EnvelopeMoveDownFine,
    #[serde(rename = "edit.duplicate")]
    EditDuplicate,
    #[serde(rename = "edit.split")]
    EditSplit,
    #[serde(rename = "edit.duplicateTime")]
    EditDuplicateTime,
    #[serde(rename = "edit.insertSilence")]
    EditInsertSilence,
    #[serde(rename = "edit.cut")]
    EditCut,
    #[serde(rename = "edit.copy")]
    EditCopy,
    #[serde(rename = "edit.paste")]
    EditPaste,
    #[serde(rename = "edit.pasteLinked")]
    EditPasteLinked,
    #[serde(rename = "edit.copyToOtherView")]
    EditCopyAcross,
    #[serde(rename = "edit.delete")]
    EditDelete,
    #[serde(rename = "edit.selectAll")]
    EditSelectAll,
    #[serde(rename = "edit.toggleClipActive")]
    EditToggleActive,
    #[serde(rename = "arr.nudgeLeft")]
    NudgeLeft,
    #[serde(rename = "arr.nudgeRight")]
    NudgeRight,
    #[serde(rename = "arr.nudgeFineLeft")]
    NudgeFineLeft,
    #[serde(rename = "arr.nudgeFineRight")]
    NudgeFineRight,
    #[serde(rename = "arr.moveToTrackUp")]
    MoveToTrackUp,
    #[serde(rename = "arr.moveToTrackDown")]
    MoveToTrackDown,
    #[serde(rename = "roll.fitNotes")]
    RollFitNotes,
    #[serde(rename = "roll.randomize")]
    RollRandomize,
    #[serde(rename = "view.popOutDetail")]
    PopOutDetail,
    #[serde(rename = "view.midiLearn")]
    MidiLearn,
    #[serde(rename = "track.freeze")]
    FreezeTrack,
    #[serde(rename = "roll.removeOutOfScale")]
    RollRemoveOutOfScale,
    #[serde(rename = "prefs.outputs")]
    OutputSettings,
    UserTool([u8; 16]),
}

use Shortcut::*;

impl Shortcut {
    pub(crate) const fn envelope(command: EnvelopeCommand) -> Self {
        match command {
            EnvelopeCommand::SelectAll => Self::EnvelopeSelectAll,
            EnvelopeCommand::InvertSelection => Self::EnvelopeInvertSelection,
            EnvelopeCommand::ClearSelection => Self::EnvelopeClearSelection,
            EnvelopeCommand::PasteBetween => Self::EnvelopePasteBetween,
            EnvelopeCommand::ReverseTime => Self::EnvelopeReverseTime,
            EnvelopeCommand::FlipValues => Self::EnvelopeFlipValues,
            EnvelopeCommand::InsertShape => Self::EnvelopeInsertShape,
            EnvelopeCommand::CleanUp => Self::EnvelopeCleanUp,
            EnvelopeCommand::Reset => Self::EnvelopeReset,
            EnvelopeCommand::ResetRange => Self::EnvelopeResetRange,
            EnvelopeCommand::ResetAll => Self::EnvelopeResetAll,
            EnvelopeCommand::Cut => Self::EditCut,
            EnvelopeCommand::Copy => Self::EditCopy,
            EnvelopeCommand::Paste => Self::EditPaste,
            EnvelopeCommand::Duplicate => Self::EditDuplicate,
            EnvelopeCommand::Delete => Self::EditDelete,
        }
    }

    fn is_fixed(self) -> bool {
        self == Quit && cfg!(target_os = "macos")
    }
}

const FULLSCREEN_BINDING: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F11);

const PIANO: [(Shortcut, &str, Key); 17] = [
    (PianoC, "Note C4", Key::A),
    (PianoCs, "Note C♯4", Key::W),
    (PianoD, "Note D4", Key::S),
    (PianoDs, "Note D♯4", Key::E),
    (PianoE, "Note E4", Key::D),
    (PianoF, "Note F4", Key::F),
    (PianoFs, "Note F♯4", Key::T),
    (PianoG, "Note G4", Key::G),
    (PianoGs, "Note G♯4", Key::Y),
    (PianoA, "Note A4", Key::H),
    (PianoAs, "Note A♯4", Key::U),
    (PianoB, "Note B4", Key::J),
    (PianoHighC, "Note C5", Key::K),
    (OctaveDown, "Octave down", Key::Z),
    (OctaveUp, "Octave up", Key::X),
    (VelocityDown, "Velocity down", Key::C),
    (VelocityUp, "Velocity up", Key::V),
];

fn commands() -> impl Iterator<Item = (Shortcut, &'static str, KeyboardShortcut)> {
    command_bindings()
        .filter(|(id, ..)| *id != OpenMenu || crate::workspace_ui::app_menu::PLATFORM_HAS_MENU_KEY)
}

fn shortcut_commands<'a>() -> impl Iterator<Item = (Shortcut, &'a str)> {
    commands()
        .map(|(id, name, _)| (id, name))
        .chain(
            crate::palette::commands::CATALOG
                .iter()
                .filter_map(|&(id, name, ..)| {
                    (!COMMANDS.iter().any(|row| row.0 == id)
                        && editor_keys::row(id).is_none()
                        && (id != MenuBar || crate::workspace_ui::app_menu::PLATFORM_HAS_MENU_KEY))
                        .then_some((id, name))
                }),
        )
        .chain(editor_keys::ROWS.iter().map(|&(id, label, ..)| (id, label)))
        .chain(EnvelopeCommand::ALL.map(|(command, name, _)| (Shortcut::envelope(command), name)))
        .chain(crate::palette::SessionStep::ALL.map(|(_, id, name, _)| (id, name)))
        .map(|(id, name)| (id, name as &'a str))
}

#[rustfmt::skip]
const CONTEXT_KEYS: &[(Shortcut, &str, &str, KeyboardShortcut)] = &[
    (ModularFit,"Fit Modular nodes to view","modular.fit",KeyboardShortcut::new(Modifiers::NONE, Key::F)),
    (ModularBypass,"Bypass selected Modular device","modular.bypass",KeyboardShortcut::new(Modifiers::NONE, Key::B)),
    (EditCancel,"Cancel gesture or clear selection","edit.cancel",KeyboardShortcut::new(Modifiers::NONE, Key::Escape)),
    (CycleDetailTab,"Cycle detail tabs","view.cycleDetailTab",KeyboardShortcut::new(Modifiers::NONE, Key::Tab)),
    (GroupDevices,"Group devices in a rack","devices.group",KeyboardShortcut::new(Modifiers::COMMAND, Key::G)),
    (UngroupDevices,"Ungroup devices","devices.ungroup",KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::G)),
    (LaunchSelection,"Launch selected slot or scene","session.launchSelection",KeyboardShortcut::new(Modifiers::NONE, Key::Enter)),
    (RenameSession,"Rename selected slot or scene","session.rename",KeyboardShortcut::new(Modifiers::NONE, Key::F2)),
];

fn command_bindings() -> impl Iterator<Item = (Shortcut, &'static str, KeyboardShortcut)> {
    COMMANDS
        .iter()
        .copied()
        .chain(
            CONTEXT_KEYS
                .iter()
                .map(|&(id, label, _, binding)| (id, label, binding)),
        )
        .chain(
            PIANO.map(|(id, label, key)| (id, label, KeyboardShortcut::new(Modifiers::NONE, key))),
        )
}

const COMMANDS: &[(Shortcut, &str, KeyboardShortcut)] = &[
    (
        New,
        "New project",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::N),
    ),
    (
        Open,
        "Open project…",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::O),
    ),
    (
        Save,
        "Save",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::S),
    ),
    (
        SaveAs,
        "Save as…",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::S),
    ),
    (
        SaveVersionWithNote,
        "Save version with note…",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::ALT), Key::S),
    ),
    (
        Export,
        "Export audio…",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::E),
    ),
    (
        Quit,
        "Quit NDMS",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Q),
    ),
    (
        OpenMenu,
        "Open menu",
        KeyboardShortcut::new(Modifiers::NONE, Key::F10),
    ),
    (
        CommandPalette,
        "Command palette…",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::P),
    ),
    (
        ShowMixer,
        "Show mixer",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::M),
    ),
    (
        LaunchScene,
        "Launch scene",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter),
    ),
    (
        StopAll,
        "Stop all clips",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Enter),
    ),
    (
        InsertScene,
        "Insert scene",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::I),
    ),
    (
        StopTrack,
        "Stop selected track",
        KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter),
    ),
    (
        SettingsOpen,
        "Settings…",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Comma),
    ),
    (
        GridNarrower,
        "Narrow grid",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Num1),
    ),
    (
        GridWider,
        "Widen grid",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Num2),
    ),
    (
        GridTriplets,
        "Triplets",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Num3),
    ),
    (
        GridSnap,
        "Snap to grid",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Num4),
    ),
    (
        GridAdaptive,
        "Adaptive grid",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Num5),
    ),
    (Fullscreen, "Toggle full screen", FULLSCREEN_BINDING),
    (
        AutomationMode,
        "Toggle automation mode",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::A),
    ),
    (
        MaximizeClip,
        "Clip editor fills the window",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::F),
    ),
    (
        ToggleAssistant,
        "Assistant",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::H),
    ),
    (
        Undo,
        "Undo",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Z),
    ),
    (
        Redo,
        "Redo",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z),
    ),
    (
        PasteBounced,
        "Paste bounced audio",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::V),
    ),
    (
        Consolidate,
        "Consolidate clips",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::J),
    ),
    (
        GroupTracks,
        "Group tracks",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::G),
    ),
    (
        UngroupTracks,
        "Ungroup tracks",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::G),
    ),
    (
        Rename,
        "Rename track…",
        KeyboardShortcut::new(Modifiers::NONE, Key::F2),
    ),
    (
        Home,
        "Return to the start",
        KeyboardShortcut::new(Modifiers::NONE, Key::Home),
    ),
    (
        Play,
        "Playback",
        KeyboardShortcut::new(Modifiers::NONE, Key::Space),
    ),
    (
        PlayPause,
        "Play / Pause",
        KeyboardShortcut::new(Modifiers::SHIFT, Key::Space),
    ),
    (
        Stop,
        "Stop",
        KeyboardShortcut::new(Modifiers::NONE, Key::Enter),
    ),
    (
        Record,
        "Record",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::R),
    ),
    (
        RetryTake,
        "Discard and retry take",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Period),
    ),
    (
        Metronome,
        "Metronome",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::M),
    ),
    (
        Loop,
        "Loop",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::L),
    ),
    (
        ShowPlayhead,
        "Show playhead",
        KeyboardShortcut::new(Modifiers::NONE, Key::P),
    ),
    (
        LoopRecordMode,
        "Switch MIDI loop recording mode",
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::R),
    ),
    (
        ZoomOut,
        "Zoom out",
        KeyboardShortcut::new(Modifiers::NONE, Key::Minus),
    ),
    (
        ZoomIn,
        "Zoom in",
        KeyboardShortcut::new(Modifiers::NONE, Key::Equals),
    ),
    (
        BrowserBack,
        "Browser: Back",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::OpenBracket),
    ),
    (
        BrowserForward,
        "Browser: Forward",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::CloseBracket),
    ),
    (
        BrowserUp,
        "Browser: Up",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::ArrowUp),
    ),
    (
        BrowserEditPath,
        "Browser: Edit path",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::L),
    ),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    English,
    Japanese,
}

impl Language {
    /// The wording of a running language file, else of this built-in language.
    pub fn text(self, english: &str) -> &str {
        translations::running_text(english).unwrap_or_else(|| self.builtin_text(english))
    }

    fn builtin_text(self, english: &str) -> &str {
        if self == Self::English {
            return english;
        }
        match english {
            "File" => "ファイル",
            "Copy" => "コピー",
            "Cut" => "カット",
            "Paste" => "ペースト",
            "Paste and replace" => "ペーストして置き換え",
            "Launch" => "起動",
            "Cancel launch" => "起動を取り消す",
            "Stop scene" => "シーンを停止",
            "Record here" => "ここに録音",
            "Insert scene below" => "下にシーンを挿入",
            "Capture playing clips below" => "再生中のクリップを下に取り込む",
            "Copy scene to Arrangement" => "シーンをアレンジメントにコピー",
            "Duplicate scene" => "シーンを複製",
            "Delete scene" => "シーンを削除",
            "Copy to Arrangement" => "アレンジメントにコピー",
            "Bypass follow actions" => "フォローアクションを無効にする",
            "Restore follow actions" => "フォローアクションを有効に戻す",
            "New MIDI clip" => "MIDI クリップを作成",
            "Add stop button" => "停止ボタンを追加",
            "Remove stop button" => "停止ボタンを外す",
            "Duplicate below" => "下に複製",
            "Share local gamepad MIDI Learn mappings and allow gamepad MIDI Learn" => {
                "ローカルのゲームパッド MIDI Learn 割り当てを共有し、ゲームパッドでの学習を許可する"
            }
            "Delete clip" => "クリップを削除",
            "Choose a folder for the stems" => "ステムの保存先フォルダーを選択",
            "The open plug-in editor may have unsaved settings." => {
                "開いているプラグインエディターに未保存の設定がある場合があります。"
            }
            "Unload plug-in parameters" => "プラグインのパラメーターを閉じる",
            "Close this editor and its separate plug-in process. The project keeps the settings." => {
                "このエディターと別プロセスのプラグインを閉じます。設定はプロジェクトに残ります。"
            }
            "Load plug-in parameters to learn MIDI controls. Learned controls also work while the plug-in plays without its editor." => {
                "MIDI コントロールを学習するにはプラグインのパラメーターを読み込んでください。学習済みの操作はエディターを閉じた再生中でも動作します。"
            }
            "Review closing the plug-in editor?" => {
                "プラグインエディターを閉じる操作を確認しますか？"
            }
            "Choose again to use the inherited color" => "もう一度選ぶと継承した色に戻ります",
            "Captured" => "キャプチャ",
            "Track diagram" => "トラックの配線図",
            "Dock Modular" => "Modular を戻す",
            "Open Modular window" => "Modular を別ウィンドウで開く",
            "Audio in" => "オーディオ入力",
            "Find device or track" => "デバイス・トラックを検索",
            "Selected paths" => "選択した経路",
            "No matching nodes" => "一致するノードなし",
            "Track summaries" => "トラックの要約",
            "Inspect MIDI sources" => "MIDI 送信元を確認",
            "Inspect CV routes" => "CV 配線を確認",
            "Drag a compatible CV output here" => "対応する CV 出力をここにドラッグ",
            "Remove CV" => "CV を削除",
            "Go to source" => "送信元へ移動",
            "CV source parameter" => "CV 送信元パラメーター",
            "CV target parameter" => "CV 接続先パラメーター",
            "Filter parameters" => "パラメーターを絞り込む",
            "No matching parameters" => "対象のパラメーターがありません",
            "Missing source. Review MIDI sources in the mixer." => {
                "送信元がありません。ミキサーで MIDI 送信元を確認してください。"
            }
            "Drag another track’s MIDI output here." => {
                "別のトラックの MIDI 出力をここへドラッグします。"
            }
            "Missing MIDI source" => "不明な MIDI 送信元",
            "Open Scope window" => "スコープを別ウィンドウで開く",
            "Bypass" => "バイパス",
            "Order" => "順序",
            "Move earlier" => "前に移動",
            "Move later" => "後に移動",
            "Activate plug-ins in the device chain." => {
                "プラグインの有効化はデバイスチェーンで行います。"
            }
            "Actions" => "操作",
            "Preparing workspace…" => "作業画面を準備中…",
            "Device editor is open in a separate window." => {
                "デバイスエディターを別ウィンドウで表示中です。"
            }
            "Finish the active operation to edit devices." => {
                "デバイスを編集するには、進行中の操作を完了してください。"
            }
            "Dock device editor" => "デバイスエディターをドックに戻す",
            "MIDI clip" => "MIDI クリップ",
            "Audio clip" => "オーディオクリップ",
            "{0} clips" => "{0} 個のクリップ",
            "Clip name" => "クリップの名前",
            "Loop settings…" => "ループの設定…",
            "Reset loop offset" => "ループの開始位置をリセット",
            "Loop from time range" => "時間範囲からループを作成",
            "Make this repeat unique" => "この繰り返しだけを独立させる",
            "Select linked clips" => "リンクしたクリップをすべて選択",
            "Make linked clips unique" => "リンクしたクリップをすべて独立させる",
            "Make unique" => "リンクを解除して独立させる",
            "Source start (beats)" => "ソースの開始(拍)",
            "Source end (beats)" => "ソースの終了(拍)",
            "Offset (beats)" => "開始位置(拍)",
            "Repeat count" => "繰り返し回数",
            "Queued" => "起動待ち",
            "Active" => "再生中",
            "Linked" => "リンク",
            "Type value…" => "数値を入力…",
            "Velocity amount" => "ベロシティの効き",
            "Queued · Alt-click to cancel" => "起動待ち · Alt+クリックで取り消し",
            "{0} bars" => "{0} 小節",
            "{0} bar" => "{0} 小節",
            "{0}.{1} bars" => "{0}.{1} 小節",
            "{0} beats" => "{0} 拍",
            "1 beat" => "1 拍",
            "Loop clip" => "クリップをループ",
            "Keep length" => "長さを保つ",
            "Enter a start before the end and a whole number of repeats." => {
                "開始は終了より前に、繰り返し回数は整数で入力してください。"
            }
            "The loop does not fit before the next clip." => {
                "次のクリップまでにループが収まりません。"
            }
            "{count} clips" => "{count} 個のクリップ",
            "Offset {value} beats" => "オフセット {value} 拍",
            "Learn (touch a control in the plug-in)" => "学習（プラグイン内のコントロールを操作）",
            "Show the left and right channels separately" => "左右のチャンネルを分けて表示",
            "Activate" => "有効にする",
            "Deactivate" => "無効にする",
            "Select a scene or slot first." => "先にシーンかスロットを選んでください。",
            "Select a Session clip first." => "先にセッションのクリップを選んでください。",
            "Warp" => "ワープ",
            "Warp mode" => "ワープの方式",
            "Unknown mode" => "不明な方式",
            "Halve recorded tempo" => "元のテンポを半分にする",
            "Double recorded tempo" => "元のテンポを倍にする",
            "Recorded tempo. Drag to adjust or click to enter BPM." => {
                "録音したときのテンポ。ドラッグで調整、クリックで数値を入力。"
            }
            "Detect tempo" => "テンポを検出",
            "Detect the file's tempo and fit the clip to whole beats." => {
                "ファイルのテンポを検出し、クリップを拍に合わせます。"
            }
            "To transients" => "アタックに合わせる",
            "Pin a marker on every hit, on the nearest quarter beat, and warp in Beats." => {
                "音の立ち上がりごとにマーカーを置き、最も近い 1/4 拍に合わせます。方式は Beats になります。"
            }
            "Detected" => "検出したテンポ",
            "Detecting…" => "検出中…",
            "Drag a marker to change its beat. Double-click to add or remove a marker. Hold Alt to turn off snap." => {
                "マーカーをドラッグして拍を動かします。ダブルクリックで追加と削除。Alt を押すとスナップしません。"
            }
            "Audio clip envelope" => "オーディオクリップのエンベロープ",
            "Warp waveform" => "ワープの波形",
            "Segment BPM. Drag up or down to adjust, or click to enter BPM." => {
                "区間の BPM。上下のドラッグで調整、クリックで数値を入力。"
            }
            "Warp segment {number} BPM" => "ワープ区間 {number} の BPM",
            "Take length" => "録音の長さ",
            "Global" => "全体の設定",
            "When the take lands" => "録音が終わったら",
            "Launch the next scene" => "次のシーンを起動",
            "Next scene" => "次のシーン",
            "Clip edit" => "クリップの編集",
            "Copy a clip before pasting." => "先にクリップをコピーしてください。",
            "Paste a MIDI clip onto an instrument track, or an audio clip onto an audio track." => {
                "MIDI クリップはインストゥルメントトラックに、オーディオクリップはオーディオトラックにペーストしてください。"
            }
            "Pasted 1 clip from the Arrangement" => {
                "アレンジメントのクリップを 1 個ペーストしました"
            }
            "Pasted {count} clips from the Arrangement" => {
                "アレンジメントのクリップを {count} 個ペーストしました"
            }
            "Copied 1 clip to the Arrangement" => "クリップ 1 個をアレンジメントにコピーしました",
            "Copied {count} clips to the Arrangement" => {
                "クリップ {count} 個をアレンジメントにコピーしました"
            }
            "Paste onto another slot of the same kind of track." => {
                "同じ種類のトラックにある別のスロットに貼り付けてください。"
            }
            "The slot below is taken." => "下のスロットは使用中です。",
            "This scene has no clips." => "このシーンにはクリップがありません。",
            "The Session has no room for another scene." => {
                "セッションにはこれ以上シーンを追加できません。"
            }
            "A Session keeps at least one scene." => {
                "セッションには少なくとも 1 つのシーンが必要です。"
            }
            "Edit" => "編集",
            "Audio envelope" => "オーディオエンベロープ",
            "Select all envelope points" => "エンベロープの全点を選択",
            "Invert envelope selection" => "エンベロープの選択を反転",
            "Clear envelope selection" => "エンベロープの選択を解除",
            "Paste between envelope points" => "エンベロープの点の間に貼り付け",
            "Reverse envelope time" => "エンベロープの時間を反転",
            "Flip envelope values" => "エンベロープの値を反転",
            "Insert envelope shape…" => "エンベロープの形状を挿入…",
            "Clean up envelope…" => "エンベロープを整理…",
            "Reset envelope" => "エンベロープをリセット",
            "Reset envelope range" => "エンベロープの範囲をリセット",
            "Reset all envelopes of the clip" => "クリップの全エンベロープをリセット",
            "View" => "表示",
            "Menu" => "メニュー",
            "Open menu" => "メニューを開く",
            "Menu bar" => "メニューバー",
            "Show menu bar" => "メニューバーを表示",
            "Hidden" => "非表示",
            "Shown" => "表示",
            "Toggle full screen" => "全画面表示を切り替え",
            "Minimize window" => "ウィンドウを最小化",
            "Maximize window" => "ウィンドウを最大化",
            "Restore window" => "ウィンドウを元のサイズに戻す",
            "Close window" => "ウィンドウを閉じる",
            "Clip editor fills the window" => "クリップエディターをウィンドウいっぱいに表示",
            "Restore split view" => "分割表示に戻す",
            "Project key" => "プロジェクトキー",
            "No key" => "キーなし",
            "Major" => "メジャー",
            "Minor" => "マイナー",
            "Relative key" => "平行調",
            "Pick a tonic" => "主音を選択",
            "Time signature track" => "拍子トラック",
            "Time signature lane" => "拍子レーン",
            "Time signatures" | "Time signature" | "Meter" => "拍子",
            "Bar" => "小節",
            "Numerator" => "拍子の分子",
            "Denominator" => "拍子の分母",
            "Delete marker" => "マーカーを削除",
            "Apply meter" => "拍子を適用",
            "This bar already has a time signature." => "この小節にはすでに拍子があります。",
            "+ Add" => "+ 追加",
            "Add a time signature at the playhead" => "再生ヘッドの位置に拍子を追加",
            "Edit time signature at bar" => "拍子を編集する小節",
            "Tools" => "ツール",
            "Help" => "ヘルプ",
            "Updates" => "アップデート",
            "Check for updates…" => "アップデートを確認…",
            "Check for new versions of NDMS" => "NDMS の新しいバージョンを確認",
            "Check automatically at startup and daily" => "起動時と1日ごとに自動で確認する",
            "Checks contact GitHub for public NDMS releases. No project data is sent." => {
                "GitHub に接続して NDMS の公開版を確認します。プロジェクトのデータは送信しません。"
            }
            "Check now" => "今すぐ確認",
            "Last check" => "最終確認",
            "Never" => "未確認",
            "Checking for updates…" => "確認中…",
            "No public NDMS release was found." => "NDMS の公開版が見つかりませんでした。",
            "NDMS is up to date." => "NDMS は最新です。",
            "Could not check for updates. Try again later." => {
                "確認できませんでした。しばらくしてからもう一度お試しください。"
            }
            "Update available" => "新しいバージョン",
            "Open the release page to update this copy of NDMS." => {
                "この環境ではリリースページから更新できます。"
            }
            "Enter the Windows installer SHA-256 from an independent trusted source. The verified update applies when you quit." => {
                "別の信頼できる経路で入手した Windows インストーラーの SHA-256 を入力してください。検証した更新を終了時に適用します。"
            }
            "Enter the AppImage SHA-256 from an independent trusted source. The verified update applies when you quit." => {
                "別の信頼できる経路で入手した AppImage の SHA-256 を入力してください。検証した更新を終了時に適用します。"
            }
            "Enter the artifact.json SHA-256 from an independent trusted source. The verified update applies when you quit." => {
                "別の信頼できる経路で入手した artifact.json の SHA-256 を入力してください。検証した更新を終了時に適用します。"
            }
            "Download and update on quit" => "ダウンロードして終了時に更新",
            "Downloading and verifying…" => "ダウンロード・検証中…",
            "Checksum differs. Do not use this download." => {
                "チェックサムが一致しません。この配布物は使用できません。"
            }
            "Verified. The update applies on clean exit. Restart now or continue working." => {
                "検証が完了しました。正常終了時に更新を適用します。今すぐ再起動するか、作業を続けられます。"
            }
            "Download or validation failed. The current version is unchanged." => {
                "ダウンロードまたは検証に失敗しました。現在の版を保持しています。"
            }
            "Verifying…" => "検証中…",
            "Discard update" => "更新を破棄",
            "Cancel download" => "ダウンロードを中止",
            "Restart to update" => "再起動して更新",
            "Try again" => "再試行",
            "About NDMS" => "NDMS について",
            "What's New" => "新着情報",
            "Changelog source" => "変更履歴の原文",
            "Contributors" => "貢献者",
            "Copy versions" => "バージョンをコピー",
            "Copied" => "コピーしました",
            "Third-party notices" => "第三者ソフトウェアの告知",
            "Desktop version" => "デスクトップ版",
            "NDMS Rust engine" => "NDMS Rust エンジン",
            "Rust port of Nota." => "Nota の Rust 移植版です。",
            "Founder and main author" => "創設者・主な作者",
            "Contributors, in alphabetical order" => "貢献者（アルファベット順）",
            "Libraries, fonts and documents distributed with NDMS. Select one to read its copyright and license." => {
                "NDMS に含まれるライブラリ、フォント、資料の一覧です。選ぶと著作権表示と許諾文を読めます。"
            }
            "Filter by name or license" => "名前または許諾で絞り込む",
            "No libraries match." => "一致するライブラリはありません。",
            "Back to the library list" => "ライブラリの一覧に戻る",
            "Source repository" => "ソースのリポジトリ",
            "Unreleased" => "未リリース",
            "New" => "新着",
            "Original Nota © 2026 Nota DAW Team and contributors." => {
                "原作 Nota © 2026 Nota DAW Team and contributors"
            }
            "Settings…" => "設定…",
            "Settings" => "設定",
            "Graphics" => "グラフィックス",
            "Settings: Audio" => "設定：オーディオ",
            "Settings: Graphics" => "設定：グラフィックス",
            "Show mixer" => "ミキサーを表示",
            "Mixer in its own window" => "ミキサーを別ウィンドウで表示",
            "MIDI routes" => "MIDI経路",
            "Connect phone…" => "スマートフォンを接続",
            "Articulation maps…" => "アーティキュレーションマップ",
            "Toggle browser" => "ブラウザー表示切替",
            "Play / Stop" => "再生 停止",
            "Decrease tempo" => "テンポを下げる",
            "Increase tempo" => "テンポを上げる",
            "New instrument track" => "楽器トラックを追加",
            "New audio track" => "オーディオトラックを追加",
            "New return track" => "リターントラックを追加",
            "Ungroup tracks" => "トラックのグループ解除",
            "Launch scene" => "シーンを起動",
            "Stop all clips" => "すべてのクリップを停止",
            "Insert scene" => "シーンを挿入",
            "Toggle selected slot" => "選択スロットの再生を切替",
            "Stop selected track" => "選択したトラックを停止",
            "Settings: Inputs" => "設定：入力",
            "Settings: MIDI" => "設定：MIDI",
            "Settings: Gamepads" => "設定：ゲームパッド",
            "Settings: Remote" => "設定：リモート",
            "Settings: AI control (MCP)" => "設定：AI制御",
            "Settings: Assistant" => "設定：アシスタント",
            "Settings: Plug-ins" => "設定：プラグイン",
            "Settings: Library" => "設定：ライブラリ",
            "Settings: Appearance" => "設定：外観",
            "Settings: Layout" => "設定：レイアウト",
            "Settings: Language" => "設定：言語",
            "Settings: Editing" => "設定：編集",
            "Arrangement overview" => "アレンジ概観",
            "Cycle clip names" => "クリップ名の表示切替",
            "Clip names: Every clip" => "クリップ名：すべて",
            "Clip names: First in each run" => "クリップ名：連続部分の先頭",
            "Clip names: Named clips only" => "クリップ名：名前付きのみ",
            "Narrow grid" => "グリッドを細かく",
            "Widen grid" => "グリッドを粗く",
            "Triplets" => "三連符",
            "Dotted" => "付点",
            "Snap" => "スナップ",
            "Snap is off" => "スナップは無効です",
            "Snap resolution is finer than the visible grid" => {
                "スナップの間隔は、表示中のグリッドより細かくなっています"
            }
            "Grid resolution and snap" => "グリッドの間隔とスナップ",
            "Enable Warp to snap samples." => {
                "サンプルをスナップするには、ワープを有効にしてください。"
            }
            "Snap to grid" => "グリッドにスナップ",
            "Adaptive grid" => "自動グリッド",
            "Toggle sections" => "セクション表示切替",
            "Lock envelopes" => "エンベロープを固定",
            "Reset section name" => "セクション名をリセット",
            "Move section earlier" => "セクションを前へ",
            "Move section later" => "セクションを後ろへ",
            "Duplicate section with content" => "セクションを内容ごと複製",
            "Delete section with content" => "セクションを内容ごと削除",
            "Toggle clip editor track mode" => "トラックモード切替",
            "Edit selected clips together" => "選択したクリップをまとめて編集",
            "Fade at splits" => "分割点をフェード",
            "Import custom device…" => "カスタムデバイスを読み込み",
            "Import preset…" => "プリセットを読み込み",
            "Focus next device" => "次のデバイスを選択",
            "Focus previous device" => "前のデバイスを選択",
            "Duplicate clips" => "クリップを複製",
            "Split at playhead" => "再生位置で分割",
            "Duplicate time" => "時間を複製",
            "Insert silence" => "無音を挿入",
            "Copy clips to Session or Arrangement" => "セッションまたはアレンジへコピー",
            "Delete clips" => "クリップを削除",
            "Select all clips" => "すべてのクリップを選択",
            "Activate or deactivate clips" => "クリップの有効切替",
            "Nudge clips left" => "クリップを左へ",
            "Nudge clips right" => "クリップを右へ",
            "Nudge clips left finely" => "クリップを少し左へ",
            "Nudge clips right finely" => "クリップを少し右へ",
            "Move clips to track above" => "クリップを上のトラックへ",
            "Move clips to track below" => "クリップを下のトラックへ",
            "Quantize selected notes" => "選択したノートをクオンタイズ 量子化",
            "Transpose notes up an octave" => "ノートを1オクターブ上げる",
            "Transpose notes down an octave" => "ノートを1オクターブ下げる",
            "Fold the piano roll" => "ピアノロールを折り畳む",
            "Fit to notes" => "ノートに合わせる",
            "Randomize" => "ランダム化",
            "Fit Modular nodes to view" => "モジュラーの全ノードを表示",
            "Bypass selected Modular device" => "モジュラーで選択したデバイスをバイパス",
            "Cancel gesture or clear selection" => "操作の中止または選択解除",
            "Cycle detail tabs" => "詳細タブを切り替え",
            "Group devices in a rack" => "デバイスをラックにまとめる",
            "Ungroup devices" => "デバイスのグループ解除",
            "Launch selected slot or scene" => "選択中のスロットまたはシーンを起動",
            "Rename selected slot or scene" => "選択中のスロットまたはシーンの名前を変更",
            "Split notes at playhead" => "再生位置でノートを分割",
            "Join notes" => "ノートを連結",
            "Reset panel size (Browser, Mixer or detail panel)" => {
                "パネルの大きさを初期化（ブラウザー、ミキサー、詳細）"
            }
            "Create linked copies" => "リンクされたコピーを作成",
            "Duplicate the selected clips" => "選択したクリップを複製",
            "Slip the source without moving the clip" => "クリップを動かさずに開始位置を変更",
            "Stretch an independent, non-looped clip" => "独立した非ループクリップを伸縮",
            "Piano roll" => "ピアノロール",
            "Clip tools" => "クリップツール",
            "Audio clip editor" => "オーディオクリップエディター",
            "Racks" => "ラック",
            "Command palette" => "コマンドパレット",
            "Navigation" => "移動",
            "Gamepad" => "ゲームパッド",
            "Open the track's devices" => "トラックのデバイスを開く",
            "Open the clip editor" => "クリップエディターを開く",
            "Resize track headers" => "トラックヘッダーの幅を変更",
            "Toggle loop playback" => "ループ再生を切り替え",
            "Move the loop or change its length" => "ループを移動、または長さを変更",
            "Open loop and selection commands" => "ループと選択範囲のコマンドを開く",
            "Set the count-in" => "カウントインを設定",
            "Loop the clip" => "クリップをループ",
            "Move clips to new tracks" => "クリップを新しいトラックへ移動",
            "Select a time range" => "時間範囲を選択",
            "Raise or lower the whole range, Shift for fine control" => {
                "範囲全体を上下に移動、Shift で微調整"
            }
            "Align the grid to audio" => "グリッドをオーディオに合わせる",
            "Zoom time around the pointer" => "ポインターを中心に時間軸を拡大・縮小",
            "Resize one track over its header, all tracks elsewhere" => {
                "ヘッダー上ではそのトラック、ほかの場所では全トラックの高さを変更"
            }
            "Select a range or toggle a track" => "範囲を選択、またはトラックの選択を切り替え",
            "Open commands for all selected tracks" => "選択した全トラックのコマンドを開く",
            "Select several returns to resize together" => "高さをまとめて変えるリターンを複数選択",
            "Resize selected tracks or returns" => "選択したトラックまたはリターンの高さを変更",
            "Resize all tracks" => "全トラックの高さを変更",
            "Resize that row" => "その行の高さを変更",
            "Set every track to that height" => "全トラックをその高さに設定",
            "Reset track height" => "トラックの高さを初期化",
            "Mark a section" => "セクションを作成",
            "Jump to the section or rename it" => "セクションへ移動、または名前を変更",
            "Move the section or open section commands" => "セクションを移動、またはコマンドを開く",
            "Move only the section marker" => "セクションの印だけを移動",
            "Resize the section by bars" => "セクションの長さを小節単位で変更",
            "Keep or discard the name, empty for an automatic name" => {
                "名前を確定または破棄、空欄なら自動の名前"
            }
            "Scroll or zoom the timeline" => "タイムラインをスクロールまたは拡大・縮小",
            "Fit the project" => "プロジェクト全体を表示",
            "Link its tracks for arming and clip edits" => {
                "録音待機とクリップ編集をグループ内のトラックで連動"
            }
            "Act on that clip or track alone" => "そのクリップまたはトラックだけを操作",
            "Take the clip as a sample" => "クリップをサンプルとして使う",
            "Ignore grid snap" => "グリッドに吸着しない",
            "Move a meter change" => "拍子の変更位置を移動",
            "Add a meter change or open its menu" => "拍子の変更を追加、またはメニューを開く",
            "Change the Arrangement grid" => "アレンジメントのグリッドを変更",
            "Move a slot or reorder scenes" => "スロットを移動、またはシーンを並べ替え",
            "Move between slots and scenes" => "スロットとシーンの間を移動",
            "Copy it to another slot" => "別のスロットへ複製",
            "Cancel the launch" => "起動を取り消し",
            "Edit the clip or create one in an empty slot" => {
                "クリップを編集、空のスロットなら作成"
            }
            "Rename the track" => "トラックの名前を変更",
            "Open track and scene commands" => "トラックとシーンのコマンドを開く",
            "Change note velocity" => "ノートのベロシティを変更",
            "Duplicate selected notes" => "選択したノートを複製",
            "Pan time and pitch" => "時間と音高の表示位置を移動",
            "Adjust velocity across selected notes" => "選択したノートのベロシティをまとめて調整",
            "Change start or length" => "開始位置または長さを変更",
            "Stretch the selected notes, Shift to leave the grid" => {
                "選択したノートを伸縮、Shift でグリッドに吸着しない"
            }
            "Add or delete a note" => "ノートを追加または削除",
            "Add a note when single click is set in Preferences" => {
                "環境設定でシングルクリックを選んでいればノートを追加"
            }
            "Move the new note, Shift for length, Ctrl for velocity" => {
                "新しいノートを移動、Shift で長さ、Ctrl でベロシティ"
            }
            "Resize the clip or change slot length" => "クリップの長さまたはスロットの長さを変更",
            "Seek or scrub in Arrangement" => "アレンジメントの再生位置を移動またはスクラブ",
            "Adjust velocity, Shift+click to extend selection" => {
                "ベロシティを調整、Shift+クリックで選択を追加"
            }
            "Reset velocity or open its menu" => "ベロシティを初期化、またはメニューを開く",
            "Draw expression or insert a point" => "エクスプレッションを描く、または点を挿入",
            "Set pitch bend range" => "ピッチベンドの範囲を設定",
            "Show or choose a controller lane" => "コントローラーレーンを表示または選択",
            "Add or remove a controller lane" => "コントローラーレーンを追加または削除",
            "Draw a curve or pedal block" => "カーブまたはペダルの区間を描く",
            "Resize a lane" => "レーンの高さを変更",
            "Choose the active clip" => "編集するクリップを選択",
            "Zoom pitch rows" => "音高の行を拡大・縮小",
            "Audition the pitch, Ctrl to select its notes" => {
                "その音高を試聴、Ctrl で同じ音高のノートを選択"
            }
            "Zoom rows, Shift to glide" => "行を拡大・縮小、Shift で音をなぞる",
            "Choose the secondary tool" => "副ツールを選択",
            "Bend or straighten a curve" => "カーブを曲げる、または直線に戻す",
            "Select envelope points" => "エンベロープの点を選択",
            "Add a point to the selection or toggle it" => "点を選択に追加、または選択を切り替え",
            "Move points, stretch time or scale values" => {
                "点を移動、時間を伸縮、または値を拡大・縮小"
            }
            "Hold one axis, move finely or ignore the grid" => {
                "軸を固定、微調整、またはグリッドに吸着しない"
            }
            "Open point and range commands" => "点と範囲のコマンドを開く",
            "Toggle a step or paint a row" => "ステップを切り替え、または行に塗る",
            "Toggle its accent" => "アクセントを切り替え",
            "Set step velocity" => "ステップのベロシティを設定",
            "Nudge step velocity" => "ステップのベロシティを少しずつ変更",
            "Audition or edit a row" => "行を試聴または編集",
            "Choose the step size" => "ステップの長さを選択",
            "Adjust attack, decay, sustain or release" => {
                "アタック、ディケイ、サステイン、リリースを調整"
            }
            "Bend an envelope stage" => "エンベロープの区間を曲げる",
            "Add a warp marker" => "ワープマーカーを追加",
            "Align audio or adjust segment tempo" => {
                "オーディオの位置を合わせる、または区間のテンポを調整"
            }
            "Select a range or toggle a device" => "範囲を選択、またはデバイスの選択を切り替え",
            "Select it for copy, cut, duplicate and delete" => {
                "コピー、カット、複製、削除の対象として選択"
            }
            "Remove the selected devices" => "選択したデバイスを削除",
            "Reorder devices or move them to another chain" => {
                "デバイスを並べ替え、または別のチェーンへ移動"
            }
            "Move it there, Alt to copy" => "そこへ移動、Alt で複製",
            "Open device commands" => "デバイスのコマンドを開く",
            "Scroll through devices" => "デバイスの列をスクロール",
            "Adjust the value, Shift for fine control" => "値を調整、Shift で微調整",
            "Type a value" => "値を入力",
            "Reset to default" => "初期値に戻す",
            "Parameter" => "パラメーター",
            "Attack" => "アタック",
            "Decay" => "ディケイ",
            "Sustain" => "サステイン",
            "Release" => "リリース",
            "Type or reset its value" => "値を入力、または初期値に戻す",
            "Set it, cancel it or move to the next value" => "確定、取り消し、または次の値へ移動",
            "Clear the route" => "接続を消去",
            "Audition or add a slice" => "スライスを試聴または追加",
            "Move or remove the marker" => "マーカーを移動または削除",
            "Zoom the sample" => "サンプルを拡大・縮小",
            "Add a band" => "バンドを追加",
            "Adjust Q" => "Q を調整",
            "Add a narrow band at the peak" => "ピークの位置に狭いバンドを追加",
            "Fine adjustment" => "微調整",
            "Adjust dynamic range" => "ダイナミクスの範囲を調整",
            "Select multiple bands" => "複数のバンドを選択",
            "Remove the selected bands" => "選択したバンドを削除",
            "Load the clip as a sample" => "クリップをサンプルとして読み込む",
            "Toggle the step, its accent or a quiet hit" => {
                "ステップ、アクセント、弱い打音を切り替え"
            }
            "Select and audition it" => "選択して試聴",
            "Remove its cables" => "つながっているケーブルを外す",
            "Set a chain's key or velocity range" => "チェーンのキーまたはベロシティの範囲を設定",
            "Preview the matching chains" => "該当するチェーンを確認",
            "Rename it" => "名前を変更",
            "Map a parameter" => "パラメーターを割り当て",
            "Move the device between chains" => "デバイスを別のチェーンへ移動",
            "Pan the canvas" => "表示位置を移動",
            "Connect compatible ports" => "対応する端子をつなぐ",
            "Set the track's output" => "トラックの出力先を設定",
            "Turn the send on" => "センドを有効にする",
            "Key the device from the track" => "そのトラックをデバイスのサイドチェーン入力にする",
            "Play the instrument from that track" => "そのトラックの MIDI で音源を鳴らす",
            "Modulate a parameter" => "パラメーターをモジュレーション",
            "Choose the parameter to modulate" => "モジュレーションするパラメーターを選択",
            "Show its route, then Delete to disconnect it" => {
                "接続の内容を表示、続けて Delete で切断"
            }
            "Disconnect one of its cables" => "つながっているケーブルを1本切断",
            "Open the selected folder or item" => "選択したフォルダーまたは項目を開く",
            "Replace the selected track's instrument" => "選択したトラックの音源を置き換え",
            "Create a track" => "トラックを作成",
            "Select and audition the next item with Auto on" => {
                "次の項目を選択、自動試聴がオンなら試聴"
            }
            "Play from the pointer" => "ポインターの位置から再生",
            "Play or stop the selected sample" => "選択したサンプルを再生または停止",
            "Step through the demo tracks" => "デモトラックを順に切り替え",
            "Switch the preview display" => "試聴の表示を切り替え",
            "Type the preview level" => "試聴の音量を入力",
            "Navigate results" => "検索結果を移動",
            "Apply or return to the previous view" => "適用、または前の表示に戻る",
            "Create a track for an instrument" => "音源用のトラックを作成",
            "Replace the selected device" => "選択したデバイスを置き換え",
            "Apply and keep the palette open" => "適用してパレットを開いたままにする",
            "Change the result filter" => "検索結果の絞り込みを変更",
            "Filter by category at the start of a query" => "検索語の先頭に付けて種類で絞り込む",
            "Operate the control assigned with MIDI Learn" => {
                "MIDI Learn で割り当てたコントロールを操作"
            }
            "Move the control assigned with MIDI Learn" => {
                "MIDI Learn で割り当てたコントロールを動かす"
            }
            "Open detail in its own window" => "詳細を別ウィンドウで表示",
            "MIDI Learn" => "MIDI学習",
            "MIDI Learn {0}" => "{0} を MIDI 学習",
            "Learn {0}" => "{0} を学習",
            "Add an audio effect" => "オーディオエフェクトを追加",
            "Add an audio effect: search the browser" => {
                "オーディオエフェクトを追加: ブラウザーで検索"
            }
            "Remove device" => "デバイスを削除",
            "Remove {0}" => "{0} を削除",
            "Output {0} on this device. Main plays on its first pair." => {
                "このデバイスでは出力 {0}。メインは最初のペアで鳴ります。"
            }
            "Sum bus {0}" => "合計バス {0}",
            "The version history or a copy beside this project keeps its previous files." => {
                "以前のファイルは、バージョン履歴か、プロジェクトの隣のコピーに残ります。"
            }
            "No track" => "トラックなし",
            "No device" => "デバイスなし",
            "Show device" => "デバイスを表示",
            "Device" => "デバイス",
            "Volume" => "音量",
            "Edit controller pages…" => "コントローラーのページを編集…",
            "Controller pages" => "コントローラーのページ",
            "Pages apply to every device of this type, in every project." => {
                "ページはこの種類のすべてのデバイスに、すべてのプロジェクトで適用されます。"
            }
            "The pages in this project could not be read, so they cannot be changed." => {
                "このプロジェクトのページを読み込めないため、変更できません。"
            }
            "Page" => "ページ",
            "Page name" => "ページ名",
            "Add page" => "ページを追加",
            "Remove page" => "ページを削除",
            "Move page up" => "ページを上へ",
            "Move page down" => "ページを下へ",
            "Reset pages" => "ページを初期状態に戻す",
            "Knob" => "つまみ",
            "Empty" => "なし",
            "Click to change what the controller knobs move." => {
                "クリックしてコントローラーのつまみの対象を変更します。"
            }
            "Freeze or unfreeze track" => "トラックをフリーズまたは解除",
            "No editable notes outside the active scale." => {
                "有効なスケールの外に編集可能なノートがありません。"
            }
            "Remove out-of-scale notes" => "スケール外のノートを削除",
            "Settings: Audio output and MIDI ports" => "設定：音声出力と MIDI ポート",
            "Command palette…" => "コマンドパレット…",
            "Settings: Shortcuts" => "設定：ショートカット",
            "Tool finished" => "ツールを実行しました",
            crate::FINISH_RECORDING => {
                "録音を終了してから、プロジェクトや再生位置を変更してください。"
            }
            crate::FINISH_DIALOG => "先にコンピューターのダイアログを閉じてください。",
            crate::FINISH_STRATA => "Strata の録音を終了してから、プロジェクトを変更してください。",
            "Finish recording before running this command." => {
                "録音を終了してから、このコマンドを実行してください。"
            }
            "Close the export result before running this command." => {
                "書き出し結果を閉じてから、このコマンドを実行してください。"
            }
            "Nothing to undo" => "取り消す操作がありません",
            "Nothing to redo" => "やり直す操作がありません",
            "Finish the automation recording before redoing a project edit." => {
                "オートメーションの録音を終了してから、操作をやり直してください。"
            }
            "Wait for the plug-in control move to finish and retry." => {
                "プラグインの操作が確定するまで待って、もう一度実行してください。"
            }
            "Show Arrangement to find the playhead." => {
                "アレンジを表示すると、再生ヘッドを確認できます。"
            }
            "Show Arrangement" => "アレンジを表示",
            "Show Session" => "セッションを表示",
            "Select previous scene" => "前のシーンを選択",
            "Select next scene" => "次のシーンを選択",
            "Select previous track" => "前のトラックを選択",
            "Select next track" => "次のトラックを選択",
            "Open the Session view first." => "先にセッション画面を開いてください。",
            "Show Modular" => "モジュラーを表示",
            "Settings: Updates" => "設定：アップデート",
            "In use" => "使用中",
            "Renderer details unavailable" => "描画器の詳細を取得できません",
            "Rendering" => "描画方式",
            "Checking graphics adapters…" => "描画アダプターを確認中…",
            "Vulkan (experimental)" => "Vulkan（試験的）",
            "With OpenGL, both use vertical sync." => "OpenGL では、どちらも垂直同期になります。",
            "Graphics card" => "グラフィックスカード",
            "Power saving" => "省電力",
            "High performance" => "高パフォーマンス",
            "Graphics card selection requires Automatic, ANGLE or Direct3D 12." => {
                "カードを選ぶには「自動」、ANGLE または Direct3D 12 を選択してください。"
            }
            "Require hardware-accelerated OpenGL" => "ハードウェアアクセラレーションを必須にする",
            "Software rendering (CPU)" => "ソフトウェア描画（CPU）",
            "Safe graphics uses CPU rendering for this launch." => {
                "セーフ起動では今回のみ CPU で描画します。"
            }
            "Default graphics failed to initialize. This run uses CPU rendering." => {
                "既定の描画方式を初期化できなかったため、今回は CPU で描画します。"
            }
            "Saved graphics settings failed to initialize. This run uses default graphics settings." => {
                "保存済みのグラフィックス設定で初期化できなかったため、今回は既定の設定を使います。"
            }
            "The previous start ended before its first frame. Graphics settings were reset to Automatic." => {
                "前回の起動で最初の描画を確認できなかったため、グラフィックス設定を自動に戻しました。"
            }
            "Graphics startup recovery is unavailable. This run uses default graphics settings." => {
                "グラフィックス起動時の復旧を利用できないため、今回は既定の設定を使います。"
            }
            "Choose new graphics settings and apply them before restarting." => {
                "グラフィックス設定を変更して適用し、再起動してください。"
            }
            "Use default graphics settings" => "既定のグラフィックス設定を使う",
            "Some graphics preferences could not be read. Defaults apply to those options." => {
                "読み込めなかったグラフィックス設定には既定値を使います。"
            }
            "Frame presentation" => "フレーム表示",
            "CPU rendering uses the system compositor." => "CPU 描画の表示は OS が制御します。",
            "This run requests vertical sync." => "この起動では垂直同期を要求しています。",
            "This run requests immediate presentation." => "この起動では即時表示を要求しています。",
            "This run requests low latency." => "この起動では低遅延を要求しています。",
            "This run requests compatibility mode." => "この起動では互換モードを要求しています。",
            "Low latency" => "低遅延",
            "Compatibility" => "互換モード",
            "Vertical sync (default)" => "垂直同期（既定）",
            "Immediate" => "即時表示",
            "Applies after restarting. The display driver controls swap timing." => {
                "再起動後に適用されます。表示のタイミングはディスプレイドライバーが制御します。"
            }
            "Show desktop frame rate" => "デスクトップのフレームレートを表示",
            "Could not save graphics settings" => "グラフィックス設定を保存できませんでした",
            "Show devices in the detached clip editor" => {
                "分離したクリップエディターにデバイスを表示"
            }
            "Editing" => "編集",
            "Session grid" => "セッショングリッド",
            "Scenes down" => "シーンを縦に並べる",
            "Scenes across" => "シーンを横に並べる",
            "More Session controls" => "その他のセッション操作",
            "Double length" => "長さを2倍にする",
            "Halve length" => "長さを半分にする",
            "Session Inspector" => "セッションインスペクター",
            "Input monitoring" => "入力モニター",
            "Auto" => "自動",
            "Select a scene or slot to inspect." => {
                "確認するシーンまたはスロットを選択してください。"
            }
            "Edit selection" => "選択項目を編集",
            "Add a note with" => "ノートを追加する操作",
            "Double click" => "ダブルクリック",
            "Single click" => "シングルクリック",
            "Label every note in the piano roll" => "ピアノロールのすべての鍵盤に音名を表示",
            "Open the detail panel when you select a track or clip" => {
                "トラックやクリップを選択したときに詳細パネルを開く"
            }
            "Fade audio clips when splitting" => "音声クリップの分割位置にフェードを追加",
            "Default instrument on new track" => "新しいトラックの既定の音源",
            "None (empty)" => "なし（空）",
            "Empty instrument track. Drop or pick an instrument." => {
                "空の音源トラックです。音源をドロップするか選んでください。"
            }
            "What a new instrument track starts with: Nota Volt ready to play, or an empty slot waiting for an instrument." => {
                "新しい音源トラックの始め方です。すぐ演奏できる Nota Volt を入れるか、音源を選ぶまで空にしておきます。"
            }
            "Maximum render workers" => "レンダリングの補助スレッド上限",
            "Off" => "オフ",
            "Auto adds workers when independent effects exceed the audio buffer time." => {
                "独立したエフェクトの処理がバッファの時間を超えると、必要に応じて補助スレッドを使います。"
            }
            "Lookahead for eligible audio tracks" => "対応する音声トラックを先読みする",
            "Lookahead uses background workers for audio clips in memory. Other tracks use live processing." => {
                "メモリ上の音声クリップをバックグラウンドで先読みし、それ以外のトラックは再生時に処理します。"
            }
            "Stream arrangement WAVs from disk" => "アレンジメントの WAV をディスクから読み込む",
            "Switch while stopped. This disconnects audio output. Warp, clip loops and Session audio require memory playback." => {
                "停止中に切り替えると出力を切断します。ワープ、クリップ内ループ、Session 音声はメモリ再生が必要です。"
            }
            "Appearance" => "外観",
            "Layout" => "レイアウト",
            "Browser" => "ブラウザー",
            "Detail panel" => "詳細パネル",
            "Detail panel tabs" => "詳細パネルのタブ",
            "Layout preview" => "レイアウトのプレビュー",
            "Show devices" => "デバイスを表示",
            "Pattern" => "パターン",
            "Icons" => "アイコン",
            "Text" => "テキスト",
            "Full width" => "全幅",
            "Under the main view" => "メインビューの下",
            "Devices are open in the detail panel." => {
                "デバイスは下部の詳細パネルに表示されています。"
            }
            "Track headers" => "トラックヘッダー",
            "Track headers on the right" => "トラックヘッダーを右側に表示",
            "Clip editor panel" => "クリップエディターパネル",
            "Left" => "左",
            "Right" => "右",
            "Center" => "中央",
            "Bottom" => "下部",
            "Reset browser width" => "ブラウザー幅をリセット",
            "Reset mixer height" => "ミキサーの高さをリセット",
            "Typed numbers are in dB by default. Add × to enter a multiplier." => {
                "入力時に単位を省略すると dB になります。倍率を入力するには末尾に × を付けます。"
            }
            "Reset clip editor height" => "クリップエディターの高さをリセット",
            "Look" => "外観スタイル",
            "Clips" => "クリップ",
            "Follow look" => "外観に合わせる",
            "Solid" => "単色",
            "Solid waveform" => "塗りつぶし波形",
            "Tinted" => "淡色",
            "Waveform" => "波形",
            "Smooth" => "滑らか",
            "Bars" => "バー",
            "Colour theme" => "配色テーマ",
            "Connections" => "接続",
            "GitHub for public theme submissions" => "テーマの公開投稿に使う GitHub アカウント",
            "Connect to GitHub" => "GitHub に接続",
            "Submit theme…" => "テーマを投稿…",
            "Review theme submission" => "テーマの投稿内容を確認",
            "This creates a public fork if needed, commits the theme and opens a pull request. Project files are excluded." => {
                "必要に応じて公開フォークを作り、テーマをコミットしてプルリクエストを作成します。プロジェクトファイルは送りません。"
            }
            "Preview public JSON" => "公開する JSON を確認",
            "I own this theme and agree to publish it." => {
                "自分が権利を持つテーマです。公開に同意します。"
            }
            "Open pull request" => "プルリクエストを作成",
            "Cancel submission" => "投稿をキャンセル",
            "Submitting the theme…" => "テーマを投稿しています…",
            "This theme ID is already published." => "このテーマ ID は公開済みです。",
            "View pull request" => "プルリクエストを表示",
            "The submission failed. Check the registry and your fork before retrying." => {
                "投稿できませんでした。レジストリと自分のフォークを確認してから再試行してください。"
            }
            "Could not prepare the theme for publication." => {
                "テーマの投稿データを作成できませんでした。"
            }
            "Disconnect" => "切断",
            "The device order fixes this connection." => "この接続はデバイスの並び順で決まります。",
            "Destination" => "送り先",
            "Send level %" => "センドの音量 %",
            "Automated" => "オートメーション中",
            "The track already sends to this return." => "このリターンにはすでに送っています。",
            "Sidechain source" => "サイドチェーンの送信元",
            "CV source" => "CV の送信元",
            "Copy code" => "コードをコピー",
            "Open GitHub" => "GitHub を開く",
            "Restore saved connection" => "保存した接続を復元",
            "Cancel connection" => "接続をキャンセル",
            "Retry removal" => "削除を再試行",
            "Set NDMS_GITHUB_CLIENT_ID to your OAuth app’s client ID and restart NDMS. Enable Device Flow in the app." => {
                "自分の OAuth アプリで Device Flow を有効にし、クライアント ID を NDMS_GITHUB_CLIENT_ID に設定して NDMS を再起動してください。"
            }
            "GitHub’s public_repo permission allows writes to public repositories. NDMS uses it only for theme submissions you approve." => {
                "GitHub の public_repo は公開リポジトリへの書き込みを許可します。NDMS は承認したテーマの投稿にだけ使います。"
            }
            "NDMS saves the connection in the system password store. Opening this page checks the saved account with GitHub." => {
                "接続は OS のパスワード保管庫に保存します。このページを開くと、保存したアカウントを GitHub に照会します。"
            }
            "No system password store. The connection lasts for this session only." => {
                "OS の保管庫がないため、接続は今回の起動中だけ有効です。"
            }
            "Enter this code on GitHub to approve the connection." => {
                "GitHub でこのコードを入力して接続を承認してください。"
            }
            "Requesting a code…" => "コードを取得しています…",
            "Checking the saved connection…" => "保存した接続を確認しています…",
            "Saving the connection…" => "接続を保存しています…",
            "Removing the saved connection…" => "保存した接続を削除しています…",
            "No saved connection was found." => "保存した接続が見つかりません。",
            "Could not read the saved connection from the system password store." => {
                "OS のパスワード保管庫から保存した接続を読み取れませんでした。"
            }
            "Could not remove the saved connection. It may still be available after restart." => {
                "保存した接続を削除できませんでした。再起動後も残っている可能性があります。"
            }
            "GitHub rejected the connection. Connect again." => {
                "GitHub が接続を拒否しました。再接続してください。"
            }
            "Approval was denied or the code expired." => {
                "承認が拒否されたか、コードの期限が切れました。"
            }
            "GitHub request failed. Try again." => {
                "GitHub と通信できませんでした。再試行してください。"
            }
            "Saved in the system password store." => "OS のパスワード保管庫に保存済みです。",
            "Connected for this session only. The password store is unavailable or refused the save." => {
                "保管庫に保存できなかったため、今回の起動中だけ接続します。"
            }
            "User themes" => "ユーザーテーマ",
            "User theme" => "ユーザーテーマ",
            "Duplicate" => "複製",
            "warning" | "warnings" => "件の警告",
            "Open themes folder" => "テーマフォルダーを開く",
            "Could not open themes folder" => "テーマフォルダーを開けませんでした",
            "Could not duplicate theme" => "テーマを複製できませんでした",
            "The theme copy was saved but could not be loaded" => {
                "複製したテーマを読み込めませんでした"
            }
            "Reload themes" => "テーマを再読み込み",
            "Theme files go in the Themes folder in NDMS’s data directory." => {
                "テーマファイルは NDMS のデータディレクトリ内の Themes フォルダーに置きます。"
            }
            "Some theme files could not be loaded" => "読み込めなかったテーマファイルがあります",
            "Using the built-in theme because this user theme is unavailable" => {
                "ユーザーテーマを利用できないため、組み込みテーマを表示しています"
            }
            "Dark" => "ダーク",
            "Light" => "ライト",
            "Follow system" => "システムに合わせる",
            "Accent" => "アクセント色",
            "Orange" => "オレンジ",
            "Lime" => "ライム",
            "Aqua" => "アクア",
            "Sky" => "スカイ",
            "Violet" => "バイオレット",
            "Magenta" => "マゼンタ",
            "Pink" => "ピンク",
            "Custom colour" => "カスタム色",
            "Hex colour" => "16 進カラーコード",
            "Interface scale" => "表示倍率",
            "Text size" => "文字サイズ",
            "Smaller" => "小",
            "Larger" => "大",
            "Largest" => "最大",
            "Outputs" => "出力",
            "Main, Cue and test tone" => "メイン、キューとテスト音",
            "CPU check" => "CPU チェック",
            "Measuring…" => "測定中…",
            "Average" => "平均",
            "Peak" => "ピーク",
            "Dropouts" => "音切れ",
            "Play test tone" => "テスト音を再生",
            "Stop tone" => "テスト音を停止",
            "Could not start the test tone." => "テスト音を再生できませんでした。",
            "Measure audio thread load and dropouts for 5 seconds." => {
                "音声処理の負荷と音切れを5秒間測定します。"
            }
            "Overloaded. Increase the buffer size." => "過負荷です。バッファを大きくしてください。",
            "Near the limit. Consider a larger buffer." => {
                "負荷が高めです。バッファを大きくすることをおすすめします。"
            }
            "Plenty of headroom." => "処理に余裕があります。",
            "Audio engine" => "オーディオエンジン",
            "Shortcuts" => "ショートカット",
            "Use three or six hexadecimal digits." => "16 進数 3 桁または 6 桁を入力してください。",
            "New look" => "新しい外観",
            "Custom accent" => "カスタム",
            "Drag in the spectrum or type a colour." => {
                "色の一覧をドラッグするか、色を入力してください。"
            }
            "Worn as is in every theme." => "どのテーマでもこの色のまま使います。",
            "Lightness adjusted in {0} to stay readable." => {
                "読みやすくするため、{0} で明るさを調整します。"
            }
            "Lightness adjusted slightly in every theme so it stays readable." => {
                "読みやすくするため、どのテーマでも明るさを少し調整します。"
            }
            "Pick a colour, not a grey — the accent has to read as a colour." => {
                "灰色ではなく、色を選んでください。アクセントは色として見える必要があります。"
            }
            "Too close to {0} in {1} — pick another colour. The accent stays as it was." => {
                "{1} の{0}と似すぎています。別の色を選んでください。アクセントは変わっていません。"
            }
            "No lightness keeps this readable in {0} — pick another colour. The accent stays as it was." => {
                "{0} では、明るさを変えても読みやすくなりません。別の色を選んでください。アクセントは変わっていません。"
            }
            "the record red" => "録音の赤",
            "mute" => "ミュートの色",
            "solo" => "ソロの色",
            "the meter green" => "メーターの緑",
            "Play the whole sample at full level" => "サンプル全体を最大音量で再生",
            "Resize Velocity" => "ベロシティの高さを変更",

            "General" => "一般",
            "Phrase lines" => "フレーズ区切り線",
            "Count-in" => "カウントイン",
            "1 bar" => "1 小節",
            "2 bars" => "2 小節",
            "4 bars" => "4 小節",
            "8 bars" => "8 小節",
            "16 bars" => "16 小節",
            "32 bars" => "32 小節",
            "Current" => "標準",
            "Classic" => "クラシック",
            "Language" => "表示言語",
            "Documentation" => "ドキュメント",
            "Load file…" => "ファイルを読み込む…",
            "Load translation file" => "翻訳ファイルを読み込む",
            "Remove translation" => "翻訳を削除",
            "Show available languages" => "利用できる言語を表示",
            "Refresh languages" => "言語一覧を更新",
            "Install" => "インストール",
            "Update translation" => "翻訳を更新",
            "Local translation file" => "ローカル翻訳ファイル",
            "Fetching available languages…" => "言語一覧を取得しています…",
            "Downloading translation…" => "翻訳をダウンロードしています…",
            "Downloading {0}…" => "{0} をダウンロードしています…",
            "Download {0}" => "{0} をダウンロード",
            "Could not download {0}. {1}" => "{0} をダウンロードできませんでした。{1}",
            "{0} is ready. Restart" => "{0} が利用できます。再起動",
            "Not now" => "今はしない",
            "The selected language is not in the catalog." => "選択した言語は一覧にありません。",
            "Automatic checks also look for translations and download your saved language if it is missing." => {
                "自動確認を有効にすると翻訳も確認し、保存した言語が未導入の場合はダウンロードします。"
            }
            "Finishing previous translation request…" => "前の翻訳リクエストを終了しています…",
            "No downloadable languages were found." => "ダウンロードできる言語が見つかりません。",
            "Could not reach the public translation catalog." => {
                "公開翻訳カタログに接続できませんでした。"
            }
            "The public translation catalog is invalid." => "公開翻訳カタログが無効です。",
            "This translation catalog format is unsupported." => {
                "この翻訳カタログの形式には対応していません。"
            }
            "The downloaded translation failed verification." => {
                "ダウンロードした翻訳を検証できませんでした。"
            }
            "Could not read the translation response within its size and time limits." => {
                "サイズまたは時間の上限内に翻訳を読み込めませんでした。"
            }
            "Could not start the translation request." => "翻訳の取得を開始できませんでした。",
            "Undo language changes" => "言語の変更を取り消す",
            "Apply and restart" => "適用して再起動",
            "Restart NDMS to apply the language everywhere." => {
                "再起動すると、画面全体に言語の変更が反映されます。"
            }
            "Language not installed. Using English." => {
                "未導入の言語のため、英語で表示しています。"
            }
            "Could not load translation." => "翻訳を読み込めませんでした。",
            "Missing translations appear in English." => "未翻訳の項目は英語で表示されます。",
            "Unused translations" => "未使用の翻訳",
            "Unused translations ({0})" | "Unused translation ({0})" => "未使用の翻訳 ({0})",
            "{0} · Language not installed. Using English." => {
                "{0} · 未導入の言語のため、英語で表示しています。"
            }
            "{0} · {1} translated · {2} unused" => "{0} · 翻訳率 {1} · 未使用 {2} 件",
            "translated labels" => "項目を翻訳済み",
            "Browser: Back" => "ブラウザーで戻る",
            "Browser: Forward" => "ブラウザーで進む",
            "Browser: Up" => "ブラウザーで上へ",
            "Browser: Edit path" => "ブラウザーでパスを編集",
            "Your tools" => "自分のツール",
            "Velocity wheel" => "ベロシティのホイール操作",
            "Step" => "ステップ",
            "Wheel up lowers velocity" => "上に回すとベロシティを下げる",
            "Hold Shift and scroll over a piano roll note." => {
                "ピアノロールのノート上で Shift キーを押しながらホイールを回します。"
            }
            "Keyboard shortcuts" => "キーボードショートカット",
            "Restore defaults" => "初期設定に戻す",
            "Apply" => "適用",
            "Cancel" => "キャンセル",
            "Press keys…" => "キーを入力…",
            "Already assigned to" => "割り当て済み",
            "Reserved shortcut" => "予約済みのキーです",
            "This key moves the selection here" => {
                "ここでは選択を動かすキーのため、割り当てられません"
            }
            "Assign Esc" => "Escを割り当てる",
            "Primary shortcut" => "主ショートカット",
            "Alternative shortcut" => "代替ショートカット",
            "Filter names or keys" => "名前またはキーで絞り込み",
            "Edited only" => "変更済みのみ",
            "Reset all shortcuts…" => "すべてのキー設定を初期化…",
            "Reset all shortcuts?" => "すべてのキー設定を初期化しますか？",
            "Reset" => "初期化",
            "Default" => "初期値",
            "Confirm" => "確定",
            "Clear" => "解除",
            "The same action already uses this key" => "この操作に同じキーが割り当てられています",
            "No matching shortcuts." => "一致するショートカットがありません。",
            "Text and list navigation" => "文字入力とリスト操作",
            "Move through controls / dismiss a dialog" => "操作項目を移動 / ダイアログを閉じる",
            "Navigate the file list / activate a row" => "ファイル一覧を移動 / 項目を開く",
            "Arrange or edit with the mouse" => "マウスで配置・編集",
            "Click / drag" => "クリック / ドラッグ",
            "New project" => "新規プロジェクト",
            "Open project…" => "プロジェクトを開く…",
            "Open…" => "開く…",
            "Open recent" => "最近の項目",
            "Import audio…" => "音声を読み込む…",
            "Save" => "保存",
            "Save as…" => "別名で保存…",
            "Save version as…" => "版を付けて保存…",
            "Save version with note…" => "メモ付きで版を保存…",
            "Save version" => "版を保存",
            "What changed in this version?" => "この版で何を変更しましたか？",
            "Version history…" => "版履歴…",
            "Export audio…" => "音声を書き出す…",
            "Crash recovery…" => "作業を復元…",
            "Quit NDMS" => "NDMS を終了",
            "Undo" => "取り消す",
            "Redo" => "やり直す",
            "Cut clip" => "クリップを切り取る",
            "Copy clip" => "クリップをコピー",
            "Clip copied" => "クリップをコピーしました",
            "Copy tracks" => "トラックをコピー",
            "Cut tracks" => "トラックを切り取る",
            "Paste tracks" => "トラックを貼り付ける",
            "Duplicate tracks" => "トラックを複製",
            "Delete tracks" => "トラックを削除",
            "Group tracks" => "トラックをグループ化",
            "Ungroup" => "グループ解除",
            "Remove from group" => "グループから外す",
            "{0} tracks" => "{0} トラック",
            "Show in Modular" => "モジュラーで表示",
            "Record input" => "録音入力",
            "Collapse browser" => "ブラウザーを折りたたむ",
            "Expand browser" => "ブラウザーを広げる",
            "Audio I/O setup…" => "オーディオ入出力の設定…",
            "Mono inputs" => "モノラル入力",
            "MIDI input" => "MIDI 入力",
            "All inputs" => "すべての入力",
            "No input" => "入力なし",
            "{count} ports" => "{count} 個のポート",
            "Ports and channels…" => "ポートとチャンネル…",
            "Channel" => "チャンネル",
            "All channels" => "すべてのチャンネル",
            "MPE controller? Pick All channels" => {
                "MPE コントローラーでは「すべてのチャンネル」を選びます"
            }
            "Automation lane" => "オートメーションレーン",
            "Delete group and its tracks" => "グループとそのトラックを削除",
            "Delete chain" => "チェーンを削除",
            "Save take settings" => "録音設定を保存",
            "Track color" => "トラックの色",
            "Automatic" => "自動",
            "Teal" => "青緑",
            "Blue" => "青",
            "Rose" => "ローズ",
            "Peach" => "ピーチ",
            "Olive" => "オリーブ",
            "Green" => "緑",
            "Coral" => "コーラル",
            "Tracks copied" => "トラックをコピーしました",
            "Could not copy tracks" => "トラックをコピーできませんでした",
            "The track selection changed." => "トラックの選択が変わりました。",
            "Select a track in the arrangement." => "アレンジメントでトラックを選択してください。",
            "Copy tracks before pasting." => "貼り付けるトラックを先にコピーしてください。",
            "Paste bounced audio" => "バウンスしたオーディオを貼り付ける",
            "Preparing bounce…" => "バウンスを準備中…",
            "Bouncing audio…" => "オーディオをバウンス中…",
            "Cancel bounce" => "バウンスをキャンセル",
            "Bounce cancelled" => "バウンスをキャンセルしました",
            "Could not paste bounced audio" => "バウンスしたオーディオを貼り付けられませんでした",
            "Pasted bounced audio" => "バウンスしたオーディオを貼り付けました",
            "The bounce worker stopped." => "バウンス処理が停止しました。",
            "The project changed before the bounce." => {
                "バウンス前にプロジェクトが変更されました。"
            }
            "The project changed during the bounce." => {
                "バウンス中にプロジェクトが変更されました。"
            }
            "The bounce selection is empty or too long." => "バウンスの範囲が空か、長すぎます。",
            "Select a time range on an audio or instrument track first." => {
                "オーディオまたは楽器トラック上で時間範囲を選択してください。"
            }
            "Select a time range on just one track." => "1トラックだけを範囲選択してください。",
            "Select an audio track for the bounced clip." => {
                "貼り付け先のオーディオトラックを選択してください。"
            }
            "Unfreeze the destination before pasting audio." => {
                "貼り付け先のフリーズを解除してください。"
            }
            "Paste at playhead" => "再生位置に貼り付ける",
            "Paste linked at playhead" => "再生位置にリンクして貼り付ける",
            "Consolidate clips" => "クリップを結合",
            "Consolidating clips…" => "クリップを結合しています…",
            "Clips consolidated" => "クリップを結合しました",
            "Could not consolidate clips" => "クリップを結合できませんでした",
            "Select arrangement clips or a time range to consolidate." => {
                "結合するクリップまたは時間範囲を選択してください。"
            }
            "The selection contains no clips to consolidate." => "選択範囲にクリップがありません。",
            "The project changed after the range was selected." => {
                "範囲の選択後にプロジェクトが変更されました。"
            }
            "The project changed while the clips were being rendered." => {
                "レンダー中にプロジェクトが変更されました。"
            }
            "Rename track…" => "トラック名を変更…",
            "Sample browser" => "素材ブラウザー",
            "Audio analysis…" => "音声解析…",
            "Downloads…" => "ダウンロード…",
            "Downloads" => "ダウンロード",
            "Open Downloads…" => "ダウンロードを開く…",
            "Plug-ins, sample packs, themes and skills" => {
                "プラグイン、サンプルパック、テーマ、スキル資料"
            }
            "Plug-ins you can install: {count}" => "導入できるプラグイン: {count} 件",
            "Load the plug-in catalog in Downloads to count the plug-ins you can install." => {
                "ダウンロードでプラグインのカタログを読み込むと、導入できる件数を表示します。"
            }
            "Apply or cancel these settings to use Downloads." => {
                "ダウンロードを使うには、この設定を適用するかキャンセルしてください。"
            }
            "Installing accepts the disk image's license agreement and opens the image." => {
                "導入すると、ディスクイメージの使用許諾に同意して展開します。"
            }
            "Items outside the plug-in that were not installed ({count}): {names}" => {
                "導入しなかったプラグイン以外の項目（{count} 件）: {names}"
            }
            "Catalog" => "カタログ",
            "Installed" => "インストール済み",
            "Built-in skills" => "同梱スキル資料",
            "Gamepads" => "ゲームパッド",
            "Performance MIDI inputs" => "演奏用 MIDI 入力",
            "Refresh MIDI inputs" => "MIDI 入力を更新",
            "Choose MIDI inputs in Settings…" => "設定で MIDI 入力を選択…",
            "Gamepad input enabled" => "ゲームパッド入力が有効です",
            "No physical MIDI inputs enabled." => "有効な物理 MIDI 入力はありません。",
            "Up to {limit} MIDI inputs can connect. Change the selection in Settings." => {
                "接続できる MIDI 入力は {limit} 台までです。設定で選択を変更できます。"
            }
            "Unavailable MIDI input" => "利用できない MIDI 入力",
            "Selected MIDI input" => "選択済みの MIDI 入力",
            "No MIDI inputs found." => "MIDI 入力が見つかりません。",
            "Play new MIDI inputs automatically" => "新しい MIDI 入力を自動で使う",
            "Switch an input off to stop listening to it." => "使わない入力はオフにしてください。",
            "Not connected ({limit} MIDI input limit)" => "未接続（MIDI 入力の上限は {limit} 台）",
            "Connected" => "接続済み",
            "Reserved by MIDI controller" => "MIDI コントローラーが使用中",
            "Waiting for connection" => "接続待ち",
            "Connection status shows live playback." => "接続状況はライブ演奏用の入力を示します。",
            "Connect audio output to play armed instrument tracks." => {
                "録音待機中のインストゥルメントトラックを演奏するには、オーディオ出力を接続します。"
            }
            "Enable MPE input" => "MPE 入力を有効にする",
            "Per-note bend range" => "ノートごとのベンド範囲",
            "semitones" => "半音",
            "Gamepad input is available on macOS." => "ゲームパッド入力は macOS で利用できます。",
            "Enable gamepad input" => "ゲームパッド入力を有効にする",
            "Gamepad input is off." => "ゲームパッド入力は無効です。",
            "Controller" => "コントローラー",
            "Last input" => "最後の入力",
            "Notes play on armed instrument tracks." => {
                "ノートは録音待機中の楽器トラックで発音します。"
            }
            "Use MIDI Learn to map buttons, sticks, or trigger travel. A mapped button drives its assigned control." => {
                "MIDI Learn でボタン、スティック、トリガーの移動量を割り当てられます。割り当て済みのボタンは対象のコントロールを操作します。"
            }
            "No gamepad connected." => "ゲームパッドが接続されていません。",
            "Face buttons" => "フェイスボタン",
            "Bumpers and triggers" => "バンパーとトリガー",
            "D-pad ↑ / ↓" => "十字キー ↑ / ↓",
            "D-pad ← / →" => "十字キー ← / →",
            "Octave ±1" => "オクターブ ±1",
            "Velocity ±10" => "ベロシティ ±10",
            "Downloads need an NDMS storage folder." => {
                "ダウンロードには NDMS の保存先が必要です。"
            }
            "Search built-in skills" => "同梱スキル資料を検索",
            "No matching built-in skills." => "一致する同梱スキル資料がありません。",
            "Preview" => "プレビュー",
            "Preview active skill" => "適用中のスキル資料をプレビュー",
            "Built-in reference from the Nota skill registry. Displayed as plain text." => {
                "Nota スキルレジストリの同梱資料です。プレーンテキストで表示します。"
            }
            "Installed package. Treat its contents as untrusted." => {
                "インストール済みパッケージです。信頼できない内容として扱ってください。"
            }
            "Preview shortened." => "プレビューの一部を省略しました。",
            "Assistant…" => "アシスタント…",
            "Scripts" => "スクリプト",
            "Show scripts" => "スクリプトを表示",
            "Assistant" => "アシスタント",
            "Close Scripts" => "スクリプトを閉じる",
            "Close Assistant" => "アシスタントを閉じる",
            "Reset Scripts and Assistant width" => "スクリプトとアシスタントの幅をリセット",
            "Reset Scripts and Assistant split" => "スクリプトとアシスタントの分割位置をリセット",
            "Devices" => "デバイス",
            "Mixer" => "ミキサー",
            "Inspector" => "詳細",
            "Return to the start" => "先頭に戻る",
            "Playback" | "Play" => "再生",
            "Pause" => "一時停止",
            "Play / Pause" => "再生 / 一時停止",
            "More transport controls" => "その他のトランスポート操作",
            "Launch quantization" => "起動クオンタイズ",
            "1 Bar" => "1小節",
            "2 Bars" => "2小節",
            "4 Bars" => "4小節",
            "8 Bars" => "8小節",
            "Playing" => "再生中",
            "Stop" => "停止",
            "Record" => "録音",
            "Zoom out" => "縮小",
            "Zoom in" => "拡大",
            "Grid" => "グリッド",
            "Clip editor grid" => "クリップエディターのグリッド",
            "Arrangement grid" => "アレンジのグリッド",
            "Snap off" => "スナップ無効",
            "Octave down" => "オクターブを下げる",
            "Octave up" => "オクターブを上げる",
            "Velocity down" => "ベロシティを下げる",
            "Velocity up" => "ベロシティを上げる",
            "Arrangement" => "アレンジ",
            "Session" => "セッション",
            "Modular" => "モジュラー",
            "Tracks" => "トラック",
            "Add audio track" => "音声トラックを追加",
            "Selection" => "選択項目",
            "Project" => "プロジェクト",
            "Issues" => "確認項目",
            "Unsaved" => "未保存",
            "Stop local MCP" => "ローカル MCP を停止",
            "Untitled" => "名称未設定",
            "Inputs" => "入力",
            "Audio input" => "オーディオ入力",
            "Refresh input devices" => "入力デバイスを更新",
            "Select a device" => "デバイスを選択",
            "System default" => "システムの既定",
            "Select an audio input device to configure its channels." => {
                "チャンネルを設定するオーディオ入力デバイスを選択してください。"
            }
            "Select or refresh an audio input device to configure its channels." => {
                "チャンネルを設定するには、オーディオ入力デバイスを選択するか更新してください。"
            }
            "Finish recording before changing input setup." => {
                "入力設定を変更する前に録音を終了してください。"
            }
            "Inputs play at full level. Turn your output down before you start." => {
                "入力はそのままの音量で鳴ります。始める前に出力の音量を下げてください。"
            }
            "Stereo pairs" => "ステレオペア",
            "Input name" => "入力名",
            "Stereo pair name" => "ステレオペア名",
            "Switched off" => "無効",
            "Unavailable on this device" => "このデバイスでは使用不可",
            "Audio output and MIDI ports" => "音声出力と MIDI ポート",
            "Audio format" => "音声フォーマット",
            "DSP monitor" => "DSP モニター",
            "DSP load" => "DSP 負荷",
            "DSP load history" => "DSP 負荷の履歴",
            "Overview" => "概要",
            "Processing breakdown" => "処理の内訳",
            "Live" => "計測中",
            "Paused" => "一時停止中",
            "Resume" => "再開",
            "Reset history" => "履歴をリセット",
            "History range" => "履歴の表示範囲",
            "Average DSP load" => "DSP 平均負荷",
            "Peak DSP load" => "DSP 最大負荷",
            "Audio dropouts" => "音切れ",
            "Estimated processing / buffer budget" => "推定処理時間 / バッファの制限時間",
            "Audio callback CPU (one logical CPU)" => {
                "音声コールバックの CPU 使用率（論理 CPU 1 基あたり）"
            }
            "Hosted plug-ins: underruns / late blocks" => "外部プラグイン：供給不足 / 遅延ブロック",
            "Disk streaming: underruns / read errors" => {
                "ディスクストリーミング：供給不足 / 読み込みエラー"
            }
            "Lookahead cache: hits / misses" => "先読みキャッシュ：ヒット / ミス",
            "Process CPU (one logical CPU)" => "プロセスの CPU 使用率（論理 CPU 1 基あたり）",
            "Estimated system memory usage" => "システムメモリ使用量の推定値",
            "Process resident memory" => "プロセスの常駐メモリ",
            "Logical CPU usage" => "論理 CPU ごとの使用率",
            "Physical core mapping unavailable" => "物理コアとの対応情報なし",
            "Core" => "コア",
            "Unavailable" => "計測値なし",
            "Audio settings…" => "音声設定…",
            "Buffer size" => "バッファサイズ",
            "Device default" => "デバイス既定",
            "Driver settings…" => "ドライバー設定…",
            "Sample rate and buffer size" => "サンプルレートとバッファサイズ",
            "Stop recording to change the buffer size." => {
                "録音を停止してからバッファサイズを変更してください。"
            }
            "Connect an audio output to change the buffer size." => {
                "音声出力を接続してからバッファサイズを変更してください。"
            }
            "Exclusive mode uses the device's own buffer." => {
                "排他モードではデバイスのバッファを使用します。"
            }
            "The ASIO driver controls the buffer size." => {
                "ASIO ドライバーがバッファサイズを管理します。"
            }
            "Audio dropouts since the device started. Click to reset." => {
                "デバイス起動以降の音切れ回数です。クリックしてリセットします。"
            }
            "Return to start" => "先頭に戻る",
            "Play needs a supported audio arrangement" => "再生には対応する音声アレンジが必要です",
            "Stop and rewind" => "停止して先頭に戻る",
            "Tempo" => "テンポ",
            "Tempo in BPM" => "テンポ（BPM）",
            "Time signature numerator" => "拍子の分子",
            "Time signature denominator" => "拍子の分母",
            "The time signature track controls this meter." => {
                "この拍子は拍子トラックで編集します。"
            }
            "Drag vertically or type a value" => "上下にドラッグするか、値を入力",
            "Switch between bars and time" => "小節表示と時間表示を切り替え",
            "bars" => "小節",
            "time" => "時間",
            "count-in" => "カウントイン",
            "Master" => "マスター",
            "Master volume" => "マスター音量",
            "Audio playback from disk or memory" => "ディスクまたはメモリからのオーディオ再生",
            "Project version history" => "プロジェクトの版履歴",
            "Options" => "オプション",
            "Choose…" => "選択…",
            "Playhead beat" => "再生位置の拍",
            "Hide mixer" => "ミキサーを隠す",
            "Slot settings" => "スロットの設定",
            "Reset XL editor height" => "XL エディターの高さをリセット",
            "Routing graph" => "ルーティング図",
            "Link tracks" => "トラックをリンク",
            "Group" => "グループ",
            "None" => "なし",
            "Clear input" => "入力を解除",
            "Selected device unavailable" => "選択したデバイスは利用できません",
            "Depth (cents)" => "深さ (セント)",
            "Depth (%)" => "深さ (%)",
            "MIDI CC" => "MIDI コントローラー",
            "Generate vibrato" => "ビブラートを生成",
            "Use −1 for per-note pitch. Choose a CC for an instrument that responds to a vibrato depth controller." => {
                "ノートごとのピッチには −1 を使います。ビブラート深さ CC に対応する音源には CC を選んでください。"
            }
            "Choose an unused continuous CC and non-overlapping notes in the active clip." => {
                "現在のクリップ内で重なっていないノートと、未使用の連続 CC を選んでください。"
            }
            "No eligible notes. Select a sustained, editable note with no existing bend." => {
                "対象のノートがありません。十分な長さがあり編集可能なノートを選んでください。"
            }
            "Move project to Trash?" => "プロジェクトをゴミ箱に移動しますか？",
            "You can restore the project from Project Trash in the Projects tab." => {
                "プロジェクトタブのプロジェクトのゴミ箱から復元できます。"
            }
            "Move to Trash" => "ゴミ箱に移動",
            "The project's time-signature markers could not be loaded." => {
                "プロジェクトの拍子マーカーを読み込めませんでした。"
            }
            "the project's time-signature markers could not be loaded and stay as saved" => {
                "プロジェクトの拍子マーカーを読み込めないため、保存された内容を保ちます。編集はできません。"
            }
            "Click" => "クリック",
            "Transport" => "トランスポート",
            "Auto-arm selected track" => "選択トラックを自動で録音待機",
            "MIDI loop recording mode" => "MIDIループ録音モード",
            "Switch MIDI loop recording mode" => "MIDIループ録音モードを切り替える",
            "Overdub" => "オーバーダブ",
            "Replace" => "置き換え",
            "Metronome" => "メトロノーム",
            "Metronome settings" => "メトロノーム設定",
            "Right-click to edit the click pattern" => "右クリックでクリックパターンを編集",
            "The meter region changed. Reopen the editor." => {
                "拍子区間が変わりました。設定を開き直してください。"
            }
            "Click pattern" => "クリックパターン",
            "Sounds" => "サウンド",
            "Pattern presets" => "パターンプリセット",
            "Clicks per bar" => "小節あたりのクリック数",
            "Add a click" => "クリックを追加",
            "Remove a click" => "クリックを減らす",
            "Strong" => "強",
            "Normal" => "通常",
            "Muted" => "消音",
            "Preset name" => "プリセット名",
            "Save preset" => "プリセットを保存",
            "Built-in click" => "内蔵クリック",
            "Choose audio file" => "オーディオファイルを選択",
            "Use the built-in click" => "内蔵クリックを使用",
            "A short audio file, up to 2 seconds." => {
                "2秒以内の短いオーディオファイルを選んでください。"
            }
            "Could not load the click sound." => "クリック音を読み込めませんでした。",
            "Stop preview" => "プレビューを停止",
            "4/4 · Common time" => "4/4 · 四拍子",
            "3/4 · Waltz" => "3/4 · ワルツ",
            "Tap tempo" => "タップテンポ",
            "Applies after recording" => "録音後に適用",
            "Applies when recording starts" => "録音の開始時に適用",
            "Discard and retry take" => "テイクを破棄して録り直す",
            "Tap the beat to set the tempo" => "拍に合わせてタップしてテンポを設定",
            "Automation" => "オートメーション",
            "Automation Record" => "オートメーション録音",
            "Undo palette insertion" => "パレットからの挿入を取り消す",
            "Record automation during playback" => "再生中のオートメーション操作を記録",
            "Start the selected inputs from the arrangement playhead" => {
                "アレンジメントの再生位置から、選択した入力の録音を開始"
            }
            "Tempo automation recording needs playback without count-in." => {
                "テンポの記録には、カウントイン以外の再生が必要です。"
            }
            "Toggle automation mode" => "オートメーションの表示を切り替え",
            "Re-enable automation" => "オートメーションを再有効化",
            "Beat" => "拍",
            "Add track" => "トラックを追加",
            "+ Instrument" => "+ 楽器",
            "+ Audio" => "+ オーディオ",
            "+ Return" => "+ リターン",
            "Instrument" => "楽器",
            "Plug-ins" => "プラグイン",
            "Plug-in scan folders" => "プラグインの検索フォルダー",
            "Open plug-in editor on insert" => "挿入時にプラグインのエディターを開く",
            "Save pictures of approved plug-in windows on track device cards" => {
                "承認済みプラグインの編集窓の画像をトラックの機器カードに保存"
            }
            "Applies to new editor sessions. Pictures may include private names or paths and are saved with the project and its history." => {
                "次に開く編集窓から適用します。画像には個人名やパスが写ることがあり、プロジェクトと履歴に保存されます。"
            }
            "Allow approved plug-ins to access your X11 display when inserted." => {
                "挿入時に承認済みのプラグインが X11 ディスプレイへアクセスすることを許可します。"
            }
            "Add folder…" => "フォルダーを追加…",
            "Remove scan folder" => "検索フォルダーを削除",
            "Choose a plug-in scan folder" => "プラグインの検索フォルダーを選択",
            "Restore scan defaults" => "既定の検索フォルダーを復元",
            "Checking previous plug-in scans…" => "過去の検査結果を照合中…",
            "Some previous plug-in scans could not be verified." => {
                "一部の検査結果を照合できませんでした。"
            }
            "Some plug-in scan results could not be saved." => {
                "一部の検査結果を保存できませんでした。"
            }
            "Previous failures skipped. Rescan to retry." => {
                "前回失敗した候補を除外しました。再スキャンで再試行できます。除外数"
            }
            "Find plug-in candidates" => "プラグインの候補を探す",
            "Cancel folder search" => "フォルダー検索をキャンセル",
            "The folder search was cancelled." => "フォルダー検索をキャンセルしました。",
            "Rescan retries failed scans of approved binaries. New or changed files require review." => {
                "再スキャンでは、承認後に検査が失敗した機器も再試行します。新規・変更済みの機器は確認が必要です。"
            }
            "Binaries included in rescan" => "再スキャンの対象",
            "Retry failed scan" => "失敗した検査を再試行",
            "Saved folders only" => "保存済みのフォルダー内のみ",
            "Manually selected" => "個別に選択",
            "All formats" => "すべての形式",
            "Search saved folders and rescan approved plug-ins" => {
                "保存済みフォルダーを検索して承認済みプラグインを再スキャン"
            }
            "Cancel approved scan" => "承認済みプラグインのスキャンをキャンセル",
            "Approved binaries checked" => "確認済みの承認済みバイナリー",
            "The approved plug-in scan was cancelled." => {
                "承認済みプラグインのスキャンをキャンセルしました。"
            }
            "The approved plug-in scan finished." => "承認済みプラグインのスキャンが完了しました。",
            "The approved plug-in scan stopped." => "承認済みプラグインのスキャンが停止しました。",
            "The scan log could not be saved." => "スキャンログを保存できませんでした。",
            "Refresh" => "再検査",
            "Refresh list" => "一覧を更新",
            "{name} needs {needed} of free space in your Samples folder, which has {free}." => {
                "「{name}」にはサンプルのフォルダーに {needed} の空き容量が必要です。空きは {free} です。"
            }
            "Catalog operation cancelled" => "ダウンロードの操作を取り消しました。",
            "Catalog store is busy" => "ダウンロードの保存先を別の処理が使用中です。",
            "Installed packages changed. Review the selection again." => {
                "導入済みの項目が変わりました。選択を確認し直してください。"
            }
            "Samples location changed. Review the selection again." => {
                "サンプルの保存先が変わりました。選択を確認し直してください。"
            }
            "The selected package cannot be acquired from this catalog" => {
                "選んだ項目は、この一覧から取得できません。"
            }
            "Asset size does not match the catalog" => "ダウンロードした大きさが一覧と違います。",
            "Asset SHA-256 does not match the catalog" => {
                "ダウンロードした内容が一覧の SHA-256 と違います。"
            }
            "Downloads worker stopped." => "ダウンロードの処理が停止しました。",
            "This list was saved on {time}." => "{time} に保存した一覧です。",
            "Could not reach the registry. This list was saved on {time}." => {
                "配布元に接続できません。{time} に保存した一覧を表示しています。"
            }
            "Refreshed" => "更新",
            "Removed" => "削除",
            "Failed" => "失敗",
            "Timed out" => "時間切れ",
            "The folder scan stopped." => "フォルダーの検索が停止しました。",
            "Some folders could not be searched within the scan limits." => {
                "一部のフォルダーを検索できませんでした。"
            }
            "No plug-in candidates found." => "プラグインの候補が見つかりませんでした。",
            "Review each binary before scanning it." => {
                "スキャン前に各バイナリーを確認してください。"
            }
            "Review binary" => "バイナリーを確認",
            "Audio Units on this Mac" => "この Mac の Audio Unit",
            "The Audio Units on this Mac could not be listed." => {
                "この Mac の Audio Unit を一覧にできませんでした。"
            }
            "No Audio Units found." => "Audio Unit が見つかりませんでした。",
            "Find an Audio Unit" => "Audio Unit を検索",
            "Review Audio Unit" => "Audio Unit を確認",
            "macOS supplies this Audio Unit." => "macOS に付属する Audio Unit です。",
            "An installed app supplies this Audio Unit. macOS runs it in a separate process." => {
                "インストール済みのアプリに含まれる Audio Unit です。macOS が別のプロセスで動かします。"
            }
            "This Audio Unit comes from a bundle that needs a review." => {
                "この Audio Unit を使うには、バンドルの確認が必要です。"
            }
            "NDMS could not find the bundle of this Audio Unit. Add its folder to the scan folders." => {
                "この Audio Unit のバンドルが見つかりません。保存先のフォルダーをスキャン対象に追加してください。"
            }
            "Approve this Audio Unit before loading its code." => {
                "この Audio Unit は、承認すると読み込めるようになります。"
            }
            "Open a project or wait for the current binary scan to finish." => {
                "プロジェクトを開くか、実行中のバイナリーのスキャンが完了するまでお待ちください。"
            }
            "Hidden plug-ins cannot be added. Saved projects can still use them." => {
                "非表示のプラグインは新規追加できません。保存済みのプロジェクトでは引き続き使えます。"
            }
            "Approved this session" => "今回承認済み",
            "Previous scans" => "以前の検査結果",
            "Review required" => "使用前に要確認",
            "Detected plug-ins" => "検出されたプラグイン",
            "No plug-ins detected." => "プラグインは検出されていません。",
            "Effect" => "エフェクト",
            "Unknown vendor" => "提供元不明",
            "Format priority" => "形式の優先順位",
            "Move up" => "上に移動",
            "Move down" => "下に移動",
            "Review duplicates" => "重複を確認",
            "No enabled duplicates to hide." => "非表示にできる重複プラグインはありません。",
            "Hide" => "非表示",
            "Keep" => "維持",
            "Hide reviewed duplicates" => "確認した重複を非表示にする",
            "Reviewed duplicates are hidden in this draft." => {
                "確認した重複を設定の下書きで非表示にしました。"
            }
            "The plug-in list changed. Review the updated list." => {
                "プラグイン一覧が変わりました。更新した一覧を確認してください。"
            }
            "Cancel review" => "重複の確認を取り消す",
            "Audio" => "オーディオ",
            "Return" => "リターン",
            "Recent" => "最近追加した楽器",
            "Follow" => "追従",
            "Follow paused" => "追従を一時停止中",
            "Show playhead" => "再生ヘッドを表示",
            "Resume following the playhead" => "再生ヘッドの追従を再開",
            "Fit" => "全体表示",
            "Fit project to timeline" => "タイムラインにプロジェクト全体を表示",
            "No tracks in this project" => "このプロジェクトにはトラックがありません",
            "Open a project" => "プロジェクトを開く",
            "Choose a Nota project bundle to view its arrangement and mix." => {
                "Nota プロジェクトを選ぶと、アレンジとミックスを表示できます。"
            }
            "Recent projects" => "最近のプロジェクト",
            "Show on startup" => "起動時に表示",
            "Show the start screen on startup" => "起動時に開始画面を表示",
            "Opening…" => "開いています…",
            "No recent projects" => "最近のプロジェクトはありません",
            "Project format" => "プロジェクト形式",
            "Arrangement clips" => "アレンジのクリップ",
            "Bundle" => "バンドル",
            "Clip editor" => "クリップエディター",
            "Close dock" => "ドックを閉じる",
            "Pop out" => "別ウィンドウで表示",
            "Open mixer in a separate window" => "ミキサーを別ウィンドウで開く",
            "Dock mixer" => "ミキサーをドックに戻す",
            "Mixer · NDMS" => "ミキサー · NDMS",
            "Audio export is in progress" => "音声を書き出し中です",
            "Cancel the export before leaving this project." => {
                "このプロジェクトを閉じるには、先に書き出しをキャンセルしてください。"
            }
            "Keep exporting" => "書き出しを続ける",
            "Cancel export and continue" => "書き出しを中止して続行",
            "Save your changes?" => "変更を保存しますか？",
            "Discard changes" => "変更を破棄",
            "Rename track" => "トラック名を変更",
            "Track name" => "トラック名",
            "Rename" => "名前を変更",
            "Recover an unsaved project" => "未保存のプロジェクトを復元",
            "NDMS saved a recovery copy before the last session ended." => {
                "前回の終了前に NDMS が復元用のコピーを保存しました。"
            }
            "Later" => "後で",
            "Dismiss snapshot" => "復元用コピーを破棄",
            "Recover as…" => "別名で復元…",
            "Save recovered project" => "復元したプロジェクトを保存",
            "Version history" => "版履歴",
            "Library" => "ライブラリ",
            "Record a version on save" => "保存時に版を記録する",
            "Existing versions stay unless you confirm removal. You can also remove them later in History options on a saved working copy." => {
                "削除を確認するまで既存の版は保持されます。保存済みの作業コピーでは、後から版履歴のオプションで削除できます。"
            }
            "Keep versions" => "版を残す",
            "Versions to remove" => "削除対象の版数",
            "Remove every version from this project, including starred versions and notes? The current song and audio will stay. A backup will keep the full history." => {
                "星付きの版とメモを含むすべての版をこのプロジェクトから削除しますか？ 現在の曲と音声素材は残ります。履歴全体はバックアップに保存します。"
            }
            "Remove all versions…" => "すべての版を削除…",
            "Remove all versions" => "すべての版を削除",
            "Removed all versions." => "すべての版を削除しました。",
            "Version recording is off." => "版の記録はオフです。",
            "No saved versions." => "保存済みの版はありません。",
            "History options" => "版履歴のオプション",
            "Remove unnamed versions…" => "名前のない版を削除…",
            "Remove selected versions…" => "選択した版を削除…",
            "Remove version…" => "版を削除…",
            "Remove name" => "名前を消す",
            "Remove note" => "メモを消す",
            "The current version will be kept." => "現在の版は保持されます。",
            "Remove these versions from the history? The current version and audio will be kept." => {
                "これらの版を履歴から削除しますか？ 現在の版と音声素材は保持されます。"
            }
            "Remove versions" => "版を削除",
            "versions selected" => "件の版を選択中",
            "Removed versions from history" => "選択した版を履歴から削除しました",
            "Could not remove versions" => "版を削除できませんでした",
            "The project changed. Reopen version history." => {
                "プロジェクトが変更されました。版履歴を開き直してください。"
            }
            "Saved version" => "保存済みの版",
            "Version" => "版",
            "Current version" => "現在の版",
            "Switch to this version…" => "この版に切り替える…",
            "Switch this project to the selected version? What the version history does not hold stays in a copy beside it." => {
                "このプロジェクトを選んだ版に切り替えますか？ 版履歴に残っていない内容は、同じ場所のコピーに残します。"
            }
            "Switched to" => "切り替えました:",
            "the version" => "版",
            "the version of" => "版",
            "First save" => "最初の保存",
            "Added" => "追加",
            "Edited" => "編集",
            "New audio" => "新しい音声素材",
            "Devices on" => "デバイスの変更",
            "Mix of" => "ミックスの変更",
            "Sections" => "セクション",
            "Freeze" => "フリーズ",
            "Modular layout" => "モジュラー配置",
            "Saved by a newer Nota." => "より新しい Nota で保存された版です。",
            "Copies beside the project" => "プロジェクトの隣にあるコピー",
            "Remove a replaced project or an earlier copy yourself when you no longer need it. NDMS never does." => {
                "置き換えたプロジェクトと以前のコピーは、NDMS が自動で消すことはありません。不要になったらご自身で削除してください。"
            }
            "Before a save" => "保存前の状態",
            "Replaced project" => "置き換えたプロジェクト",
            "Earlier copy or unfinished save" => "以前のコピー、または完了しなかった保存",
            "Replace this project?" => "このプロジェクトを置き換えますか？",
            "Another project is here. It will stay complete in a copy beside the new one." => {
                "ここには別のプロジェクトがあります。元の内容は、新しいプロジェクトの隣にコピーとしてすべて残ります。"
            }
            "The replaced project is in" => "置き換えたプロジェクトの保存先:",
            "A save did not finish" => "途中で止まった保存があります",
            "The save is now finished." => "保存を最後まで終えました。",
            "The save is now finished. The project as it was before that save is here:" => {
                "保存を最後まで終えました。保存する前の内容は次の場所にあります。"
            }
            "The project is as it was before that save." => {
                "プロジェクトを保存前の状態に戻しました。"
            }
            "The project is as it was before that save. What was being saved is here:" => {
                "プロジェクトを保存前の状態に戻しました。保存しようとした内容は次の場所にあります。"
            }
            "NDMS could not tell which folder is right, so it changed nothing. Look at these:" => {
                "どのフォルダーが正しいか判断できないため、何も変更していません。次の場所を確認してください。"
            }
            "Another program is saving this project. Open it again after that." => {
                "ほかのプログラムがこのプロジェクトを保存しています。終わってから開き直してください。"
            }
            "Switch version" => "切り替える",
            "Previous copy saved at" => "切り替え前のコピーの保存先",
            "Could not switch versions" => "版を切り替えられませんでした",
            "Starred only" => "スター付きのみ",
            "No starred versions." => "スター付きの版がありません。",
            "Parent version" => "親の版",
            "Edit annotations…" => "名前・メモを編集…",
            "Version name" => "版の名前",
            "Version note" => "版のメモ",
            "Star version" => "スターを付ける",
            "Unstar version" => "スターを外す",
            "Could not update version annotations" => "版の注釈を更新できませんでした",
            "Open copy…" => "コピーを開く…",
            "Close" => "閉じる",
            "Save version as a new project" => "版を新しいプロジェクトとして保存",
            "Export audio" => "音声を書き出す",
            "Stereo mix" => "ステレオミックス",
            "Track stems" => "トラック別ステム",
            "Format" => "形式",
            "Sample rate" => "サンプルレート",
            "Bitrate" => "ビットレート",
            "New folder name" => "新規フォルダー名",
            "Range" => "範囲",
            "Loop" => "ループ",
            "Full song" => "曲全体",
            "Start" => "開始",
            "Start beat" => "開始拍",
            "End" => "終了",
            "Custom" => "範囲を指定",
            "Use one-based bar.beat.sixteenth. Add a fraction to the sixteenth for finer positions. The end is excluded." => {
                "小節.拍.16分音符で指定します。各番号は 1 から始まります。細かい位置には 16 分音符の小数を追加できます。終了位置は含みません。"
            }
            "Enter a valid bar and beat." => "有効な小節と拍を入力してください。",
            "End must be after start." => "終了を開始より後にしてください。",
            "Estimated output" => "書き出しの見積もり",
            "one file per track" => "トラックごとに 1 ファイル",
            "one file" => "1 ファイル",
            "Normalize to −1 dBTP" => "−1 dBTP にノーマライズ",
            "Add a one-bar tail" => "末尾に 1 小節追加",
            "Apply TPDF dither" => "TPDF ディザを適用",
            "Choose destination…" => "保存先を選択…",
            "Enter a valid range and folder name." => {
                "有効な範囲とフォルダー名を指定してください。"
            }
            "Select a track or clip in the arrangement." => {
                "アレンジでトラックまたはクリップを選択してください。"
            }
            "Open clip editor" => "クリップエディターを開く",
            "Clip" => "クリップ",
            "Track" => "トラック",
            "Length" => "長さ",
            "Audio source" => "音声ソース",
            "MIDI notes" => "MIDI ノート",
            "Clip deactivated" => "クリップは無効です",
            "Gain" => "ゲイン",
            "Pan" => "パン",
            "Approved Audio Unit processing is active." => {
                "承認済みの Audio Unit で処理しています。"
            }
            "Playback unavailable" => "再生できません",
            "Checking media and playback compatibility…" => "メディアと再生互換性を確認中…",
            "No problems found in this project." => {
                "このプロジェクトに問題は見つかりませんでした。"
            }
            "View audio output and MIDI ports" => "音声出力と MIDI ポートを表示",
            "Import SF2 or SFZ instrument…" => "SF2 または SFZ 音源を読み込む…",
            "Choose an instrument in the browser" => "ブラウザーから音源を選択",
            "Drop an instrument here, or press to browse instruments" => {
                "ここに音源をドロップするか、押してブラウザーから選択"
            }
            "Copy to track…" => "別のトラックへコピー…",
            "Local MCP · Running" => "ローカル MCP · 実行中",
            "Local MCP…" => "ローカル MCP…",
            "Theme, scale, text and waveforms" => "テーマ、拡大率、文字、波形",
            "Where panels sit in the main window" => "メインウィンドウのパネル配置",
            "The language of menus and panels" => "メニューとパネルの言語",
            "How NDMS draws its windows" => "ウィンドウの描画方式",
            "Piano roll, arrangement, Session and the detail panel" => {
                "ピアノロール、アレンジ、セッション、詳細パネル"
            }
            "Content folders and version history" => "コンテンツのフォルダーと版履歴",
            "Where NDMS keeps its files" => "NDMS のファイルの保存先",
            "No folder is available, so nothing is kept between launches." => {
                "使えるフォルダーがないため、次の起動まで何も残りません。"
            }
            "Logs" => "ログ",
            "Autosaves and crash recovery" => "自動保存と復旧",
            "Unfinished recordings" => "途中で終わった録音",
            "Show in {manager}" => "{manager} で表示",
            "To keep all of these elsewhere, start NDMS with {variable} set to that folder." => {
                "別の場所にまとめて移すには、{variable} にそのフォルダーを指定して NDMS を起動します。"
            }
            "Customize keyboard shortcuts" => "キーボードショートカットの設定",
            "Output format, CPU check and audio playback" => {
                "出力形式、CPU チェックとオーディオ再生"
            }
            "Choose and name recording inputs" => "録音入力の選択と名前の設定",
            "MIDI input ports and per-note expression" => "MIDI 入力ポートとノートごとの表現",
            "Controllers" => "コントローラー",
            "Open profiles folder" => "プロファイルフォルダーを開く",
            "Play notes or drive mapped controls" => "ノートの演奏や割り当てた操作",
            "Plug-in folders, scanning and visibility" => "プラグインのフォルダー、スキャン、表示",
            "Phones and tablets on this network" => {
                "このネットワーク上のスマートフォンやタブレット"
            }
            "Let an AI assistant work in NDMS" => "AI アシスタントによる NDMS の操作",
            "Remote control" => "リモート操作",
            "Remote" => "リモート",
            "AI control (MCP)" => "AI 操作 (MCP)",
            "Assistant model" => "アシスタントのモデル",
            "A language model behind the Assistant panel" => "アシスタントパネルで使う言語モデル",
            "The Assistant answers by quoting the manual. Connect a model server — Ollama, LM Studio or any OpenAI-compatible one — to get written answers." => {
                "アシスタントはマニュアルを引用して答えます。文章で答えさせるには、Ollama、LM Studio などの OpenAI 互換サーバーに接続してください。"
            }
            "Copy MCP client JSON" => "MCP クライアント設定 JSON をコピー",
            "Start the server to copy the automatically selected port." => {
                "自動選択されたポートをコピーするにはサーバーを起動してください。"
            }
            "MCP is set to start with NDMS, but it is not running." => {
                "MCP は NDMS と一緒に起動する設定ですが、停止しています。"
            }
            "Turn off MCP" => "MCP をオフにする",
            "It stays on for each project you open and starts with NDMS until you stop it. Optional access is granted again each time." => {
                "停止するまで、開いたプロジェクトごとに起動し、NDMS の起動時にも再開します。追加の許可は毎回設定し直してください。"
            }
            "Remote Control · Running" => "リモート操作 · 実行中",
            "Remote Control…" => "リモート操作…",
            "Undone from a phone" => "スマートフォンから元に戻しました",
            "Remote is on. Open it to pair a phone." => {
                "リモートは有効です。開いてスマートフォンを登録してください。"
            }
            "1 phone connected" => "スマートフォン 1 台が接続中",
            "{0} phones connected" => "スマートフォン {0} 台が接続中",
            "Played from a phone by {names}" => "スマートフォンで演奏中: {names}",
            "Cancelling…" => "キャンセル中…",
            "Freeze track" => "トラックをフリーズ",
            "Freeze {0} tracks" => "{0} トラックをフリーズ",
            "Live freeze" => "ライブフリーズ",
            "Confirm linked tracks" => "リンクされたトラックを確認",
            "This older project linked tracks by position. Check both tracks before continuing." => {
                "この旧形式のプロジェクトはトラックを位置でリンクしています。続行する前に両方のトラックを確認してください。"
            }
            "Source track" => "フリーズ元トラック",
            "Bounced track" => "フリーズ音声トラック",
            "Delete the bounced track and reactivate the source track." => {
                "フリーズ音声トラックを削除し、フリーズ元トラックを有効にします。"
            }
            "Delete bounced track" => "フリーズ音声トラックを削除",
            "Replace all audio clips on the bounced track with a new render of the source track." => {
                "フリーズ元トラックを再レンダリングし、フリーズ音声トラックのすべてのオーディオクリップを置き換えます。"
            }
            "Replace bounced audio" => "フリーズ音声を置き換え",
            "Delete the source track and keep the bounced audio." => {
                "フリーズ元トラックを削除し、フリーズ音声を残します。"
            }
            "Source asleep" => "フリーズ元は休止中",
            "Editing source" => "フリーズ元を編集中",
            "Bounce active" => "フリーズ音声が有効",
            "Bounce on hold" => "フリーズ音声は休止中",
            "Edit source" => "フリーズ元を編集",
            "Done (re-freeze)" => "完了して再フリーズ",
            "Discard" => "破棄",
            "Flatten" => "一体化",
            "Flatten track" => "トラックを一体化",
            "Confirm flatten" => "一体化を確定",
            "Flatten keeps the rendered audio and removes the original source. You can undo this edit." => {
                "一体化するとレンダリング済みのオーディオが残り、元のトラックが削除されます。この操作は取り消せます。"
            }
            "Stop playback before flattening a track." => {
                "トラックを一体化する前に再生を停止してください。"
            }
            "Live freeze and flatten require arrangement-only playback without track inputs, sidechains, or cross-track modulation." => {
                "ライブフリーズと一体化は、トラック入力、サイドチェイン、トラック間モジュレーションを使用しないアレンジメント再生に対応しています。"
            }
            "Live freeze and flatten do not support automated mixer controls." => {
                "ミキサーがオートメーションされているトラックでは、ライブフリーズと一体化は使用できません。"
            }
            "Track unfrozen" => "トラックのフリーズを解除しました",
            "Editing the live freeze source" => "ライブフリーズ元を編集中",
            "Restored the previous bounce" => "前回のレンダリング結果に戻しました",
            "Could not change freeze state" => "フリーズ状態を変更できませんでした",
            "Could not flatten track" => "トラックを一体化できませんでした",
            "Flattening track…" => "トラックを一体化しています…",
            "Track flattened to audio" => "トラックをオーディオに一体化しました",
            "Track live frozen" => "トラックをライブフリーズしました",
            "Track re-frozen" => "トラックを再フリーズしました",
            "Unfreeze track" => "トラックのフリーズを解除",
            "Unfreeze {0} tracks" => "{0} トラックのフリーズを解除",
            "Frozen" => "フリーズ済み",
            "Tracks frozen" => "トラックをフリーズしました",
            "Tracks unfrozen" => "トラックのフリーズを解除しました",
            "Freezing tracks…" => "トラックをフリーズ中…",
            "Preparing track freeze…" => "フリーズを準備中…",
            "Rendering track" => "レンダリング中のトラック",
            "Cancel freeze" => "フリーズをキャンセル",
            "Track freeze cancelled" => "フリーズをキャンセルしました",
            "Could not freeze tracks" => "トラックをフリーズできませんでした",
            "Could not unfreeze tracks" => "トラックのフリーズを解除できませんでした",
            "The freeze worker stopped." => "フリーズ処理が停止しました。",
            "The project changed before the freeze edit." => {
                "フリーズの操作前にプロジェクトが変更されました。"
            }
            "The project changed while tracks were being frozen." => {
                "フリーズ中にプロジェクトが変更されました。"
            }
            "The selected tracks cannot change freeze state." => {
                "選択したトラックのフリーズ状態を変更できません。"
            }
            "Finish recording before changing freeze state." => {
                "フリーズ状態を変更するには録音を終了してください。"
            }
            "Stop playback before rendering tracks." => {
                "トラックをレンダリングするには再生を停止してください。"
            }
            "Another operation is in progress." => "別の処理を実行中です。",
            "Waiting for the arrangement to load…" => "アレンジメントの読み込み中…",
            "There are no arrangement clips to freeze." => {
                "アレンジメントにフリーズ対象のクリップがありません。"
            }
            "The arrangement is too long to freeze." => {
                "アレンジメントが長すぎるためフリーズできません。"
            }
            "Approve active hosted plug-ins before rendering this track." => {
                "レンダリングするには、有効なプラグインを承認してください。"
            }
            "Approve active Custom DSP before rendering this track." => {
                "レンダリングするには、有効な Custom DSP を承認してください。"
            }
            "A rack on this track could not be read." => {
                "このトラックのラックを読み込めませんでした。"
            }
            "Approve active rack plug-ins and disable unsupported devices before rendering." => {
                "ラック内の有効なプラグインを承認し、未対応のデバイスは無効にしてください。"
            }
            "Offline plug-in rendering is unavailable on this platform." => {
                "このプラットフォームではプラグインのオフラインレンダリングができません。"
            }
            "Cancel export" => "書き出しをキャンセル",
            "Replace existing file?" => "既存のファイルを置き換えますか？",
            "Preparing export…" => "書き出しを準備中…",
            "Rendering audio…" => "音声をレンダリング中…",
            "Measuring audio peaks…" => "音声のピークを測定中…",
            "Encoding audio…" => "音声をエンコード中…",
            "Rendering stem" => "レンダリング中のステム",
            "Finishing export…" => "書き出しを完了中…",
            "Exporting audio…" => "音声を書き出し中…",
            "Exporting stems…" => "ステムを書き出し中…",
            "Could not export audio" => "音声を書き出せませんでした",
            "Retry" => "再試行",
            "Processing…" => "処理中…",
            "Importing audio…" => "音声を読み込み中…",
            "Audio conversion is in progress" => "音声を変換中です",
            "Converting audio" => "音声を変換中",
            "Analyzing audio" => "音声を解析中",
            "Checking SHA-256" => "SHA-256 を確認中",
            "Preparing audio" => "音声を準備中",
            "Running the model" => "モデルを実行中",
            "Preparing results" => "結果を準備中",
            "Comparing samples" => "サンプルを比較中",
            "Cancel operation" => "処理をキャンセル",
            "Save a new .nota bundle" => "新しい .nota バンドルを保存",
            "Open a .nota bundle" => ".nota バンドルを開く",
            "A WAV export is in progress" => "WAV を書き出し中です",
            "Export needs a supported audio arrangement" => {
                "書き出しには対応する音声アレンジが必要です"
            }
            "Playback unavailable for this project" => "このプロジェクトは再生できません",
            "Preparing the audio graph…" => "音声処理を準備中…",
            "Playing with approved plug-ins" => "承認済みのプラグインで再生中",
            "Checking project media…" => "プロジェクトのメディアを確認中…",
            "Updating playback…" => "再生データを更新中…",
            "Unsaved changes" => "未保存の変更",
            "Ready" => "準備完了",
            "No project open" => "プロジェクトが開かれていません",
            "Note C4" => "ノート C4",
            "Note C♯4" => "ノート C♯4",
            "Note D4" => "ノート D4",
            "Note D♯4" => "ノート D♯4",
            "Note E4" => "ノート E4",
            "Note F4" => "ノート F4",
            "Note F♯4" => "ノート F♯4",
            "Note G4" => "ノート G4",
            "Note G♯4" => "ノート G♯4",
            "Note A4" => "ノート A4",
            "Note A♯4" => "ノート A♯4",
            "Note B4" => "ノート B4",
            "Note C5" => "ノート C5",
            "Launch · immediate" => "起動 · 即時",
            "Follow on" => "フォロー有効",
            "Follow off" => "フォロー無効",
            "Record · open" => "録音 · 長さ未指定",
            "Return to Arrangement" => "アレンジに戻る",
            "Legato" => "レガート",
            "Select next scene on launch" => "起動時に次のシーンを選ぶ",
            "Show I/O" => "I/O を表示",
            "Show sends" => "センドを表示",
            "Show mixer section" => "ミキサー欄を表示",
            "Sends" => "センド",
            "Input" => "入力",
            "In {0}" => "入力 {0}",
            "In {0}/{1}" => "入力 {0}/{1}",
            "Output" => "出力",
            "Disconnected" => "未接続",
            "Mute" => "ミュート",
            "Solo" => "ソロ",
            "Start at the position of the clip that was playing on this track." => {
                "このトラックで再生中だったクリップの位置から始めます。"
            }
            "Velocity" => "ベロシティ",
            "How far the launch velocity sets the clip's level, in percent." => {
                "起動時のベロシティを音量に反映する割合です。"
            }
            "Return this track to the Arrangement" => "このトラックをアレンジに戻す",
            "Stop All" => "すべて停止",
            "Queue stops for all Session tracks." => "セッションの全トラックの停止を予約します。",
            "New scene" => "シーンを追加",
            "Session settings…" => "セッション設定…",
            "Start playback" => "再生を開始",
            "Start playback to launch Session clips." => {
                "セッションのクリップを起動するには再生を開始してください。"
            }
            "Waiting for the revised audio graph." => "更新した音声処理の準備中です。",
            "Stop Session recording" => "セッション録音を停止",
            "Record Session…" => "セッションを録音…",
            "This project has no scenes." => "このプロジェクトにはシーンがありません。",
            "Scene" => "シーン",
            "Select a track to edit its routing." => {
                "ルーティングを編集するトラックを選択してください。"
            }
            "Close editor" => "エディターを閉じる",
            "The project changed. Close this editor and reopen the current item." => {
                "プロジェクトが変更されました。このエディターを閉じて、対象を開き直してください。"
            }
            "Stop Session recording before editing." => {
                "編集するには先にセッション録音を停止してください。"
            }
            "Session settings" => "セッション設定",
            "Open a Nota project" => "Nota プロジェクトを開く",
            "Save project as" => "プロジェクトを別名で保存",
            "Export mix" => "ミックスを書き出す",
            "Choose a parent folder for the stems" => "ステムの保存先フォルダーを選択",
            _ => browser_text::japanese(english).unwrap_or(english),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct McpListenerPreferences {
    pub(crate) port: u16,
    pub(crate) toolsets: String,
    /// The port in use while the user leaves the server on, so it returns where clients expect
    /// it even when `port` is zero. Settings saved before this existed stay off.
    #[serde(default)]
    pub(crate) keep_on: Option<u16>,
}

impl Default for McpListenerPreferences {
    /// The port and the closed state of Nota `Settings.McpPort`, and the whole catalog that its
    /// server offers without a selection (McpToolsets.cs:39-43).
    fn default() -> Self {
        Self {
            port: 3900,
            toolsets: "all".into(),
            keep_on: None,
        }
    }
}

/// Remote on this computer. Private network access is approved for each start, so it is not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct RemoteListenerPreferences {
    pub(crate) port: u16,
    pub(crate) keep_on: Option<u16>,
    /// The port in use at the last start, tried first when `port` is zero.
    pub(crate) last: Option<u16>,
    /// Whether phones with Control may start a take. Settings without it say no.
    pub(crate) phones_record: bool,
}

impl Default for RemoteListenerPreferences {
    /// The port and the closed state of Nota `Settings.RemotePort`.
    fn default() -> Self {
        Self {
            port: 7788,
            keep_on: None,
            last: None,
            phones_record: false,
        }
    }
}

impl RemoteListenerPreferences {
    /// The port the user asked for and the address the listener got.
    pub(crate) fn started(port: u16, address: std::net::SocketAddr) -> Self {
        Self {
            port,
            keep_on: address.ip().is_loopback().then_some(address.port()),
            last: Some(address.port()),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum SessionGridOrientation {
    #[default]
    Down,
    Across,
}

impl SessionGridOrientation {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Down => "Scenes down",
            Self::Across => "Scenes across",
        }
    }

    pub(crate) fn turned(self) -> Self {
        match self {
            Self::Down => Self::Across,
            Self::Across => Self::Down,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum MpeBendRange {
    Semitones12 = 12,
    Semitones24 = 24,
    #[default]
    Semitones48 = 48,
    Semitones96 = 96,
}

impl MpeBendRange {
    pub(crate) fn semitones(self) -> u8 {
        self as u8
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct MpeInputPreferences {
    pub(crate) enabled: bool,
    pub(crate) bend_range: MpeBendRange,
}

impl Default for MpeInputPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            bend_range: MpeBendRange::default(),
        }
    }
}

/// What the Appearance page sets. It keeps each choice as it is made, like Nota
/// (PreferencesWindow.cs:1008-1298). The other pages wait for Apply.
#[derive(Clone, PartialEq)]
pub(crate) struct AppearanceChoices {
    classic: bool,
    appearance: theme::Appearance,
    user_dark_theme: Option<String>,
    user_light_theme: Option<String>,
    phrase_bars: crate::edit_grid::PhraseBars,
    detail_tab_text: bool,
    show_menu_bar: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub language: Language,
    #[serde(skip_serializing_if = "translations::Packs::is_empty")]
    translations: translations::Packs,
    #[serde(skip)]
    startup_language_override: Option<Translation>,
    pub(crate) last_seen_version: Option<String>,
    pub(crate) automatic_update_checks: bool,
    pub(crate) last_update_check: Option<i64>,
    pub classic: bool,
    pub(crate) appearance: theme::Appearance,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_dark_theme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_light_theme: Option<String>,
    pub stream_wav: bool,
    pub(crate) record_version_history: bool,
    pub lookahead: bool,
    pub render_workers: Option<usize>,
    pub piano_roll_single_click_adds_note: bool,
    pub piano_roll_label_all_notes: bool,
    pub(crate) piano_roll_velocity_wheel_reversed: bool,
    pub(crate) detached_clip_show_devices: bool,
    pub fade_audio_on_split: bool,
    pub(crate) starting_instrument: StartingInstrument,
    pub open_detail_on_select: bool,
    pub(crate) detail_tab_text: bool,
    pub(crate) show_menu_bar: bool,
    pub(crate) show_welcome_on_startup: bool,
    pub(crate) show_graphics_fps: bool,
    // The graphics preferences are loaded separately before eframe initializes.
    #[serde(skip)]
    graphics_options: graphics::Options,
    pub arrangement_show_sections: bool,
    pub arrangement_show_overview: bool,
    pub arrangement_clip_names: crate::arrangement::ClipNames,
    pub arrangement_show_meter_track: bool,
    pub transport_show_time: bool,
    pub(crate) arm_on_select: bool,
    pub(crate) midi_mpe: MpeInputPreferences,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    performance_midi_inputs: BTreeSet<i32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    performance_midi_input_priority: Vec<i32>,
    // As in Nota (io/AudioSessionManager.cpp:499-502), only the inputs that were switched off are
    // remembered, and every other one plays. Settings from before this rule lack the second field.
    // They keep the inputs that were chosen, and no others.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    disabled_midi_inputs: BTreeSet<i32>,
    #[serde(default)]
    play_new_midi_inputs: bool,
    #[cfg(test)]
    #[serde(skip)]
    pub(crate) synthetic_midi: bool,
    // Live inventory is shared with the draft and never restored from saved preferences.
    #[serde(skip)]
    midi_inventory: Option<Arc<MidiSnapshot>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) audio_input_setups: BTreeMap<String, input_setup::InputSetup>,
    #[cfg(test)]
    #[serde(skip)]
    pub(crate) synthetic_gamepads: bool,
    pub(crate) gamepad_enabled: bool,
    pub(crate) gamepad_octave: i8,
    pub(crate) count_in_bars: u8,
    pub(crate) session_grid: SessionGridOrientation,
    pub(crate) session_inspector: bool,
    pub(crate) dock_placement: crate::workspace_ui::dock::Placement,
    pub(crate) clip_panel: crate::editor::ClipPanelPreferences,
    pub(crate) clip_tools: crate::editor::ToolOptions,
    pub(crate) dock_sizes: crate::workspace_ui::dock::Sizes,
    pub(crate) metronome_sounds: crate::workspace_ui::metronome::SoundFiles,
    pub(crate) metronome_patterns: BTreeMap<String, crate::workspace_ui::metronome::Preset>,
    pub(crate) mcp_listener: Option<McpListenerPreferences>,
    pub(crate) remote_listener: RemoteListenerPreferences,
    pub(crate) arrangement_grid: crate::edit_grid::GridSettings,
    #[serde(default = "crate::edit_grid::GridSettings::clip_default")]
    pub(crate) clip_grid: crate::edit_grid::GridSettings,
    pub(crate) controller_lanes: crate::editor::ControllerLanePreferences,
    pub(crate) phrase_bars: crate::edit_grid::PhraseBars,
    pub(crate) plugin_visibility: plugin_visibility::Visibility,
    plugin_scan_paths: plugin_scan::Paths,
    pub(crate) open_plugin_editor_on_insert: bool,
    pub(crate) save_plugin_card_pictures: bool,
    pub(crate) recent_instruments: Vec<crate::arrangement::add_track::Instrument>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    shortcuts: BTreeMap<Shortcut, KeyboardShortcut>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    alternate_shortcuts: BTreeMap<Shortcut, Option<KeyboardShortcut>>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    cleared_shortcuts: BTreeSet<Shortcut>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: Language::default(),
            translations: translations::Packs::default(),
            startup_language_override: None,
            last_seen_version: None,
            automatic_update_checks: false,
            last_update_check: None,
            classic: false,
            appearance: Default::default(),
            user_dark_theme: None,
            user_light_theme: None,
            stream_wav: false,
            record_version_history: true,
            lookahead: false,
            render_workers: None,
            piano_roll_single_click_adds_note: false,
            piano_roll_label_all_notes: false,
            piano_roll_velocity_wheel_reversed: false,
            detached_clip_show_devices: true,
            fade_audio_on_split: true,
            starting_instrument: StartingInstrument::default(),
            open_detail_on_select: false,
            detail_tab_text: false,
            show_menu_bar: false,
            show_welcome_on_startup: true,
            show_graphics_fps: false,
            graphics_options: Default::default(),
            arrangement_show_sections: true,
            arrangement_show_overview: true,
            arrangement_clip_names: crate::arrangement::ClipNames::default(),
            arrangement_show_meter_track: false,
            transport_show_time: false,
            arm_on_select: false,
            midi_mpe: Default::default(),
            performance_midi_inputs: BTreeSet::new(),
            performance_midi_input_priority: Vec::new(),
            disabled_midi_inputs: BTreeSet::new(),
            play_new_midi_inputs: true,
            #[cfg(test)]
            synthetic_midi: false,
            midi_inventory: None,
            audio_input_setups: BTreeMap::new(),
            #[cfg(test)]
            synthetic_gamepads: false,
            gamepad_enabled: false,
            gamepad_octave: 0,
            count_in_bars: 0,
            session_grid: SessionGridOrientation::default(),
            session_inspector: false,
            dock_placement: Default::default(),
            clip_panel: Default::default(),
            clip_tools: Default::default(),
            dock_sizes: Default::default(),
            metronome_sounds: Default::default(),
            metronome_patterns: BTreeMap::new(),
            mcp_listener: None,
            remote_listener: Default::default(),
            arrangement_grid: crate::edit_grid::GridSettings::default(),
            clip_grid: crate::edit_grid::GridSettings::clip_default(),
            controller_lanes: Default::default(),
            phrase_bars: crate::edit_grid::PhraseBars::Off,
            plugin_visibility: Default::default(),
            plugin_scan_paths: Default::default(),
            // On Linux this choice also lets the plug-in reach the user's X11 display.
            open_plugin_editor_on_insert: !cfg!(target_os = "linux"),
            save_plugin_card_pictures: false,
            recent_instruments: Vec::new(),
            shortcuts: BTreeMap::new(),
            alternate_shortcuts: BTreeMap::new(),
            cleared_shortcuts: BTreeSet::new(),
        }
    }
}

impl Preferences {
    pub(crate) fn appearance_choices(&self) -> AppearanceChoices {
        AppearanceChoices {
            classic: self.classic,
            appearance: self.appearance,
            user_dark_theme: self.user_dark_theme.clone(),
            user_light_theme: self.user_light_theme.clone(),
            phrase_bars: self.phrase_bars,
            detail_tab_text: self.detail_tab_text,
            show_menu_bar: self.show_menu_bar,
        }
    }

    fn keep_appearance(&mut self, choices: AppearanceChoices) {
        let AppearanceChoices {
            classic,
            appearance,
            user_dark_theme,
            user_light_theme,
            phrase_bars,
            detail_tab_text,
            show_menu_bar,
        } = choices;
        self.classic = classic;
        self.appearance = appearance;
        self.user_dark_theme = user_dark_theme;
        self.user_light_theme = user_light_theme;
        self.phrase_bars = phrase_bars;
        self.detail_tab_text = detail_tab_text;
        self.show_menu_bar = show_menu_bar;
    }

    fn user_theme_id(&self, light: bool) -> Option<&str> {
        if light {
            self.user_light_theme.as_deref()
        } else {
            self.user_dark_theme.as_deref()
        }
    }

    pub(crate) fn translation(&self) -> Translation {
        self.startup_language_override
            .clone()
            .unwrap_or_else(|| self.saved_translation())
    }

    pub(crate) fn ui_language(&self) -> Language {
        self.translation().builtin_language()
    }

    fn language_restart_pending(&self, startup: &Translation) -> bool {
        self.translations.missing_code().is_none() && *startup != self.saved_translation()
    }

    fn saved_translation(&self) -> Translation {
        self.translations.translation(self.language)
    }

    /// The inputs that are switched on. The first ones connect when there are too many.
    pub(crate) fn selected_midi_ports(&self) -> impl Iterator<Item = i32> + '_ {
        let listed = self
            .plays_new_midi_inputs()
            .then(|| self.listed_midi_inputs())
            .into_iter()
            .flatten()
            .filter(|id| {
                !self.disabled_midi_inputs.contains(id)
                    && !self.performance_midi_inputs.contains(id)
            });
        let chosen = self.performance_midi_input_priority.iter().copied();
        chosen.chain(listed)
    }

    fn listed_midi_inputs(&self) -> impl Iterator<Item = i32> + '_ {
        let ports = self.midi_devices().map_or(&[][..], |list| &list.inputs);
        let listed = ports.iter().map(|port| port.id);
        listed.filter(|&id| self.midi_input(id).is_some())
    }

    fn plays_new_midi_inputs(&self) -> bool {
        #[cfg(test)]
        let allowed = self.synthetic_midi;
        #[cfg(not(test))]
        let allowed = !crate::midi_inputs::no_devices();
        self.play_new_midi_inputs && allowed
    }

    /// Choose whether an input plays from the moment it is connected. The listed ones stay as they are.
    fn set_play_new_midi_inputs(&mut self, on: bool) {
        let listed: Vec<_> = self.listed_midi_inputs().collect();
        let selected: BTreeSet<_> = self.selected_midi_ports().collect();
        self.play_new_midi_inputs = on;
        for id in listed {
            self.set_performance_midi_input(id, selected.contains(&id));
        }
    }

    pub(crate) fn midi_devices(&self) -> Option<&ndms_io::MidiInventory> {
        self.midi_inventory.as_ref()?.devices()
    }

    pub(crate) fn midi_input(&self, id: i32) -> Option<&Arc<ndms_io::MidiPortInfo>> {
        self.midi_inventory.as_ref()?.inputs.get(&id)
    }

    pub(crate) fn midi_output(&self, id: i32) -> Option<&Arc<ndms_io::MidiPortInfo>> {
        self.midi_inventory.as_ref()?.outputs.get(&id)
    }

    fn connected_midi_ports(&self) -> impl Iterator<Item = i32> + '_ {
        self.selected_midi_ports()
            .filter(|&id| self.midi_inventory.is_none() || self.midi_input(id).is_some())
    }

    pub(crate) fn approved_midi_ports(&self) -> impl Iterator<Item = i32> + '_ {
        self.connected_midi_ports()
            .take(MAX_PERFORMANCE_MIDI_INPUTS)
    }

    pub(crate) fn set_performance_midi_input(&mut self, id: i32, enabled: bool) {
        if enabled {
            self.disabled_midi_inputs.remove(&id);
            let plays_anyway = self.plays_new_midi_inputs() && self.midi_input(id).is_some();
            if !plays_anyway && self.performance_midi_inputs.insert(id) {
                self.performance_midi_input_priority.push(id);
            }
            return;
        }
        if self.play_new_midi_inputs {
            self.disabled_midi_inputs.insert(id);
        }
        if self.performance_midi_inputs.remove(&id) {
            self.performance_midi_input_priority
                .retain(|&selected| selected != id);
        }
    }

    fn normalize_midi_input_priority(&mut self) {
        // The selection set is authoritative. Legacy selections have only numeric order.
        let mut remaining = self.performance_midi_inputs.clone();
        self.performance_midi_input_priority
            .retain(|id| remaining.remove(id));
        self.performance_midi_input_priority.extend(remaining);
    }

    pub(crate) fn midi_input_limit_warning(&self) -> Option<String> {
        self.connected_midi_ports()
            .nth(MAX_PERFORMANCE_MIDI_INPUTS)
            .map(|_| {
                self.ui_language()
                    .text(
                        "Up to {limit} MIDI inputs can connect. Change the selection in Settings.",
                    )
                    .replace("{limit}", &MAX_PERFORMANCE_MIDI_INPUTS.to_string())
            })
    }

    fn gamepad_supported(&self) -> bool {
        #[cfg(test)]
        if self.synthetic_gamepads {
            return true;
        }
        cfg!(target_os = "macos")
    }

    /// The listeners to bring back at the next launch.
    pub(crate) fn kept_listeners(&self) -> [Option<u16>; 2] {
        let mcp = self.mcp_listener.as_ref();
        [
            mcp.and_then(|listener| listener.keep_on),
            self.remote_listener.keep_on,
        ]
    }

    pub(crate) fn gamepad_input_enabled(&self) -> bool {
        self.gamepad_supported() && self.gamepad_enabled
    }

    pub(crate) fn grid_mut(
        &mut self,
        target: crate::edit_grid::GridTarget,
    ) -> &mut crate::edit_grid::GridSettings {
        match target {
            crate::edit_grid::GridTarget::Arrangement => &mut self.arrangement_grid,
            crate::edit_grid::GridTarget::Clip => &mut self.clip_grid,
        }
    }

    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut prefs: Self = storage
            .and_then(|s| eframe::get_value(s, "preferences"))
            .unwrap_or_default();
        prefs.translations.normalize(&mut prefs.language);
        prefs.translations.reread_local_files();
        prefs.render_workers = prefs.render_workers.map(|count| count.min(64));
        prefs.normalize_midi_input_priority();
        prefs.gamepad_octave = prefs.gamepad_octave.clamp(-4, 4);
        prefs.count_in_bars = prefs.count_in_bars.min(4);
        prefs.controller_lanes.normalize();
        prefs.appearance.normalize();
        // Older profiles name a shifted symbol after what it types.
        let saved = prefs.shortcuts.values_mut();
        for binding in saved.chain(prefs.alternate_shortcuts.values_mut().flatten()) {
            if binding.modifiers.shift
                && let Some(plain) = keys::unshifted(binding.logical_key)
            {
                binding.logical_key = plain;
            }
        }
        // Profiles from before Fullscreen was registered may have used F11 elsewhere.
        let displaced = prefs.shortcuts.iter().find_map(|(&id, &binding)| {
            (!matches!(id, Fullscreen | UserTool(_))
                && binding == FULLSCREEN_BINDING
                && prefs.slot_binding(Fullscreen, Slot::Primary) == Some(FULLSCREEN_BINDING))
            .then_some(id)
        });
        if let Some(id) = displaced {
            prefs.shortcuts.remove(&id);
        }
        // Older profiles could use a newly registered default for another command.
        for id in [
            Save,
            SaveAs,
            SaveVersionWithNote,
            Export,
            PasteBounced,
            Consolidate,
            Record,
            RetryTake,
            Loop,
            LoopRecordMode,
            BrowserBack,
            BrowserForward,
            BrowserUp,
            BrowserEditPath,
            ModularFit,
            ModularBypass,
            RenameSession,
            GroupDevices,
            UngroupDevices,
        ]
        .into_iter()
        .chain(crate::workspace_ui::app_menu::PLATFORM_HAS_MENU_KEY.then_some(OpenMenu))
        .chain(displaced)
        {
            if !prefs.is_edited(id)
                && commands().any(|(other, ..)| {
                    let binding = prefs.binding(id);
                    other != id
                        && (prefs.slot_binding(other, Slot::Alternative) == Some(binding)
                            || (prefs.shortcuts.get(&other) == Some(&binding)
                                && !shares_loop_binding(id, other, binding)))
                })
            {
                let default = prefs.binding(id);
                let alternate = KeyboardShortcut::new(
                    default.modifiers.plus(Modifiers::ALT),
                    default.logical_key,
                );
                let fallback = std::iter::once(alternate)
                    .chain(FUNCTION_KEYS.map(|key| KeyboardShortcut::new(Modifiers::NONE, key)))
                    .find(|&key| {
                        keys::refusal(id, key).is_none()
                            && commands().all(|(other, ..)| {
                                prefs.binding(other) != key
                                    && prefs.slot_binding(other, Slot::Alternative) != Some(key)
                            })
                    })
                    .expect("there are more function keys than other assignable commands");
                prefs.shortcuts.insert(id, fallback);
            }
        }
        prefs.shortcuts.retain(|&id, binding| {
            Some(*binding) != Slot::Primary.default_binding(id)
                && shortcuts::valid_capture(id, Slot::Primary, *binding)
        });
        prefs.alternate_shortcuts.retain(|&id, binding| {
            !id.is_fixed()
                && binding
                    .is_none_or(|binding| shortcuts::valid_capture(id, Slot::Alternative, binding))
        });
        prefs.cleared_shortcuts.retain(|&id| !id.is_fixed());
        // A new default must not take an existing user assignment on upgrade.
        for id in [
            CommandPalette,
            ShowMixer,
            LaunchScene,
            StopAll,
            InsertScene,
            StopTrack,
            SettingsOpen,
            GridNarrower,
            GridWider,
            GridTriplets,
            GridSnap,
            GridAdaptive,
        ]
        .into_iter()
        .chain(editor_keys::ROWS.iter().map(|row| row.0))
        .chain(clip_keys::KEYS.iter().map(|row| row.0))
        {
            if let Some(binding) = prefs.slot_binding(id, Slot::Primary)
                && !prefs.shortcuts.contains_key(&id)
                && prefs
                    .shortcuts
                    .iter()
                    .chain(
                        prefs
                            .alternate_shortcuts
                            .iter()
                            .filter_map(|(id, key)| Some((id, key.as_ref()?))),
                    )
                    .any(|(&other, &assigned)| {
                        assigned == binding
                            && !editor_keys::distinct_scopes(other, id)
                            && !clip_keys::separate(other, id)
                    })
            {
                prefs.cleared_shortcuts.insert(id);
            }
        }
        prefs
    }

    fn binding(&self, command: Shortcut) -> KeyboardShortcut {
        self.shortcuts.get(&command).copied().unwrap_or_else(|| {
            command_bindings()
                .find(|(id, ..)| *id == command)
                .expect("registered shortcut")
                .2
        })
    }

    pub fn piano_keys(&self) -> [Option<KeyboardShortcut>; 34] {
        std::array::from_fn(|index| {
            self.slot_binding(PIANO[index % PIANO.len()].0, Slot::ALL[index / PIANO.len()])
        })
    }

    pub(crate) fn bindings(&self, id: Shortcut) -> [Option<KeyboardShortcut>; 2] {
        Slot::ALL.map(|slot| self.slot_binding(id, slot))
    }

    pub fn label(&self, ctx: &Context, command: Shortcut) -> String {
        Slot::ALL
            .into_iter()
            .find_map(|slot| self.slot_binding(command, slot))
            .map_or_else(String::new, |binding| ctx.format_shortcut(&binding))
    }

    pub(crate) fn consume_bounce(&self, input: &mut InputState, down: &mut bool) -> bool {
        let mut triggered = false;
        let native = Modifiers::COMMAND.plus(Modifiers::SHIFT);
        if Slot::ALL.into_iter().any(|slot| {
            self.slot_binding(PasteBounced, slot) == Some(KeyboardShortcut::new(native, Key::V))
        }) {
            // egui-winit replaces a paste key press with clipboard text and sends only
            // the key release when the system clipboard is empty.
            let modifiers = input.modifiers;
            input.events.retain(|event| {
                let pressed = match event {
                    Event::Paste(_) if modifiers.matches_exact(native) => true,
                    Event::Key {
                        key: Key::V,
                        pressed,
                        modifiers,
                        ..
                    } if modifiers.matches_exact(native) => *pressed,
                    _ => return true,
                };
                triggered |= !*down;
                *down = pressed;
                false
            });
        }
        self.consume(input, PasteBounced) || triggered
    }

    pub fn consume(&self, input: &mut InputState, command: Shortcut) -> bool {
        self.consume_binding(input, command, false).is_some()
    }

    pub fn consume_file_command(
        &self,
        input: &mut InputState,
        command: Shortcut,
        text_focused: bool,
    ) -> bool {
        self.consume_binding(input, command, text_focused).is_some()
    }

    pub(crate) fn consume_binding(
        &self,
        input: &mut InputState,
        command: Shortcut,
        text_focused: bool,
    ) -> Option<Key> {
        let bindings = self.bindings(command);
        let types_nothing = |binding: KeyboardShortcut| {
            if command == ToggleAssistant {
                is_chord(binding)
            } else {
                binding.modifiers.command || binding.modifiers.ctrl
            }
        };
        let once = matches!(
            command,
            Quit | Fullscreen
                | OpenMenu
                | AutomationMode
                | MaximizeClip
                | PopOutDetail
                | ModularFit
                | ModularBypass
                | EditCancel
                | CycleDetailTab
                | GroupDevices
                | UngroupDevices
                | LaunchSelection
                | RenameSession
                | ToggleAssistant
                | PasteBounced
                | Consolidate
                | GroupTracks
                | UngroupTracks
                | Loop
                | ShowPlayhead
                | LoopRecordMode
                | Play
                | PlayPause
                | Stop
                | Record
                | RetryTake
                | Metronome
        );
        // The menu repeats the keys it can show. Any other key runs its command once per press.
        let from_menu = matches!(
            command,
            New | Open
                | Save
                | SaveAs
                | SaveVersionWithNote
                | Export
                | Undo
                | Redo
                | Rename
                | ZoomIn
                | ZoomOut
        );
        let mut found = None;
        take_presses(input, |key, modifiers, repeat| {
            let Some(binding) = bindings.into_iter().flatten().find(|&binding| {
                (!text_focused || types_nothing(binding)) && is_pressed(binding, key, modifiers)
            }) else {
                return false;
            };
            if !repeat || !once && (!from_menu || fits_menu(binding)) {
                found.get_or_insert(key);
            }
            true
        });
        found
    }

    /// Grid keys as Nota runs them while they are held. The main window repeats the key its menu
    /// carries and runs any other key once per press. A floating window repeats every key.
    pub(crate) fn consume_grid(
        &self,
        input: &mut InputState,
        command: Shortcut,
        floating: bool,
    ) -> bool {
        let bindings = self.bindings(command);
        let menu_key = bindings
            .into_iter()
            .flatten()
            .next()
            .filter(|binding| fits_menu(*binding));
        let mut runs = false;
        take_presses(input, |key, modifiers, repeat| {
            let Some(binding) = bindings
                .into_iter()
                .flatten()
                .find(|&binding| is_pressed(binding, key, modifiers))
            else {
                return false;
            };
            runs |= !repeat || floating || menu_key == Some(binding);
            true
        });
        runs
    }

    pub(crate) fn consume_browser(&self, input: &mut InputState, command: Shortcut) -> bool {
        self.consume(input, command)
    }

    #[cfg(test)]
    fn conflict(&self) -> Option<&'static str> {
        for (index, (id, _, default)) in commands().enumerate() {
            let binding = self.binding(id);
            if binding != default && keys::refusal(id, binding).is_some() {
                return Some("Reserved shortcut");
            }
            if let Some((_, label, _)) = commands().take(index).find(|(previous, ..)| {
                self.binding(*previous) == binding && !shares_loop_binding(id, *previous, binding)
            }) {
                return Some(label);
            }
        }
        None
    }
}

/// A chord or a bare F1–F12, the keys a menu item can show.
fn fits_menu(binding: KeyboardShortcut) -> bool {
    is_chord(binding) || FUNCTION_KEYS.contains(&binding.logical_key)
}

fn shares_loop_binding(a: Shortcut, b: Shortcut, binding: KeyboardShortcut) -> bool {
    // Browser path editing handles its default first while the file list has focus.
    matches!(
        (a, b),
        (ModularFit, PianoF)
            | (PianoF, ModularFit)
            | (Stop, LaunchSelection)
            | (LaunchSelection, Stop)
            | (GroupTracks, GroupDevices)
            | (GroupDevices, GroupTracks)
            | (UngroupTracks, UngroupDevices)
            | (UngroupDevices, UngroupTracks)
            | (Rename, RenameSession)
            | (RenameSession, Rename)
            | (ClipToolHoldSecondary, CycleDetailTab)
            | (CycleDetailTab, ClipToolHoldSecondary)
    ) || matches!((a, b), (Loop, BrowserEditPath) | (BrowserEditPath, Loop))
        && binding == KeyboardShortcut::new(Modifiers::COMMAND, Key::L)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectionPage {
    Audio,
    Outputs,
    Inputs,
    Gamepads,
    Remote,
    Mcp,
    Assistant,
    Downloads,
    /// The sample folders and the projects folder, on the Library page.
    Folders,
    /// The MIDI controller and its profile, on the MIDI page.
    Controllers,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Page {
    #[default]
    Appearance,
    Layout,
    Language,
    Graphics,
    Editing,
    Library,
    Updates,
    Connections,
    Shortcuts,
    Midi,
    Plugins,
    Connection(ConnectionPage),
}

const SETTINGS_NAVIGATION: &[(&str, &[Page])] = &[
    (
        "Devices",
        &[
            Page::Connection(ConnectionPage::Audio),
            Page::Connection(ConnectionPage::Outputs),
            Page::Connection(ConnectionPage::Inputs),
            Page::Midi,
            Page::Connection(ConnectionPage::Gamepads),
        ],
    ),
    (
        "Remote control",
        &[
            Page::Connection(ConnectionPage::Remote),
            Page::Connection(ConnectionPage::Mcp),
            Page::Connection(ConnectionPage::Assistant),
        ],
    ),
    ("Plug-ins", &[Page::Plugins]),
    ("Downloads", &[Page::Connection(ConnectionPage::Downloads)]),
    (
        "General",
        &[
            Page::Appearance,
            Page::Layout,
            Page::Graphics,
            Page::Language,
            Page::Editing,
            Page::Library,
            Page::Shortcuts,
            Page::Connections,
            Page::Updates,
        ],
    ),
];

impl Page {
    fn navigation(self) -> (&'static str, &'static str, char) {
        match self {
            Self::Appearance => ("Appearance", "Theme, scale, text and waveforms", '☆'),
            Self::Layout => ("Layout", "Where panels sit in the main window", '⊞'),
            Self::Language => ("Language", "The language of menus and panels", '🌐'),
            Self::Graphics => ("Graphics", "How NDMS draws its windows", '▣'),
            Self::Editing => (
                "Editing",
                "Piano roll, arrangement, Session and the detail panel",
                '✏',
            ),
            Self::Library | Self::Connection(ConnectionPage::Folders) => {
                ("Library", "Content folders and version history", '☰')
            }
            Self::Updates => ("Updates", "Check for new versions of NDMS", '↻'),
            Self::Connections => ("Connections", "GitHub for public theme submissions", '↗'),
            Self::Shortcuts => ("Shortcuts", "Customize keyboard shortcuts", '⌨'),
            Self::Connection(ConnectionPage::Outputs) => {
                ("Outputs", "Main, Cue and test tone", '♪')
            }
            Self::Connection(ConnectionPage::Audio) => (
                "Audio engine",
                "Output format, CPU check and audio playback",
                '♪',
            ),
            Self::Connection(ConnectionPage::Inputs) => {
                ("Inputs", "Choose and name recording inputs", '◎')
            }
            Self::Midi | Self::Connection(ConnectionPage::Controllers) => {
                ("MIDI", "MIDI input ports and per-note expression", '♫')
            }
            Self::Connection(ConnectionPage::Gamepads) => {
                ("Gamepads", "Play notes or drive mapped controls", '🎮')
            }
            Self::Plugins => ("Plug-ins", "Plug-in folders, scanning and visibility", '🔌'),
            Self::Connection(ConnectionPage::Remote) => {
                ("Remote", "Phones and tablets on this network", '📱')
            }
            Self::Connection(ConnectionPage::Mcp) => {
                ("AI control (MCP)", "Let an AI assistant work in NDMS", '⚡')
            }
            Self::Connection(ConnectionPage::Assistant) => (
                "Assistant model",
                "A language model behind the Assistant panel",
                '💬',
            ),
            Self::Connection(ConnectionPage::Downloads) => (
                "Downloads",
                "Plug-ins, sample packs, themes and skills",
                '⬇',
            ),
        }
    }

    fn show(
        self,
        ui: &mut egui::Ui,
        draft: &mut Preferences,
        (appearance_editor, catalog_themes): (&mut appearance::Editor, &theme::user::CatalogThemes),
        (shortcut_editor, tools): (&mut shortcuts::Editor, &[PaletteTool]),
        can_change_storage: bool,
        connection_panel: impl FnOnce(ConnectionPage, &mut egui::Ui, &mut Preferences),
    ) {
        let translation = draft.translation();
        let tr = |s: &'static str| translation.text(s);
        match self {
            Page::Appearance => appearance_editor.show(ui, draft, catalog_themes),
            Page::Midi => {
                let mpe = &mut draft.midi_mpe;
                settings_switch(ui, &mut mpe.enabled, tr("Enable MPE input"));
                ui.add_enabled_ui(mpe.enabled, |ui| {
                    let range_label = ui.label(tr("Per-note bend range"));
                    let label =
                        |range: MpeBendRange| format!("±{} {}", range.semitones(), tr("semitones"));
                    egui::ComboBox::from_id_salt("mpe-bend-range")
                        .selected_text(label(mpe.bend_range))
                        .show_ui(ui, |ui| {
                            for range in [
                                MpeBendRange::Semitones12,
                                MpeBendRange::Semitones24,
                                MpeBendRange::Semitones48,
                                MpeBendRange::Semitones96,
                            ] {
                                ui.selectable_value(&mut mpe.bend_range, range, label(range));
                            }
                        })
                        .response
                        .labelled_by(range_label.id);
                });
            }
            Page::Connection(ConnectionPage::Gamepads) if !draft.gamepad_supported() => {
                ui.label(tr("Gamepad input is available on macOS."));
            }
            Page::Connection(page @ ConnectionPage::Gamepads) => {
                settings_switch(ui, &mut draft.gamepad_enabled, tr("Enable gamepad input"));
                connection_panel(page, ui, draft);
            }
            Page::Layout => draft.dock_placement.show(ui, &translation),
            Page::Language => unreachable!("Language uses the translation library"),
            Page::Updates => unreachable!("Updates use the release checker"),
            Page::Connections => unreachable!("Connections use the signed-in session"),
            Page::Connection(page @ ConnectionPage::Audio) => {
                connection_panel(page, ui, draft);
                ui.separator();
                ui.add_enabled(
                    can_change_storage,
                    egui::Checkbox::new(
                        &mut draft.stream_wav,
                        tr("Stream arrangement WAVs from disk"),
                    ),
                );
                ui.small(tr("Switch while stopped. This disconnects audio output. Warp, clip loops and Session audio require memory playback."));
                ui.separator();
                ui.add_enabled_ui(can_change_storage, |ui| {
                    let label = ui.label(tr("Maximum render workers"));
                    let option = |value| match value {
                        None => tr("Auto").to_string(),
                        Some(0) => tr("Off").to_string(),
                        Some(count) => format!("{count}"),
                    };
                    egui::ComboBox::from_id_salt("render-workers")
                        .selected_text(option(draft.render_workers))
                        .show_ui(ui, |ui| {
                            for limit in std::iter::once(None).chain((0..=64).map(Some)) {
                                ui.selectable_value(
                                    &mut draft.render_workers,
                                    limit,
                                    option(limit),
                                );
                            }
                        })
                        .response
                        .labelled_by(label.id);
                });
                ui.small(tr(
                    "Auto adds workers when independent effects exceed the audio buffer time.",
                ));
                ui.add_enabled(
                    can_change_storage && !draft.stream_wav && draft.render_workers != Some(0),
                    egui::Checkbox::new(
                        &mut draft.lookahead,
                        tr("Lookahead for eligible audio tracks"),
                    ),
                );
                ui.small(tr("Lookahead uses background workers for audio clips in memory. Other tracks use live processing."));
            }
            Page::Connection(page) => connection_panel(page, ui, draft),
            Page::Editing => {
                ui.horizontal(|ui| {
                    let label = ui.label(tr("Session grid"));
                    egui::ComboBox::from_id_salt("session-grid-orientation")
                        .selected_text(tr(draft.session_grid.label()))
                        .show_ui(ui, |ui| {
                            for orientation in
                                [SessionGridOrientation::Down, SessionGridOrientation::Across]
                            {
                                ui.selectable_value(
                                    &mut draft.session_grid,
                                    orientation,
                                    tr(orientation.label()),
                                );
                            }
                        })
                        .response
                        .labelled_by(label.id);
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Add a note with"));
                    ui.selectable_value(
                        &mut draft.piano_roll_single_click_adds_note,
                        false,
                        tr("Double click"),
                    );
                    ui.selectable_value(
                        &mut draft.piano_roll_single_click_adds_note,
                        true,
                        tr("Single click"),
                    );
                });
                settings_switch(
                    ui,
                    &mut draft.piano_roll_label_all_notes,
                    tr("Label every note in the piano roll"),
                );
                settings_switch(
                    ui,
                    &mut draft.detached_clip_show_devices,
                    tr("Show devices in the detached clip editor"),
                );
                settings_switch(
                    ui,
                    &mut draft.fade_audio_on_split,
                    tr("Fade audio clips when splitting"),
                );
                ui.horizontal(|ui| {
                    ui.label(tr("Default instrument on new track"));
                    for (choice, label) in StartingInstrument::ALL {
                        ui.selectable_value(&mut draft.starting_instrument, choice, tr(label));
                    }
                });
                ui.small(tr("What a new instrument track starts with: Nota Volt ready to play, or an empty slot waiting for an instrument."));
                settings_switch(
                    ui,
                    &mut draft.show_welcome_on_startup,
                    tr("Show the start screen on startup"),
                );
                settings_switch(
                    ui,
                    &mut draft.open_detail_on_select,
                    tr("Open the detail panel when you select a track or clip"),
                );
            }
            Page::Library => {
                connection_panel(ConnectionPage::Folders, ui, draft);
                ui.separator();
                settings_switch(
                    ui,
                    &mut draft.record_version_history,
                    tr("Record a version on save"),
                );
                ui.small(tr("Existing versions stay unless you confirm removal. You can also remove them later in History options on a saved working copy."));
            }
            Page::Shortcuts => {
                ui.strong(tr("Velocity wheel"));
                settings_switch(
                    ui,
                    &mut draft.piano_roll_velocity_wheel_reversed,
                    tr("Wheel up lowers velocity"),
                );
                // PreferencesWindow.cs 1330-1365
                let step = &mut draft.clip_panel.wheel_quarters;
                let amount = |quarters: u8| match quarters {
                    0 => tr("Off").to_owned(),
                    quarters => format!("{}×", f64::from(quarters) / 4.0),
                };
                egui::ComboBox::from_label(tr("Step"))
                    .width(150.0)
                    .selected_text(amount(*step))
                    .show_ui(ui, |ui| {
                        for quarters in 0..=8 {
                            ui.selectable_value(step, quarters, amount(quarters));
                        }
                    });
                ui.small(tr("Hold Shift and scroll over a piano roll note."));
                ui.separator();
                shortcut_editor.show(ui, draft, tools);
            }
            Page::Plugins => unreachable!("Plug-ins use the live catalog"),
            Page::Graphics => unreachable!("Graphics uses the active renderer"),
        }
    }
}

pub(crate) fn settings_switch(ui: &mut egui::Ui, on: &mut bool, label: &str) -> egui::Response {
    use theme::{RadiusStep, color, radius, role, role_color};

    let track = egui::Id::new("settings-switch-track");
    let mut row = egui::AtomLayout::new((egui::Atom::custom(track, [28.0, 16.0]), label))
        .gap(10.0)
        .min_size(egui::vec2(28.0, 24.0))
        .wrap_mode(egui::TextWrapMode::Wrap)
        .sense(egui::Sense::click())
        .allocate(ui);
    if row.response.clicked() {
        *on = !*on;
        row.response.mark_changed();
    }
    row.response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *on, label)
    });
    ui.ctx().accesskit_node_builder(row.response.id, |node| {
        node.set_role(egui::accesskit::Role::Switch)
    });

    if !ui.is_rect_visible(row.response.rect) {
        return row.response;
    }
    let style = ui.style();
    let visuals = style.interact(&row.response);
    let palette = ui.visuals();
    row.fallback_text_color = visuals.text_color();
    let track_fill = match (*on, ui.is_enabled()) {
        (true, true) => role_color("TextSecondary", color(theme::MUTED)),
        (true, false) => role_color("TextDisabled", color(theme::SUBTLE)),
        (false, _) => role("WellTrack"),
    };
    let knob_fill = if *on {
        role("SurfaceDeep") // SwitchTrack.cs:23,25
    } else {
        color(theme::SUBTLE)
    };
    let outline = if row.response.has_focus() {
        palette.selection.stroke
    } else if *on {
        egui::Stroke::NONE
    } else {
        let opacity = if palette.dark_mode { 128 } else { 38 };
        egui::Stroke::new(1., egui::Color32::from_black_alpha(opacity))
    };
    let row = row.paint(ui);
    if let Some(track) = row.rect(track) {
        let knob_x = if *on {
            track.right() - 8.0
        } else {
            track.left() + 8.0
        };
        let knob = egui::Rect::from_center_size(
            egui::pos2(knob_x, track.center().y),
            egui::Vec2::splat(12.0),
        );
        ui.painter().rect(
            track,
            radius(RadiusStep::Switch, 3),
            track_fill,
            outline,
            egui::StrokeKind::Inside,
        );
        ui.painter()
            .rect_filled(knob, radius(RadiusStep::Fine, 2), knob_fill);
    }
    row.response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn settings_page_button(
    ui: &mut egui::Ui,
    selected: bool,
    label: &str,
    description: &str,
    icon: char,
    badge: Option<&str>,
) -> egui::Response {
    use egui::AtomExt as _;

    let icon_size = 16.0;
    let icon_id = egui::Id::new("settings-page-icon");
    let button = egui::Button::selectable(
        selected,
        (
            egui::Atom::custom(icon_id, [icon_size, icon_size]),
            label.atom_shrink(true),
        ),
    )
    .wrap()
    .min_size(egui::vec2(ui.available_width(), 24.0));
    let button = match badge {
        Some(badge) => button.right_text(egui::RichText::new(badge).small().weak()),
        None => button,
    }
    .atom_ui(ui);
    let response = &button.response;
    if let Some((_, rect)) = button.custom_rects().next() {
        let visuals = ui.style().interact_selectable(response, selected);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icon,
            egui::FontId::proportional(14.0),
            visuals.text_color(),
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            label,
        )
    });
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_description(description));
    button.response.on_hover_text(description)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Restart {
    Update,
    Language,
    Graphics,
}

#[derive(Default)]
pub struct Settings {
    pub current: Preferences,
    pub(crate) updates: updates::Updates,
    connections: connections::Connections,
    draft: Option<Preferences>,
    startup_translation: Translation,
    translation_error: Option<String>,
    translation_catalog: translations::Catalog,
    restart_for_settings: Option<Restart>,
    pub(crate) page: Page,
    reveal_settings_page: bool,
    graphics: graphics::Graphics,
    appearance_editor: appearance::Editor,
    shortcut_editor: shortcuts::Editor,
    plugin_visibility_editor: plugin_visibility::Editor,
    plugin_scan_editor: plugin_scan::Editor,
    browser_scans: plugin_scan::Editor,
    plugin_scan_root: Option<PathBuf>,
    pub(crate) plugin_catalog: std::sync::Arc<plugin_scan::Store>,
    /// Catalog plug-ins that this computer can install. The Downloads page shows it as a badge.
    pub(crate) downloads_available: usize,
    midi_refreshed: Option<std::time::Instant>,
    performance_midi_connections: Vec<(i32, PerformanceMidiConnection)>,
    mcp_preview: Option<theme::SkinPreview>,
    script_preview: Option<(std::sync::Weak<()>, theme::SkinPreview)>,
    user_skin: Option<theme::SkinPreview>,
    system_theme: Option<egui::Theme>,
    themes_root: Option<PathBuf>,
    storage_error: Option<String>,
    themes: theme::user::UserThemes,
    catalog_themes: theme::user::CatalogThemes,
}

pub(crate) enum PerformanceMidiConnection {
    Connected,
    ReservedByController,
}

type MidiConnections = BTreeMap<i32, Arc<ndms_io::MidiPortInfo>>;

struct MidiSnapshot {
    inventory: Result<ndms_io::MidiInventory, String>,
    inputs: MidiConnections,
    outputs: MidiConnections,
}

impl MidiSnapshot {
    fn devices(&self) -> Option<&ndms_io::MidiInventory> {
        self.inventory.as_ref().ok().filter(|i| i.error.is_none())
    }

    fn refresh(inventory: Result<ndms_io::MidiInventory, String>, previous: Option<&Self>) -> Self {
        // An Arc identifies a continuous connection, even across several scans
        // between two MCP requests. Ambiguous IDs never have a connection.
        fn connections(
            ports: &[ndms_io::MidiPortInfo],
            previous: Option<&MidiConnections>,
        ) -> MidiConnections {
            let mut connected = BTreeMap::new();
            let mut seen = BTreeSet::new();
            for port in ports {
                if !seen.insert(port.id) {
                    connected.remove(&port.id);
                    continue;
                }
                let connection = previous
                    .and_then(|map| map.get(&port.id))
                    .filter(|old| old.name == port.name)
                    .cloned()
                    .unwrap_or_else(|| Arc::new(port.clone()));
                connected.insert(port.id, connection);
            }
            connected
        }
        let mut next = Self {
            inventory,
            inputs: BTreeMap::new(),
            outputs: BTreeMap::new(),
        };
        if let Some(devices) = next.devices() {
            let previous = previous
                .filter(|last| last.devices().is_some_and(|d| d.backend == devices.backend));
            let inputs = connections(&devices.inputs, previous.map(|last| &last.inputs));
            next.outputs = connections(&devices.outputs, previous.map(|last| &last.outputs));
            next.inputs = inputs;
        }
        next
    }
}

fn midi_input_choices(
    ui: &mut egui::Ui,
    draft: &mut Preferences,
    connections: &[(i32, PerformanceMidiConnection)],
) -> bool {
    let language = draft.ui_language();
    let tr = |s| language.text(s);
    ui.strong(tr("Performance MIDI inputs"));
    ui.small(tr("Connect audio output to play armed instrument tracks."));
    ui.small(tr("Connection status shows live playback."));
    let refresh = ui.button(tr("Refresh MIDI inputs")).clicked();
    let snapshot = draft.midi_inventory.clone();
    let inventory = snapshot.as_ref().map(|s| &s.inventory);
    let missing_label = tr(if matches!(inventory, Some(Ok(_))) {
        "Unavailable MIDI input"
    } else {
        "Selected MIDI input"
    });
    let ports = match inventory {
        Some(Ok(inventory)) => {
            if let Some(error) = &inventory.error {
                ui.label(error);
                &[][..]
            } else {
                if inventory.inputs.is_empty() {
                    ui.label(tr("No MIDI inputs found."));
                }
                inventory.inputs.as_slice()
            }
        }
        Some(Err(error)) => {
            ui.label(error.as_str());
            &[]
        }
        None => &[],
    };
    let missing: Vec<_> = draft
        .selected_midi_ports()
        .filter(|id| draft.midi_input(*id).is_none())
        .collect();
    let mut choose = |ui: &mut egui::Ui, id, label: &str, available| {
        let mut selected = draft.selected_midi_ports().any(|selected| selected == id);
        let over_limit =
            available && selected && !draft.approved_midi_ports().any(|approved| approved == id);
        let label = if selected && available {
            let status = if over_limit {
                tr("Not connected ({limit} MIDI input limit)")
                    .replace("{limit}", &MAX_PERFORMANCE_MIDI_INPUTS.to_string())
            } else {
                let connection = connections.iter().find(|(port, _)| *port == id);
                tr(match connection {
                    Some((_, PerformanceMidiConnection::Connected)) => "Connected",
                    Some((_, PerformanceMidiConnection::ReservedByController)) => {
                        "Reserved by MIDI controller"
                    }
                    None => "Waiting for connection",
                })
                .to_owned()
            };
            format!("{label} · {status}")
        } else {
            label.to_owned()
        };
        if ui
            .add_enabled_ui(available || selected, |ui| {
                settings_switch(ui, &mut selected, &label)
            })
            .inner
            .changed()
        {
            draft.set_performance_midi_input(id, selected);
        }
    };
    for id in missing {
        let label = format!("{missing_label} ({id})");
        ui.push_id(id, |ui| choose(ui, id, &label, false));
    }
    for port in ports {
        if snapshot
            .as_ref()
            .is_some_and(|s| s.inputs.contains_key(&port.id))
        {
            let name = midi_port_label(ports, port);
            ui.push_id(port.id, |ui| choose(ui, port.id, &name, true));
        }
    }
    let mut play_new = draft.play_new_midi_inputs;
    if settings_switch(ui, &mut play_new, tr("Play new MIDI inputs automatically")).changed() {
        draft.set_play_new_midi_inputs(play_new);
    }
    ui.small(tr("Switch an input off to stop listening to it."));
    refresh
}

pub(crate) fn midi_port_label(
    ports: &[ndms_io::MidiPortInfo],
    port: &ndms_io::MidiPortInfo,
) -> String {
    if port.name.trim().is_empty() || ports.iter().any(|p| p.id != port.id && p.name == port.name) {
        format!("{} ({})", port.name, port.id)
    } else {
        port.name.clone()
    }
}

impl Settings {
    pub(crate) fn set_performance_midi_connections(
        &mut self,
        connections: impl Iterator<Item = (i32, PerformanceMidiConnection)>,
    ) {
        self.performance_midi_connections.clear();
        self.performance_midi_connections.extend(connections);
    }

    pub(crate) fn set_performance_midi_input(&mut self, id: i32, enabled: bool) {
        self.current.set_performance_midi_input(id, enabled);
        if let Some(draft) = &mut self.draft {
            draft.set_performance_midi_input(id, enabled);
        }
    }

    pub(crate) fn set_midi_inventory(&mut self, inventory: Result<ndms_io::MidiInventory, String>) {
        self.midi_refreshed = Some(std::time::Instant::now());
        self.current.midi_inventory = Some(Arc::new(MidiSnapshot::refresh(
            inventory,
            self.current.midi_inventory.as_deref(),
        )));
        if let Some(draft) = &mut self.draft {
            draft
                .midi_inventory
                .clone_from(&self.current.midi_inventory);
        }
    }

    pub(crate) fn poll_midi_inventory(&mut self, ctx: &Context, sharing: bool) {
        let used = sharing
            || self.current.selected_midi_ports().next().is_some()
            || self.is_open() && self.page == Page::Midi;
        if !used && !self.current.plays_new_midi_inputs() {
            return;
        }
        // Without an input to follow, only a new keyboard matters.
        let interval = std::time::Duration::from_secs(if used { 1 } else { 2 });
        if self
            .midi_refreshed
            .is_none_or(|last| last.elapsed() >= interval)
        {
            self.set_midi_inventory(ndms_io::inventory().map_err(|e| e.to_string()));
        }
        ctx.request_repaint_after(interval);
    }

    pub(crate) fn midi_inventory(&self) -> Option<&ndms_io::MidiInventory> {
        self.current
            .midi_inventory
            .as_ref()?
            .inventory
            .as_ref()
            .ok()
    }

    pub(crate) fn midi_inventory_error(&self) -> Option<&str> {
        match &self.current.midi_inventory.as_ref()?.inventory {
            Ok(inventory) => inventory.error.as_deref(),
            Err(error) => Some(error),
        }
    }

    pub(crate) fn midi_input_label(&self, id: i32) -> String {
        if let Some(devices) = self.current.midi_devices()
            && let Some(port) = self.current.midi_input(id)
        {
            return midi_port_label(&devices.inputs, port);
        }
        let status = if self.midi_inventory().is_some() {
            "Unavailable MIDI input"
        } else {
            "Selected MIDI input"
        };
        format!("{} ({id})", self.current.ui_language().text(status))
    }

    pub(crate) fn selected_midi_sources(&self) -> Vec<(i32, bool)> {
        let mut approved = self.current.approved_midi_ports().peekable();
        self.current
            .selected_midi_ports()
            .map(|id| {
                let selected = approved.next_if_eq(&id).is_some();
                (id, selected && self.current.midi_input(id).is_some())
            })
            .collect()
    }

    pub(crate) fn remember_startup_translation(&mut self) {
        self.startup_translation = self.current.saved_translation();
    }

    pub(crate) fn apply_startup_language_override(&mut self, requested: Option<&std::ffi::OsStr>) {
        let (language_override, diagnostic) = self
            .current
            .translations
            .startup_override(requested, Path::new("."));
        if let Some(message) = diagnostic {
            eprintln!("NOTA_UI_LANGUAGE: {message}");
        }
        if let Some(translation) = &language_override {
            let unused = translation.unused_label_count();
            if unused != 0 {
                eprintln!(
                    "NOTA_UI_LANGUAGE: {unused} unused translation entries. Missing labels appear in English."
                );
            }
        }
        self.current.startup_language_override = language_override;
    }

    pub(crate) fn take_settings_restart(&mut self) -> Option<Restart> {
        self.restart_for_settings.take()
    }

    pub(crate) fn with_state_root(root: Option<&Path>) -> Self {
        let root = root.and_then(|root| std::path::absolute(root).ok());
        Self {
            plugin_scan_root: root.clone(),
            connections: connections::Connections::configured(),
            plugin_catalog: std::sync::Arc::new(plugin_scan::Store::new(root.as_deref())),
            themes_root: root.as_ref().map(|root| root.join("Themes")),
            catalog_themes: theme::user::CatalogThemes::new(root.as_deref()),
            ..Self::default()
        }
    }

    pub(crate) fn themes_root(&self) -> Option<&Path> {
        self.themes_root.as_deref()
    }

    pub(crate) fn reload_user_themes(&mut self) {
        if let Some(path) = &self.themes_root {
            self.themes = theme::user::UserThemes::scan(path);
        }
    }

    pub(crate) fn apply_stored_appearance(&mut self, ctx: &Context) {
        self.reload_user_themes();
        self.refresh_catalog_themes(ctx);
        self.render_appearance(ctx);
    }

    pub(crate) fn refresh_catalog_themes(&mut self, ctx: &Context) {
        self.catalog_themes.refresh(ctx);
    }

    fn render_appearance(&mut self, ctx: &Context) {
        self.system_theme = ctx.system_theme();
        self.user_skin = None;
        let prefs = self.draft.as_ref().unwrap_or(&self.current);
        theme::apply_appearance(ctx, prefs.classic, prefs.base_appearance());
        let light = prefs
            .appearance
            .active(self.system_theme)
            .is_some_and(theme::Palette::is_light);
        if let Some(theme) = self.user_theme(light) {
            self.user_skin = theme::SkinPreview::wear_user(
                ctx,
                ndms_mcp::AppearanceLook::from_classic(prefs.classic),
                theme,
                prefs.appearance.accent == theme::Accent::Orange,
            );
        }
    }

    pub(crate) fn user_theme(&self, light: bool) -> Option<&ndms_mcp::ThemeDraft> {
        let id = self.preview().user_theme_id(light)?;
        let manual = self.loaded_themes();
        manual
            .find(id, light)
            .or_else(|| self.catalog_themes.find(manual, id, light))
    }

    fn loaded_themes(&self) -> &theme::user::UserThemes {
        self.appearance_editor
            .catalog()
            .filter(|_| self.draft.is_some())
            .unwrap_or(&self.themes)
    }

    pub(crate) fn mcp_user_theme_view(&self) -> ndms_mcp::UserThemeView {
        let catalog = self.loaded_themes();
        let light = self
            .preview()
            .appearance
            .active(self.system_theme)
            .is_some_and(theme::Palette::is_light);
        let worn = self
            .user_skin
            .as_ref()
            .and_then(|_| self.preview().user_theme_id(light));
        let try_on = self.draft.as_ref().is_some_and(|draft| {
            let stored_palette = self.current.appearance.active(self.system_theme);
            let light = stored_palette.is_some_and(theme::Palette::is_light);
            let stored_skin = self.current.user_theme_id(light).filter(|id| {
                self.themes
                    .find(id, light)
                    .or_else(|| self.catalog_themes.find(&self.themes, id, light))
                    .is_some()
            });
            worn != stored_skin
                || (worn.is_none() && draft.appearance.active(self.system_theme) != stored_palette)
        });
        // A theme that is not shared leaves the built-in under it, as a missing one does.
        let selection = |id: Option<&str>, light, base: Option<theme::Palette>| {
            id.filter(|id| catalog.find(id, light).is_some())
                .or(base.map(theme::Palette::id))
                .map(str::to_owned)
        };
        let stored = self.current.base_appearance();
        let shown = self.preview().base_appearance();
        ndms_mcp::UserThemeView {
            themes: catalog.choices.clone(),
            problems: catalog.shared_problems.clone(),
            stored_dark: selection(self.current.user_dark_theme.as_deref(), false, stored.dark),
            stored_light: selection(
                self.current.user_light_theme.as_deref(),
                true,
                Some(stored.light),
            ),
            worn: selection(worn, light, shown.active(self.system_theme)),
            follow_system: self.current.appearance.color_mode == theme::ColorMode::System,
            light_mode: self.current.appearance.color_mode == theme::ColorMode::Light,
            try_on,
        }
    }

    pub(crate) fn initialize_graphics(
        &mut self,
        startup: graphics::Startup,
        driver: Option<graphics::Driver>,
    ) {
        self.current.graphics_options = self.graphics.initialize(startup, driver);
    }

    pub(crate) fn graphics_recovery_notice(&self) -> Option<&'static str> {
        self.graphics
            .startup_notice()
            .map(|message| self.current.ui_language().text(message))
    }

    pub(crate) fn observe_graphics_startup_frame(
        &mut self,
        ctx: &Context,
        previous_frame: Option<f32>,
    ) {
        self.graphics.observe_startup_frame(ctx, previous_frame);
    }

    pub(crate) fn sample_graphics_frame_rate(&mut self, ctx: &Context) {
        self.graphics
            .frame_rate
            .update(ctx, self.current.show_graphics_fps);
    }

    pub(crate) fn graphics_fps_label(&self) -> Option<String> {
        self.graphics
            .frame_rate
            .label(self.current.show_graphics_fps)
    }

    pub(crate) fn editing_shortcut(&self) -> bool {
        self.shortcut_editor.editing()
    }

    pub(crate) fn open_page(&mut self, page: Page) {
        if !self.is_open() {
            self.open();
        }
        self.page = page;
        self.reveal_settings_page = true;
    }

    #[cfg(test)]
    pub(crate) fn open_graphics(&mut self) {
        self.open_page(Page::Graphics);
    }

    #[cfg(test)]
    pub(crate) fn open_audio(&mut self) {
        self.open_page(Page::Connection(ConnectionPage::Audio));
    }

    pub(crate) fn open_plugins(&mut self) {
        self.open_page(Page::Plugins);
    }

    /// Lists plug-ins from earlier scans whose file is unchanged and not yet approved.
    /// The list is display metadata. It never allows a plug-in to load.
    pub(crate) fn unreviewed_plugins(
        &mut self,
        ctx: &Context,
        approved: &[ndms_plugins::PluginDescriptor],
    ) -> Vec<ndms_plugins::PluginDescriptor> {
        self.browser_scans
            .refresh_history(ctx, &self.plugin_catalog, || {
                self.current
                    .plugin_scan_paths
                    .roots(self.plugin_scan_root.as_deref())
            });
        let mut known: std::collections::HashSet<_> =
            approved.iter().map(|plugin| plugin.id).collect();
        self.browser_scans
            .previous()
            .filter(|(plugin, _)| known.insert(plugin.id))
            .map(|(plugin, _)| plugin.clone())
            .collect()
    }

    pub(crate) fn unreviewed_file(&self, id: ndms_plugins::PluginId) -> Option<&Path> {
        self.browser_scans
            .previous()
            .find_map(|(plugin, path)| (plugin.id == id).then_some(path))
    }

    #[cfg(test)]
    pub(crate) fn open_shortcuts(&mut self) {
        self.open_page(Page::Shortcuts);
    }

    pub(crate) fn open_midi(&mut self) {
        if !self.is_open() {
            self.open();
        }
        self.page = Page::Midi;
        self.reveal_settings_page = true;
    }

    pub fn open(&mut self) {
        self.reveal_settings_page = true;
        self.revert_script_theme();
        self.revert_mcp_theme();
        self.graphics.save_error = None;
        self.draft = Some(self.current.clone());
        self.translation_error = None;
        self.translation_catalog.discard();
        self.appearance_editor = appearance::Editor::new(self.themes_root.as_deref());
        self.shortcut_editor = shortcuts::Editor::default();
        self.plugin_visibility_editor = plugin_visibility::Editor::default();
        self.plugin_scan_editor = plugin_scan::Editor::default();
    }

    pub fn preview(&self) -> &Preferences {
        self.draft.as_ref().unwrap_or(&self.current)
    }

    pub fn is_open(&self) -> bool {
        self.draft.is_some()
    }

    #[cfg(test)]
    pub(crate) fn draft_for_test(&self) -> Option<&Preferences> {
        self.draft.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn change_draft_for_test(&mut self) {
        let draft = self.draft.as_mut().unwrap();
        draft.show_menu_bar = !draft.show_menu_bar;
    }

    /// Closes the window unless it holds changes that were not applied.
    pub(crate) fn close_unchanged(&mut self, ctx: &Context) {
        let saved = |preferences: &Preferences| serde_json::to_value(preferences).ok();
        if self.draft.as_ref().is_some_and(|draft| {
            saved(draft).is_some_and(|draft| Some(draft) == saved(&self.current))
        }) {
            self.draft = None;
            self.appearance_editor.take_catalog();
            theme::list_card_fonts(ctx, []);
            self.render_appearance(ctx);
        }
    }

    pub(crate) fn showing_audio_tests(&self) -> bool {
        self.is_open()
            && matches!(
                self.page,
                Page::Connection(ConnectionPage::Audio | ConnectionPage::Outputs)
            )
    }

    pub(crate) fn showing_library(&self) -> bool {
        self.is_open() && self.page == Page::Library
    }

    pub(crate) fn showing_shortcuts(&self) -> bool {
        self.is_open() && self.page == Page::Shortcuts
    }

    pub(crate) fn set_gamepad_octave(&mut self, octave: i8) {
        if octave != self.current.gamepad_octave {
            self.current.gamepad_octave = octave;
            if let Some(draft) = &mut self.draft {
                draft.gamepad_octave = octave;
            }
        }
    }

    pub(crate) fn showing_gamepads(&self) -> bool {
        self.current.gamepad_supported()
            && self.is_open()
            && self.page == Page::Connection(ConnectionPage::Gamepads)
    }

    pub(crate) fn offscreen_appearance(&self) -> (ndms_mcp::AppearanceLook, theme::Appearance) {
        let appearance = self.current.appearance;
        (
            self.mcp_appearance_view().worn,
            theme::Appearance {
                accent: appearance.accent,
                custom_accent: appearance.custom_accent,
                ..Default::default()
            },
        )
    }

    pub(crate) fn mcp_appearance_view(&self) -> ndms_mcp::AppearanceView {
        ndms_mcp::AppearanceView {
            stored: ndms_mcp::AppearanceLook::from_classic(self.current.classic),
            worn: ndms_mcp::AppearanceLook::from_classic(self.preview().classic),
        }
    }

    pub(crate) fn apply_mcp_look(&mut self, ctx: &Context, look: ndms_mcp::AppearanceLook) -> bool {
        if self.is_open() {
            return false;
        }
        self.revert_script_theme();
        self.revert_mcp_theme();
        self.current.classic = look == ndms_mcp::AppearanceLook::Classic;
        self.render_appearance(ctx);
        true
    }

    pub(crate) fn apply_mcp_appearance(
        &mut self,
        ctx: &Context,
        action: &ndms_mcp::AppearanceAction,
    ) -> bool {
        use ndms_mcp::AppearanceAction::{ApplyBuiltIn, ApplyTheme, ApplyUserTheme, SetLook};

        if self.is_open() {
            return false;
        }
        match action {
            SetLook(look) => return self.apply_mcp_look(ctx, *look),
            ApplyTheme(look) => {
                self.current.appearance.color_mode = theme::ColorMode::Dark;
                self.current.appearance.dark = None;
                self.current.user_dark_theme = None;
                return self.apply_mcp_look(ctx, *look);
            }
            ApplyBuiltIn(theme) => {
                let appearance = &mut self.current.appearance;
                if theme.is_light() {
                    appearance.color_mode = theme::ColorMode::Light;
                    appearance.light = (*theme).into();
                    self.current.user_light_theme = None;
                } else {
                    appearance.color_mode = theme::ColorMode::Dark;
                    appearance.dark = Some((*theme).into());
                    self.current.user_dark_theme = None;
                }
            }
            ApplyUserTheme(draft) => {
                let light = theme::user::is_light(draft);
                if self.themes.find(draft.id(), light) != Some(draft) {
                    return false;
                }
                if light {
                    self.current.appearance.color_mode = theme::ColorMode::Light;
                    self.current.user_light_theme = Some(draft.id().to_owned());
                } else {
                    self.current.appearance.color_mode = theme::ColorMode::Dark;
                    self.current.user_dark_theme = Some(draft.id().to_owned());
                }
            }
        }
        self.revert_script_theme();
        self.revert_mcp_theme();
        self.render_appearance(ctx);
        true
    }

    pub(crate) fn mcp_preview_id(&self) -> Option<&str> {
        self.mcp_preview.as_ref().map(theme::SkinPreview::id)
    }

    pub(crate) fn supports_mcp_theme(&self, theme: &ndms_mcp::ThemeDraft) -> bool {
        !self.is_open() && theme::SkinPreview::applicable(theme)
    }

    pub(crate) fn try_mcp_theme(&mut self, ctx: &Context, theme: &ndms_mcp::ThemeDraft) -> bool {
        if !self.supports_mcp_theme(theme) {
            return false;
        }
        self.revert_script_theme();
        self.revert_mcp_theme();
        // The user's accent stays on (NotaThemeService.cs:71).
        self.mcp_preview = theme::SkinPreview::apply(
            ctx,
            self.mcp_appearance_view().stored,
            theme,
            self.current.appearance.accent == theme::Accent::Orange,
        );
        self.mcp_preview.is_some()
    }

    pub(crate) fn revert_mcp_theme(&mut self) {
        self.mcp_preview = None;
    }

    pub(crate) fn try_script_theme(
        &mut self,
        ctx: &Context,
        draft: &ndms_mcp::ThemeDraft,
        lease: std::sync::Weak<()>,
    ) -> bool {
        if lease.strong_count() == 0
            || self.mcp_preview.is_some()
            || !self.supports_mcp_theme(draft)
        {
            return false;
        }
        self.revert_script_theme();
        self.script_preview = theme::SkinPreview::apply(
            ctx,
            self.mcp_appearance_view().stored,
            draft,
            self.current.appearance.accent == theme::Accent::Orange,
        )
        .map(|skin| (lease, skin));
        self.script_preview.is_some()
    }

    pub(crate) fn has_script_preview(&self) -> bool {
        self.script_preview.is_some()
    }

    pub(crate) fn revert_script_theme(&mut self) {
        self.script_preview = None;
    }

    pub(crate) fn sync_os_appearance(&mut self, ctx: &Context) {
        self.system_theme = ctx.system_theme();
        if let Some((owner, _)) = &self.script_preview {
            if owner.strong_count() != 0 {
                return;
            }
            self.revert_script_theme();
        }
        if self.mcp_preview.is_none() && self.catalog_themes.poll(ctx) {
            self.render_appearance(ctx);
        }
        let prefs = self.preview();
        if self.mcp_preview.is_none() && prefs.appearance.color_mode == theme::ColorMode::System {
            let light = prefs
                .appearance
                .active(self.system_theme)
                .is_some_and(theme::Palette::is_light);
            if light != (ctx.theme() == egui::Theme::Light) {
                self.render_appearance(ctx);
            }
        }
    }

    pub fn capture(&mut self, ctx: &Context, tools: &[PaletteTool]) {
        if let Some(draft) = self.draft.as_mut() {
            self.shortcut_editor.drop_unavailable_tool(tools);
            self.shortcut_editor.capture(ctx, draft);
        }
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        can_change_storage: bool,
        catalog: &[ndms_plugins::PluginDescriptor],
        tools: &[PaletteTool],
        mut plugin_target: Option<(
            &mut crate::devices_editor::DeviceEditor,
            &ndms_session::ProjectSession,
        )>,
        mut connection_panel: impl FnMut(ConnectionPage, &mut egui::Ui, &mut Preferences),
    ) {
        self.poll_languages(ctx);
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        let before = draft.appearance_choices();
        let picking = self.appearance_editor.picking();
        let mut kept = false;
        let mut apply = false;
        let mut refresh_midi = false;
        let mut restart = None;
        let mut cancel = false;
        let modal = egui::Modal::new("ndms.settings".into()).show(ctx, |ui| {
            let lang = draft.ui_language();
            let translation = draft.translation();
            let tr = |s: &'static str| translation.text(s);
            let width = (ctx.content_rect().width() - 32.0).clamp(200.0, 760.0);
            let height = (ctx.content_rect().height() - 150.0).clamp(48.0, 510.0);
            let sidebar_width = (width * 0.30).clamp(74.0, 170.0);
            ui.set_width(width);
            ui.heading(tr("Settings"));
            let reveal = std::mem::take(&mut self.reveal_settings_page);
            let row = ui.horizontal_top(|ui| {
                ui.set_height(height);
                ui.vertical(|ui| {
                    ui.set_width(sidebar_width);
                    ui.spacing_mut().scroll.floating = false;
                    egui::ScrollArea::vertical()
                        .id_salt("settings-sidebar")
                        .animated(false)
                        .max_height(height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for &(group, pages) in SETTINGS_NAVIGATION {
                                ui.strong(tr(group));
                                for &page in pages {
                                    let (label, description, icon) = page.navigation();
                                    let selected = self.page == page;
                                    let label = tr(label);
                                    let description = tr(description);
                                    let available = self.downloads_available;
                                    let badge = (page == Page::Connection(ConnectionPage::Downloads)
                                        && available > 0)
                                        .then(|| available.to_string());
                                    let counted = badge.as_ref().map(|count| {
                                        let text = tr("Plug-ins you can install: {count}");
                                        format!("{description}\n{}", text.replace("{count}", count))
                                    });
                                    let description = counted.as_deref().unwrap_or(description);
                                    let response = ui.add_enabled_ui(
                                        !self.shortcut_editor.editing(),
                                        |ui| {
                                            settings_page_button(
                                                ui,
                                                selected,
                                                label,
                                                description,
                                                icon,
                                                badge.as_deref(),
                                            )
                                        },
                                    ).inner;
                                    if response.clicked() {
                                        self.page = page;
                                    }
                                    if response.gained_focus() || (selected && reveal) {
                                        response.scroll_to_me(None);
                                    }
                                }
                                ui.add_space(4.0);
                            }
                        });
                });
                let (_, divider) = ui.allocate_space(egui::vec2(6.0, 0.0));
                let (label, description, _) = self.page.navigation();
                ui.vertical(|ui| {
                    ui.set_width(width - sidebar_width - 6.0 - 2.0 * ui.spacing().item_spacing.x);
                    egui::ScrollArea::both()
                        .id_salt(label)
                        .max_height(height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.heading(tr(label));
                            ui.small(tr(description));
                            ui.separator();
                            if self.page == Page::Plugins {
                                self.plugin_scan_editor.check_history(
                                    ui,
                                    &self.plugin_catalog,
                                    || self.current.plugin_scan_paths.roots(self.plugin_scan_root.as_deref()),
                                    lang,
                                );
                                self.plugin_visibility_editor.show(
                                    ui,
                                    lang,
                                    catalog,
                                    &self.plugin_scan_editor,
                                    &mut draft.plugin_visibility,
                                );
                                ui.separator();
                                let setting = settings_switch(
                                    ui,
                                    &mut draft.open_plugin_editor_on_insert,
                                    tr("Open plug-in editor on insert"),
                                );
                                if cfg!(target_os = "linux") {
                                    setting.on_hover_text(tr("Allow approved plug-ins to access your X11 display when inserted."));
                                }
                                settings_switch(
                                    ui,
                                    &mut draft.save_plugin_card_pictures,
                                    tr("Save pictures of approved plug-in windows on track device cards"),
                                );
                                ui.small(tr("Applies to new editor sessions. Pictures may include private names or paths and are saved with the project and its history."));
                                ui.separator();
                                let selected = self.plugin_scan_editor.show(
                                    ui,
                                    lang,
                                    &mut draft.plugin_scan_paths,
                                    plugin_target.as_ref().is_some_and(|(editor, _)| editor.can_review_discovered_plugins()),
                                    self.plugin_scan_root.as_deref(),
                                );
                                if let Some((editor, session)) = plugin_target.as_mut() {
                                    if let Some(selected) = selected {
                                        match selected {
                                            plugin_scan::Candidate::File(format, path) => {
                                                editor.select_discovered_plugin(session, format, path)
                                            }
                                            plugin_scan::Candidate::Unit(unit) => {
                                                editor.select_registered_unit(session, unit)
                                            }
                                        }
                                        ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                                    }
                                    if let Some(roots) = editor.review_discovered_plugins(
                                        ui,
                                        lang,
                                        || self.current.plugin_scan_paths.roots(self.plugin_scan_root.as_deref()),
                                        self.plugin_scan_root.as_ref().map(|root| root.join(storage::LOGS)),
                                    ) {
                                        self.plugin_scan_editor.search(roots, lang, true);
                                    }
                                }
                            } else if self.page == Page::Updates {
                                self.updates.show(ui, draft, self.current.last_update_check);
                                ui.small(tr("Automatic checks also look for translations and download your saved language if it is missing."));
                            } else if self.page == Page::Connections {
                                self.connections.show(ui, &translation);
                            } else if self.page == Page::Language {
                                if self.current.automatic_update_checks && draft.automatic_update_checks {
                                    self.translation_catalog.check_list(ctx);
                                }
                                if draft.language_restart_pending(&self.startup_translation) {
                                    ui.small(tr("Restart NDMS to apply the language everywhere."));
                                }
                                draft.translations.show(
                                    ui,
                                    &mut draft.language,
                                    (&self.current.translations, self.current.language),
                                    &translation,
                                    &mut self.translation_error,
                                    &mut self.translation_catalog,
                                );
                            } else if self.page == Page::Graphics {
                                self.graphics.show(
                                    ui,
                                    lang,
                                    &mut draft.graphics_options,
                                    &mut draft.show_graphics_fps,
                                );
                            } else {
                                // PreferencesWindow.cs 732: inputs, controllers, then MPE.
                                if self.page == Page::Midi {
                                    refresh_midi = midi_input_choices(
                                        ui,
                                        draft,
                                        &self.performance_midi_connections,
                                    );
                                    ui.separator();
                                    ui.strong(tr("Controllers"));
                                    connection_panel(ConnectionPage::Controllers, ui, draft);
                                    ui.separator();
                                }
                                self.page.show(
                                    ui,
                                    draft,
                                    (&mut self.appearance_editor, &self.catalog_themes),
                                    (&mut self.shortcut_editor, tools),
                                    can_change_storage,
                                    &mut connection_panel,
                                );
                                // A custom colour is kept when its picker closes.
                                kept = self.page == Page::Appearance
                                    && !self.appearance_editor.picking()
                                    && (picking || draft.appearance_choices() != before);
                                if self.page == Page::Library {
                                    ui.separator();
                                    storage::show(
                                        ui,
                                        &translation,
                                        self.plugin_scan_root.as_deref(),
                                        &mut self.storage_error,
                                    );
                                }
                            }
                        });
                });
                divider.center().x
            });
            // A vertical Separator would use the previous modal height on every repaint.
            ui.painter().vline(
                row.inner,
                row.response.rect.y_range(),
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
            ui.separator();
            if let Some(error) = &self.graphics.save_error {
                ui.label(format!("{}: {error}", tr("Could not save graphics settings")));
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr("Restore defaults")).clicked() {
                    let translations = std::mem::take(&mut draft.translations);
                    let startup_language_override = draft.startup_language_override.take();
                    *draft = Preferences {
                        midi_inventory: draft.midi_inventory.take(),
                        ..Preferences::default()
                    };
                    draft.translations = translations;
                    draft.startup_language_override = startup_language_override;
                    draft.translations.use_builtin();
                    self.translation_error = None;
                    self.translation_catalog.discard();
                    self.appearance_editor.reset_accent();
                    self.shortcut_editor = shortcuts::Editor::default();
                    self.plugin_visibility_editor = plugin_visibility::Editor::default();
                    self.plugin_scan_editor = plugin_scan::Editor::default();
                }
                cancel = ui.button(tr("Cancel")).clicked();
                let can_commit = !self.translation_catalog.editing_locked();
                apply = ui
                    .add_enabled(
                        can_commit && !self.shortcut_editor.editing(),
                        theme::primary_button(tr("Apply")),
                    )
                    .clicked();
                let restart_kind = match self.page {
                    Page::Updates if self.updates.ready() => Some(Restart::Update),
                    Page::Language if draft.language_restart_pending(&self.startup_translation) => {
                        Some(Restart::Language)
                    }
                    Page::Graphics if self.graphics.can_restart(draft.graphics_options) => {
                        Some(Restart::Graphics)
                    }
                    _ => None,
                };
                if let Some(kind) = restart_kind
                    && ui
                        .add_enabled(can_commit, egui::Button::new(tr("Apply and restart")))
                        .clicked()
                {
                    apply = true;
                    restart = Some(kind);
                }
            });
        });
        let changed = before != draft.appearance_choices();
        if kept {
            self.current.keep_appearance(draft.appearance_choices());
            if let Some(themes) = self.appearance_editor.catalog() {
                self.themes = themes.clone();
            }
        }
        let refreshed = self.appearance_editor.take_refreshed();
        if self.appearance_editor.take_catalog_reload() {
            self.catalog_themes.refresh(ctx);
        }
        if !can_change_storage {
            draft.stream_wav = self.current.stream_wav;
            draft.lookahead = self.current.lookahead;
            draft.render_workers = self.current.render_workers;
        }
        if apply
            && (draft.graphics_options != self.current.graphics_options
                || self.page == Page::Graphics && self.graphics.needs_repair())
            && let Err(error) = self.graphics.save(draft.graphics_options)
        {
            self.graphics.save_error = Some(error.to_string());
            ctx.request_repaint();
            return;
        }
        let close = apply || cancel || modal.should_close();
        if !close && let Some(theme) = self.appearance_editor.submission.take() {
            self.connections.review(&theme);
            self.page = Page::Connections;
            self.reveal_settings_page = true;
            ctx.request_repaint();
        }
        if close || self.page != Page::Connections {
            self.connections.leave();
        }
        if close || self.page != Page::Appearance {
            theme::list_card_fonts(ctx, []);
        }
        if close {
            self.translation_catalog.discard();
            self.plugin_scan_editor = plugin_scan::Editor::default();
            if let Some((editor, _)) = plugin_target {
                editor.cancel_plugin_inventory();
            }
        }
        if apply {
            if draft.language != self.current.language
                || draft.translations != self.current.translations
            {
                self.translation_catalog.language_changed(draft);
            }
            draft.audio_input_setups.retain(|_, setup| {
                setup.normalize();
                !setup.is_empty()
            });
            let mut clip_panel = self.current.clip_panel;
            clip_panel.wheel_quarters = draft.clip_panel.wheel_quarters;
            if draft.plugin_scan_paths != self.current.plugin_scan_paths {
                self.browser_scans = plugin_scan::Editor::default();
            }
            self.current = Preferences {
                mcp_listener: self.current.mcp_listener.take(),
                remote_listener: self.current.remote_listener,
                last_update_check: self.current.last_update_check,
                clip_panel,
                clip_tools: self.current.clip_tools,
                dock_sizes: std::mem::take(&mut self.current.dock_sizes),
                recent_instruments: std::mem::take(&mut self.current.recent_instruments),
                ..self.draft.take().unwrap()
            };
            self.restart_for_settings = restart;
            if let Some(catalog) = self.appearance_editor.take_catalog() {
                self.themes = catalog;
            }
            if changed || refreshed {
                self.render_appearance(ctx);
            }
        } else if close {
            self.draft = None;
            self.appearance_editor.take_catalog();
            self.render_appearance(ctx);
        } else if changed || refreshed {
            self.render_appearance(ctx);
        }
        if refresh_midi {
            self.set_midi_inventory(ndms_io::inventory().map_err(|e| e.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    pub(super) struct Store(String);

    impl eframe::Storage for Store {
        fn get_string(&self, _: &str) -> Option<String> {
            Some(self.0.clone())
        }
        fn set_string(&mut self, _: &str, value: String) {
            self.0 = value;
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn f1984_settings_sidebar_groups_pages_in_order_and_exposes_descriptions() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let mut settings = Settings::default();
        settings.open();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(920.0, 700.0),
                )),
                ..Default::default()
            },
            |ctx| {
                settings.show(ctx, true, &[], &[], None, |_, _, _| {});
                ctx.fonts_mut(|fonts| {
                    for &(_, pages) in SETTINGS_NAVIGATION {
                        for &page in pages {
                            let (label, _, icon) = page.navigation();
                            assert!(
                                fonts.has_glyph(&egui::FontId::proportional(14.0), icon),
                                "{label} icon {icon} is unavailable"
                            );
                        }
                    }
                });
            },
        );
        let update = output.platform_output.accesskit_update.unwrap();
        let mut sidebar = update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                let pos = node.bounds()?;
                if let Some(description) = node.description() {
                    assert!(!description.is_empty());
                    Some((pos.y0, node.label()?))
                } else {
                    let value = node.value()?;
                    matches!(
                        value,
                        "Devices" | "Remote control" | "Plug-ins" | "Downloads" | "General"
                    )
                    .then_some((pos.y0, value))
                }
            })
            .collect::<Vec<_>>();
        sidebar.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(
            sidebar
                .into_iter()
                .map(|(_, label)| label)
                .collect::<Vec<_>>(),
            [
                "Devices",
                "Audio engine",
                "Outputs",
                "Inputs",
                "MIDI",
                "Gamepads",
                "Remote control",
                "Remote",
                "AI control (MCP)",
                // PreferencesWindow.cs:86.
                "Assistant model",
                "Plug-ins",
                "Plug-ins",
                // Nota.App/PreferencesWindow.cs:91-94 puts Downloads between these groups.
                "Downloads",
                "Downloads",
                "General",
                "Appearance",
                "Layout",
                "Graphics",
                "Language",
                "Editing",
                "Library",
                // PreferencesWindow.cs:104-106.
                "Shortcuts",
                "Connections",
                "Updates",
            ],
        );
    }

    #[test]
    fn f1984_compact_japanese_settings_scroll_to_keyboard_focus_and_deep_link() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 300.0));
        let mut settings = Settings::default();
        settings.current.language = Language::Japanese;
        settings.open();
        let time = std::cell::Cell::new(0.0);
        let frame = |settings: &mut Settings, key: Option<Key>| {
            time.set(time.get() + 0.5);
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time.get()),
                    events: key
                        .map(|key| Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: Modifiers::NONE,
                        })
                        .into_iter()
                        .collect(),
                    ..Default::default()
                },
                |ctx| settings.show(ctx, true, &[], &[], None, |_, _, _| {}),
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let first = frame(&mut settings, None);
        let shortcut = first
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some("ショートカット")
                    && node.description() == Some("キーボードショートカットの設定")
            })
            .unwrap()
            .0;

        let mut update = frame(&mut settings, None);
        let pages: usize = SETTINGS_NAVIGATION
            .iter()
            .map(|(_, pages)| pages.len())
            .sum();
        // PreferencesWindow.cs:103-106 lists Library, Shortcuts, Connections and Updates.
        let mut visited_library = false;
        for _ in 0..=pages {
            if update.focus == shortcut {
                break;
            }
            update = frame(&mut settings, Some(Key::Tab));
            visited_library |= update
                .nodes
                .iter()
                .any(|(id, node)| *id == update.focus && node.label() == Some("ライブラリ"));
        }
        assert!(visited_library);
        assert_eq!(update.focus, shortcut);
        let focused = frame(&mut settings, None);
        let bounds = |id| {
            focused
                .nodes
                .iter()
                .find(|(node_id, _)| *node_id == id)
                .unwrap()
                .1
                .bounds()
                .unwrap()
        };
        let footer = focused
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("適用"))
            .unwrap()
            .0;
        assert!(bounds(shortcut).y1 < bounds(footer).y0);
        frame(&mut settings, Some(Key::Enter));
        assert!(settings.showing_shortcuts());
        frame(&mut settings, Some(Key::Escape));
        assert!(!settings.is_open());
        settings.open();
        assert!(settings.showing_shortcuts());

        settings.open_graphics();
        frame(&mut settings, None);
        let graphics = frame(&mut settings, None);
        assert!(graphics.nodes.iter().any(|(_, node)| {
            node.label() == Some("グラフィックス")
                && node.description() == Some("ウィンドウの描画方式")
                && node.toggled() == Some(egui::accesskit::Toggled::True)
        }));
        let (footer_top, footer_right) = graphics
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("適用")).then(|| {
                    let bounds = node.bounds().unwrap();
                    assert!(bounds.y1 <= f64::from(screen.bottom()));
                    (bounds.y0, bounds.x1)
                })
            })
            .unwrap();
        assert!(footer_right <= f64::from(screen.right()));
        let selected = graphics
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("グラフィックス")).then(|| node.bounds().unwrap())
            })
            .unwrap();
        assert!(selected.y0 >= f64::from(screen.top()));
        assert!(selected.y1 < footer_top);
    }

    #[test]
    fn f1984_large_switch_wraps_and_responds_to_keyboard_and_label_click() {
        use egui::accesskit::{Role, Toggled};

        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let label = "Open the detail panel when you select a track or clip";
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(146.0, 160.0));
        let mut on = false;
        let mut frame = |events: Vec<Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        settings_switch(ui, &mut on, label);
                    });
                },
            )
        };
        let output = frame(vec![]);
        let update = output.platform_output.accesskit_update.as_ref().unwrap();
        let (id, node) = update
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap();
        assert_eq!(node.role(), Role::Switch);
        assert_eq!(node.toggled(), Some(Toggled::False));
        let bounds = node.bounds().unwrap();
        assert!(bounds.x1 <= f64::from(screen.right()));
        assert!(bounds.y1 - bounds.y0 > 24.0);

        let rect_for_size = |output: &egui::FullOutput, size| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(rect) if rect.rect.size() == size => Some(rect.rect),
                    _ => None,
                })
                .unwrap()
        };
        let track = rect_for_size(&output, egui::vec2(28.0, 16.0));
        let left_knob = rect_for_size(&output, egui::vec2(12.0, 12.0));
        assert!(left_knob.center().x < track.center().x);

        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let focused = frame(vec![key(Key::Tab)])
            .platform_output
            .accesskit_update
            .unwrap();
        assert_eq!(focused.focus, *id);
        let output = frame(vec![key(Key::Space)]);
        let state = |output: &egui::FullOutput| {
            output
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find(|(node_id, _)| node_id == id)
                .unwrap()
                .1
                .toggled()
        };
        assert_eq!(state(&output), Some(Toggled::True));
        let right_knob = rect_for_size(&output, egui::vec2(12.0, 12.0));
        assert!(right_knob.center().x > track.center().x);

        let pos = egui::pos2(track.right() + 12.0, track.center().y);
        let click = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(pos), click(true)]);
        assert_eq!(state(&frame(vec![click(false)])), Some(Toggled::False));
    }

    #[test]
    fn render_workers_can_be_applied_only_while_the_device_is_stopped() {
        use egui::{RawInput, accesskit};
        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let mut settings = Settings::default();
        settings.current.language = Language::Japanese;
        settings.page = Page::Connection(ConnectionPage::Audio);
        settings.open();
        let frame = |settings: &mut Settings, stopped, events| {
            ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| settings.show(ctx, stopped, &[], &[], None, |_, _, _| ()),
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let click = |settings: &mut Settings, prior: &accesskit::TreeUpdate, label, stopped| {
            let target = prior
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
                .map(|(id, _)| *id)
                .unwrap_or_else(|| panic!("missing {label}"));
            frame(
                settings,
                stopped,
                vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target,
                    data: None,
                })],
            )
        };
        let initial = frame(&mut settings, true, vec![]);
        assert!(
            initial
                .nodes
                .iter()
                .any(|(_, node)| node.value() == Some("レンダリングの補助スレッド上限"))
        );
        let options = click(&mut settings, &initial, "自動", true);
        let selected = click(&mut settings, &options, "2", true);
        assert_eq!(settings.preview().render_workers, Some(2));
        click(&mut settings, &selected, "適用", true);
        assert_eq!(settings.current.render_workers, Some(2));

        settings.open();
        settings.draft.as_mut().unwrap().render_workers = Some(0);
        let selected = frame(&mut settings, true, vec![]);
        assert_eq!(settings.preview().render_workers, Some(0));
        assert!(
            selected
                .nodes
                .iter()
                .any(|(_, node)| node.value() == Some("オフ"))
        );
        // Recording starts before Apply. Leave the active graph unchanged.
        click(&mut settings, &selected, "適用", false);
        assert!(!settings.is_open());
        assert_eq!(settings.current.render_workers, Some(2));
    }

    #[test]
    fn render_workers_default_to_auto_and_roundtrip_independently_of_lookahead() {
        let mut store = Store("(classic:true,lookahead:true)".into());
        let mut prefs = Preferences::load(Some(&store));
        assert_eq!(prefs.render_workers, None);
        for count in [Some(0), Some(3), Some(100), None] {
            prefs.render_workers = count;
            eframe::set_value(&mut store, "preferences", &prefs);
            let reopened = Preferences::load(Some(&store));
            assert_eq!(reopened.render_workers, count.map(|n| n.min(64)));
            assert!(reopened.classic && reopened.lookahead);
        }
    }

    #[test]
    fn f1984_velocity_wheel_direction_applies_from_shortcuts_and_survives_restart() {
        use egui::{Event, RawInput, accesskit};
        let mut storage = Store("(classic:true)".into());
        let mut settings = Settings {
            current: Preferences::load(Some(&storage)),
            ..Settings::default()
        };
        assert!(!settings.current.piano_roll_velocity_wheel_reversed);
        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, true);
        let frame = |settings: &mut Settings, events| {
            ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    settings.show(ctx, true, &[], &[], None, |_, _, _| ());
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        settings.open_shortcuts();
        let mut tree = frame(&mut settings, vec![]);
        for label in ["Wheel up lowers velocity", "Apply"] {
            let target = tree
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
                .unwrap_or_else(|| panic!("missing {label}"))
                .0;
            tree = frame(
                &mut settings,
                vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target,
                    data: None,
                })],
            );
            if label != "Apply" {
                assert!(settings.preview().piano_roll_velocity_wheel_reversed);
                assert!(!settings.current.piano_roll_velocity_wheel_reversed);
            }
        }
        assert!(settings.current.piano_roll_velocity_wheel_reversed);
        eframe::set_value(&mut storage, "preferences", &settings.current);
        let saved = Preferences::load(Some(&storage));
        assert!(saved.piano_roll_velocity_wheel_reversed && saved.classic);
    }

    /// PreferencesWindow.cs 1330-1365: Off, then quarters up to twice.
    #[test]
    fn f1984_velocity_wheel_step_applies_from_shortcuts_and_keeps_the_clip_panel() {
        use egui::{Event, RawInput, accesskit};
        let mut storage = Store("(classic:true)".into());
        let mut settings = Settings {
            current: Preferences::load(Some(&storage)),
            ..Settings::default()
        };
        settings.current.clip_panel.track_mode = true;
        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, true);
        let frame = |settings: &mut Settings, events| {
            ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    settings.show(ctx, true, &[], &[], None, |_, _, _| ());
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let press = |settings: &mut Settings, tree: &accesskit::TreeUpdate, label: &str| {
            let named =
                |node: &accesskit::Node| node.label() == Some(label) || node.value() == Some(label);
            let (target, _) = tree
                .nodes
                .iter()
                .find(|(_, node)| named(node) && node.supports_action(accesskit::Action::Click))
                .unwrap_or_else(|| panic!("missing {label}"));
            let click = Event::AccessKitActionRequest(accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target: *target,
                data: None,
            });
            frame(settings, vec![click]);
            frame(settings, vec![])
        };
        settings.open_shortcuts();
        frame(&mut settings, vec![]);
        let tree = frame(&mut settings, vec![]);
        let choices = press(&mut settings, &tree, "1×");
        for amount in [
            "Off", "0.25×", "0.5×", "0.75×", "1.25×", "1.5×", "1.75×", "2×",
        ] {
            assert!(
                choices
                    .nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some(amount)),
                "{amount}"
            );
        }
        let tree = press(&mut settings, &choices, "1.75×");
        assert_eq!(settings.preview().clip_panel.wheel_quarters, 7);
        assert_eq!(settings.current.clip_panel.wheel_quarters, 4);
        press(&mut settings, &tree, "Apply");
        assert_eq!(settings.current.clip_panel.wheel_quarters, 7);
        assert!(settings.current.clip_panel.track_mode);
        eframe::set_value(&mut storage, "preferences", &settings.current);
        let saved = Preferences::load(Some(&storage));
        assert_eq!(saved.clip_panel.wheel_quarters, 7);
        assert!(saved.clip_panel.track_mode && saved.classic);
    }

    #[test]
    fn f0120_transport_time_preference_defaults_to_bars_and_roundtrips() {
        let mut storage = Store("(classic:true)".into());
        let mut preferences = Preferences::load(Some(&storage));
        assert!(preferences.classic);
        assert!(!preferences.transport_show_time);
        preferences.transport_show_time = true;
        eframe::set_value(&mut storage, "preferences", &preferences);
        let reopened = Preferences::load(Some(&storage));
        assert!(reopened.transport_show_time);
        assert!(reopened.classic);
    }

    #[test]
    fn midi_mpe_settings_apply_and_persist_the_selected_range_and_toggle() {
        use egui::{Event, RawInput, accesskit};

        let mut storage = Store("(classic:true)".into());
        let current = Preferences::load(Some(&storage));
        assert!(current.performance_midi_inputs.is_empty());
        assert_eq!(
            current.midi_mpe,
            MpeInputPreferences {
                enabled: true,
                bend_range: MpeBendRange::Semitones48
            }
        );

        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, current.classic);
        let mut settings = Settings {
            current,
            ..Settings::default()
        };
        settings.set_midi_inventory(Ok(ndms_io::MidiInventory {
            backend: Some("synthetic"),
            inputs: vec![ndms_io::MidiPortInfo {
                id: -35,
                name: "Test keyboard".into(),
            }],
            outputs: Vec::new(),
            error: None,
        }));
        settings.open();
        let frame = |settings: &mut Settings, events| {
            ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    settings.show(ctx, true, &[], &[], None, |_, _, _| ());
                },
            )
        };
        let click = |settings: &mut Settings, prior: &egui::FullOutput, text| {
            let target = prior
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(text) || node.value() == Some(text))
                .map(|(id, _)| *id)
                .unwrap_or_else(|| panic!("missing Settings control {text}"));
            frame(
                settings,
                vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target,
                    data: None,
                })],
            )
        };

        let first = frame(&mut settings, vec![]);
        let midi = click(&mut settings, &first, "MIDI");
        let midi_accessibility = midi.platform_output.accesskit_update.as_ref().unwrap();
        for (label, state) in [
            ("Enable MPE input", accesskit::Toggled::True),
            ("Test keyboard", accesskit::Toggled::False),
        ] {
            assert!(midi_accessibility.nodes.iter().any(|(_, node)| {
                node.label() == Some(label)
                    && node.role() == accesskit::Role::Switch
                    && node.toggled() == Some(state)
            }));
        }
        let ranges = click(&mut settings, &midi, "±48 semitones");
        let selected = click(&mut settings, &ranges, "±96 semitones");
        assert_eq!(
            settings.preview().midi_mpe.bend_range,
            MpeBendRange::Semitones96
        );
        let disabled = click(&mut settings, &selected, "Enable MPE input");
        assert!(
            disabled
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| node.value() == Some("±96 semitones") && node.is_disabled())
        );
        assert_eq!(settings.current.midi_mpe, MpeInputPreferences::default());

        let chosen = click(&mut settings, &disabled, "Test keyboard");
        assert!(settings.current.performance_midi_inputs.is_empty());
        assert_eq!(
            settings.preview().performance_midi_inputs,
            BTreeSet::from([-35])
        );
        click(&mut settings, &chosen, "Apply");
        eframe::set_value(&mut storage, "preferences", &settings.current);
        let reopened = Preferences::load(Some(&storage));
        assert_eq!(
            reopened.midi_mpe,
            MpeInputPreferences {
                enabled: false,
                bend_range: MpeBendRange::Semitones96
            }
        );
        assert!(reopened.classic);
        assert_eq!(reopened.performance_midi_inputs, BTreeSet::from([-35]));
    }

    #[test]
    fn f2070_midi_settings_keep_waiting_inputs_enabled_and_persisted() {
        use egui::{Event, RawInput, accesskit};
        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let mut storage = Store(format!(
            "(language:English,performance_midi_inputs:{:?})",
            (2..=17).rev().collect::<Vec<_>>()
        ));
        let mut settings = Settings {
            current: Preferences::load(Some(&storage)),
            ..Default::default()
        };
        settings.set_midi_inventory(Ok(ndms_io::MidiInventory {
            backend: Some("synthetic"),
            inputs: (1..=17)
                .map(|id| ndms_io::MidiPortInfo {
                    id,
                    name: format!("Keyboard {id}"),
                })
                .collect(),
            outputs: Vec::new(),
            error: None,
        }));
        settings.set_performance_midi_connections(
            (2..=17).map(|id| (id, PerformanceMidiConnection::Connected)),
        );
        settings.open();
        settings.open_midi();
        let frame = |settings: &mut Settings, events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 1000.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| settings.show(ctx, true, &[], &[], None, |_, _, _| ()),
            )
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
        };
        let click = |settings: &mut Settings,
                     nodes: &[(accesskit::NodeId, accesskit::Node)],
                     label| {
            let (target, node) = nodes
                .iter()
                .find(|(_, node)| {
                    node.label() == Some(label) && node.supports_action(accesskit::Action::Click)
                })
                .unwrap_or_else(|| panic!("missing MIDI setting {label}"));
            assert!(!node.is_disabled(), "{label} is disabled");
            frame(
                settings,
                vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target: *target,
                    data: None,
                })],
            );
            frame(settings, vec![])
        };

        let initial = (2..=17).collect::<Vec<_>>();
        assert_eq!(
            settings.current.approved_midi_ports().collect::<Vec<_>>(),
            initial
        );
        frame(&mut settings, vec![]);
        let nodes = frame(&mut settings, vec![]);
        let nodes = click(&mut settings, &nodes, "Keyboard 1");
        let blocked = "Keyboard 1 · Not connected (16 MIDI input limit)";
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.label() == Some(blocked) && !node.is_disabled())
        );
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Keyboard 17 · Connected"))
        );
        assert_eq!(
            settings.preview().approved_midi_ports().collect::<Vec<_>>(),
            initial
        );
        assert_eq!(
            settings.current.selected_midi_ports().collect::<Vec<_>>(),
            initial
        );
        click(&mut settings, &nodes, "Apply");

        let inventory = settings.midi_inventory().unwrap().clone();
        eframe::set_value(&mut storage, "preferences", &settings.current);
        settings.current = Preferences::load(Some(&storage));
        assert!(settings.midi_inventory().is_none());
        settings.set_midi_inventory(Ok(inventory));
        assert_eq!(
            settings.current.selected_midi_ports().collect::<Vec<_>>(),
            (2..=17).chain([1]).collect::<Vec<_>>()
        );
        assert_eq!(
            settings.current.approved_midi_ports().collect::<Vec<_>>(),
            initial
        );
        settings.open();
        settings.open_midi();
        frame(&mut settings, vec![]);
        let nodes = frame(&mut settings, vec![]);
        let nodes = click(&mut settings, &nodes, "Keyboard 2 · Connected");
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Keyboard 1 · Waiting for connection"))
        );
        assert_eq!(
            settings.current.approved_midi_ports().collect::<Vec<_>>(),
            initial
        );
        click(&mut settings, &nodes, "Apply");
        assert_eq!(
            settings.current.approved_midi_ports().collect::<Vec<_>>(),
            (3..=17).chain([1]).collect::<Vec<_>>()
        );

        let incomplete = Store(
            "(performance_midi_inputs:[-2,8],performance_midi_input_priority:[9,8,8])".into(),
        );
        let prefs = Preferences::load(Some(&incomplete));
        assert_eq!(prefs.approved_midi_ports().collect::<Vec<_>>(), [8, -2]);
    }

    fn keyboards(ids: impl IntoIterator<Item = i32>) -> Result<ndms_io::MidiInventory, String> {
        let port = |id| ndms_io::MidiPortInfo {
            id,
            name: format!("Keyboard {id}"),
        };
        Ok(ndms_io::MidiInventory {
            backend: Some("synthetic"),
            inputs: ids.into_iter().map(port).collect(),
            outputs: Vec::new(),
            error: None,
        })
    }

    /// Settings read from `storage` on a machine that lists these keyboards.
    fn with_keyboards(storage: &Store, ids: impl IntoIterator<Item = i32>) -> Settings {
        let mut settings = Settings {
            current: Preferences::load(Some(storage)),
            ..Default::default()
        };
        settings.current.synthetic_midi = true;
        settings.set_midi_inventory(keyboards(ids));
        settings
    }

    fn active(preferences: &Preferences) -> Vec<i32> {
        preferences.approved_midi_ports().collect()
    }

    /// io/AudioSessionManager.cpp:489-502 remembers only the inputs that were switched off, and
    /// io/midi/MidiTypes.h:12 connects the first 16 of the others.
    #[test]
    fn f0691_f2070_every_input_plays_until_it_is_switched_off() {
        let mut storage = Store(String::new());
        let mut settings = with_keyboards(&storage, [1, 2, 3]);
        assert_eq!(active(&settings.current), [1, 2, 3]);
        assert_eq!(
            settings.selected_midi_sources(),
            [(1, true), (2, true), (3, true)]
        );

        settings.current.set_performance_midi_input(2, false);
        settings.current.set_performance_midi_input(3, false);
        settings.current.set_performance_midi_input(3, true);
        assert_eq!(active(&settings.current), [1, 3]);
        eframe::set_value(&mut storage, "preferences", &settings.current);
        let saved = Preferences::load(Some(&storage));
        assert_eq!(saved.disabled_midi_inputs, BTreeSet::from([2]));
        assert!(saved.performance_midi_inputs.is_empty());

        // A new keyboard plays, one that was switched off stays off, and one that left is gone.
        let mut settings = with_keyboards(&storage, [2, 3, 4]);
        assert_eq!(active(&settings.current), [3, 4]);
        assert_eq!(settings.current.selected_midi_ports().count(), 2);
        settings.set_midi_inventory(keyboards(1..=18));
        let first = (1..=17).filter(|&id| id != 2).collect::<Vec<_>>();
        assert_eq!(active(&settings.current), first);
        assert!(settings.current.midi_input_limit_warning().is_some());
        settings.set_midi_inventory(Err("Offline".into()));
        assert!(active(&settings.current).is_empty());
    }

    #[test]
    fn f2070_settings_from_before_keep_exactly_the_chosen_inputs() {
        for (saved, chosen) in [
            ("(classic:true)", vec![]),
            ("(performance_midi_inputs:[2])", vec![2]),
            (
                "(performance_midi_inputs:[1,3],performance_midi_input_priority:[3,1])",
                vec![3, 1],
            ),
        ] {
            let mut storage = Store(saved.into());
            for _ in 0..2 {
                let settings = with_keyboards(&storage, [1, 2, 3, 4]);
                assert_eq!(active(&settings.current), chosen, "{saved}");
                eframe::set_value(&mut storage, "preferences", &settings.current);
            }

            // The switch changes what happens to the next keyboard, and no listed one.
            let mut settings = with_keyboards(&storage, [1, 2, 3, 4]);
            settings.current.set_play_new_midi_inputs(true);
            assert_eq!(active(&settings.current), chosen, "{saved}");
            eframe::set_value(&mut storage, "preferences", &settings.current);
            let mut settings = with_keyboards(&storage, [1, 2, 3, 4, 5]);
            let mut with_new = chosen.clone();
            with_new.push(5);
            assert_eq!(active(&settings.current), with_new, "{saved}");

            settings.current.set_play_new_midi_inputs(false);
            assert_eq!(active(&settings.current), with_new, "{saved}");
            settings.set_midi_inventory(keyboards(1..=6));
            assert_eq!(active(&settings.current), with_new, "{saved}");
        }
    }

    #[test]
    fn f2070_the_midi_page_switches_a_playing_input_off() {
        use egui::{Event, RawInput, accesskit};
        let ctx = Context::default();
        ctx.enable_accesskit();
        theme::install_offscreen(&ctx, false);
        let mut settings = with_keyboards(&Store(String::new()), [1, 2]);
        settings.current.language = Language::English;
        settings.open();
        settings.open_midi();
        let frame = |settings: &mut Settings, events| {
            let input = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 1000.0),
                )),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                settings.show(ctx, true, &[], &[], None, |_, _, _| ())
            })
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
        };
        let click = |settings: &mut Settings, label| {
            frame(settings, vec![]);
            let nodes = frame(settings, vec![]);
            let (target, _) = nodes
                .iter()
                .find(|(_, node)| {
                    node.label() == Some(label) && node.supports_action(accesskit::Action::Click)
                })
                .unwrap_or_else(|| panic!("missing {label}"));
            let press = Event::AccessKitActionRequest(accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target: *target,
                data: None,
            });
            frame(settings, vec![press]);
        };
        click(&mut settings, "Keyboard 2 · Waiting for connection");
        assert_eq!(active(&settings.current), [1, 2]);
        click(&mut settings, "Apply");
        assert_eq!(active(&settings.current), [1]);

        settings.open();
        settings.open_midi();
        click(&mut settings, "Keyboard 2");
        click(&mut settings, "Play new MIDI inputs automatically");
        click(&mut settings, "Apply");
        assert_eq!(active(&settings.current), [1, 2]);
        settings.set_midi_inventory(keyboards(1..=3));
        assert_eq!(active(&settings.current), [1, 2]);
    }

    #[test]
    fn gamepad_preferences_are_opt_in_and_preserve_the_octave() {
        let mut storage = Store("(classic:true)".into());
        let mut preferences = Preferences::load(Some(&storage));
        assert!(!preferences.gamepad_enabled);
        assert_eq!(preferences.gamepad_octave, 0);
        preferences.gamepad_enabled = true;
        preferences.gamepad_octave = -3;
        eframe::set_value(&mut storage, "preferences", &preferences);
        let reopened = Preferences::load(Some(&storage));
        assert!(reopened.gamepad_enabled);
        assert_eq!(reopened.gamepad_octave, -3);
    }

    #[test]
    fn f0377_auto_arm_is_opt_in_and_persists_as_a_preference() {
        let mut storage = Store("(classic:true)".into());
        let mut preferences = Preferences::load(Some(&storage));
        assert!(!preferences.arm_on_select);
        preferences.arm_on_select = true;
        eframe::set_value(&mut storage, "preferences", &preferences);
        assert!(Preferences::load(Some(&storage)).arm_on_select);
    }

    #[test]
    fn edit_grid_preferences_load_older_profiles_and_save_each_editor_independently() {
        use crate::edit_grid::{EditGrid, PhraseBars};
        let mut storage = Store("(classic:true,piano_roll_label_all_notes:true)".into());
        let mut prefs = Preferences::load(Some(&storage));
        assert!(prefs.classic && prefs.piano_roll_label_all_notes);
        assert_eq!(prefs.phrase_bars, PhraseBars::Off);
        let meter = ndms_transport::MeterMap::default();
        let snap = |settings, beat| {
            EditGrid {
                meter: &meter,
                settings,
                zoom: 32.0,
                bar: 4.0,
            }
            .snap(beat)
        };
        assert_eq!(snap(prefs.arrangement_grid, 0.28), 0.5);
        assert_eq!(snap(prefs.clip_grid, 0.28), 0.5);

        let ctx = egui::Context::default();
        let events = [Key::Num5, Key::Num3]
            .into_iter()
            .map(|key| Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            })
            .collect();
        let _ = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                crate::edit_grid::shortcuts(ctx, &prefs, &mut actions);
                for action in actions {
                    let crate::Action::Grid(id, _) = action else {
                        unreachable!()
                    };
                    prefs.clip_grid.apply(id);
                }
            },
        );
        prefs.phrase_bars = PhraseBars::Sixteen;
        eframe::set_value(&mut storage, "preferences", &prefs);
        let loaded = Preferences::load(Some(&storage));
        assert_eq!(loaded.phrase_bars, PhraseBars::Sixteen);
        assert_eq!(loaded.arrangement_grid, prefs.arrangement_grid);
        assert_eq!(loaded.clip_grid, prefs.clip_grid);
        assert_eq!(snap(loaded.arrangement_grid, 0.28), 0.5);
        assert!((snap(loaded.clip_grid, 0.28) - 1.0 / 3.0).abs() < 1e-12);
        assert!(loaded.classic && loaded.piano_roll_label_all_notes);
    }

    #[test]
    fn new_shortcuts_preserve_existing_assignments() {
        let mut store = Store::default();
        let defaults = Preferences::default();
        for (action, key) in [
            (Export, SaveAs),
            (Export, SaveVersionWithNote),
            (SaveAs, Save),
            (Export, Consolidate),
            (Export, Record),
            (Export, RetryTake),
            (Export, Loop),
            (Export, LoopRecordMode),
            (Export, BrowserBack),
            (Export, BrowserForward),
            (Export, BrowserUp),
            (Export, BrowserEditPath),
        ] {
            let mut old = Preferences::default();
            old.shortcuts.insert(action, defaults.binding(key));
            old.shortcuts
                .insert(Rename, KeyboardShortcut::new(Modifiers::NONE, Key::F5));
            eframe::set_value(&mut store, "preferences", &old);
            let loaded = Preferences::load(Some(&store));
            assert_eq!(loaded.conflict(), None);
            assert_eq!(loaded.binding(action), defaults.binding(key));
            assert_eq!(loaded.binding(Rename), old.binding(Rename));
            assert_ne!(loaded.binding(key), defaults.binding(key));
        }

        let mut old = Preferences::default();
        let period = Some(defaults.binding(RetryTake));
        old.alternate_shortcuts.insert(Export, period);
        eframe::set_value(&mut store, "preferences", &old);
        let loaded = Preferences::load(Some(&store));
        assert_eq!(loaded.conflict(), None);
        assert_eq!(loaded.slot_binding(Export, Slot::Alternative), period);
        assert_ne!(loaded.slot_binding(RetryTake, Slot::Primary), period);
    }

    #[test]
    fn f1916_light_theme_trial_restores_both_styles_and_uses_scaled_radii() {
        let ctx = Context::default();
        let mut settings = Settings::default();
        theme::apply(&ctx, false);
        let dark = ctx.style();
        let light = ctx.style_of(egui::Theme::Light);
        let mut data = theme::templates().studio.data().clone();
        data["id"] = serde_json::json!("light-paper");
        data["kind"] = serde_json::json!("light");
        data["colors"]["Panel"] = serde_json::json!("#F5F2EF");
        data["radius"] = serde_json::json!({"scale":1.5,"steps":{"field":2}});
        let draft = ndms_mcp::theme_template(data).unwrap();
        assert!(settings.try_mcp_theme(&ctx, &draft));
        settings.sync_os_appearance(&ctx);
        assert_eq!(ctx.theme(), egui::Theme::Light);
        let shown = ctx.style();
        assert!(!shown.visuals.dark_mode);
        assert_eq!(
            shown.visuals.window_fill,
            egui::Color32::from_rgb(245, 242, 239)
        );
        assert_eq!(shown.visuals.window_corner_radius.nw, 14); // SkinGeometry.cs:34,61
        assert_eq!(shown.visuals.widgets.inactive.corner_radius.nw, 2);
        assert!(settings.try_mcp_theme(&ctx, &theme::templates().studio));
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert_eq!(ctx.style_of(egui::Theme::Light), light);
        settings.revert_mcp_theme();
        assert_eq!(ctx.style(), dark);
    }

    #[test]
    fn mcp_theme_preview_applies_actual_egui_colours_and_restores_on_revert() {
        let mut settings = Settings::default();
        let ctx = Context::default();
        theme::apply(&ctx, false);
        let original = ctx.style().visuals.window_fill;
        let templates = theme::templates();
        let mut data = templates.studio.data().clone();
        data["id"] = serde_json::json!("synthetic-preview");
        data["colors"]["Panel"] = serde_json::json!("#63358A");
        data["radius"]["steps"]["card"] = serde_json::json!(14);
        let draft = ndms_mcp::theme_template(data.clone()).unwrap();
        assert!(settings.try_mcp_theme(&ctx, &draft));
        assert_eq!(settings.mcp_preview_id(), Some("synthetic-preview"));
        let shown = ctx.style();
        assert_eq!(
            shown.visuals.window_fill,
            egui::Color32::from_rgb(0x63, 0x35, 0x8A)
        );
        assert_eq!(
            shown.visuals.window_corner_radius,
            egui::CornerRadius::same(14)
        );
        data["colors"]["MiniKeyWhite"] = serde_json::json!("#999999");
        // ThemeAccess.cs:165-171 wears every valid theme.
        assert!(settings.try_mcp_theme(&ctx, &ndms_mcp::theme_template(data).unwrap()));
        assert_eq!(ctx.style().visuals.window_fill, shown.visuals.window_fill);
        assert_eq!(theme::role("MiniKeyWhite"), egui::Color32::from_gray(0x99));
        settings.revert_mcp_theme();
        assert_eq!(settings.mcp_preview_id(), None);
        assert_eq!(ctx.style().visuals.window_fill, original);
        assert!(!settings.current.classic);
    }

    #[test]
    fn approved_mcp_look_updates_the_preference_and_visuals() {
        use ndms_mcp::AppearanceLook;
        let mut settings = Settings::default();
        let ctx = Context::default();
        assert!(settings.apply_mcp_look(&ctx, AppearanceLook::Classic));
        assert_eq!(
            ctx.style().visuals.window_corner_radius,
            egui::CornerRadius::same(3)
        );
        let saved = serde_json::to_value(&settings.current).unwrap();
        assert_eq!(saved["classic"], true);
        settings.open();
        assert!(!settings.apply_mcp_look(&ctx, AppearanceLook::New));
        assert_eq!(
            settings.mcp_appearance_view().stored,
            AppearanceLook::Classic
        );
    }

    #[test]
    fn note_bindings_are_bare_unique_letters_and_round_trip() {
        let bare = |key| KeyboardShortcut::new(Modifiers::NONE, key);
        let mut prefs = Preferences::default();
        assert_eq!(
            prefs
                .piano_keys()
                .into_iter()
                .flatten()
                .map(|key| key.logical_key.name())
                .collect::<String>(),
            "AWSEDFTGYHUJKZXCV"
        );
        assert!(prefs.conflict().is_none());
        prefs.shortcuts.insert(PianoC, bare(Key::X));
        assert!(prefs.conflict().is_some());
        prefs.shortcuts.insert(PianoC, bare(Key::Space));
        assert!(prefs.conflict().is_some());
        prefs
            .shortcuts
            .insert(PianoC, KeyboardShortcut::new(Modifiers::COMMAND, Key::R));
        assert!(prefs.conflict().is_some());
        let free = KeyboardShortcut::new(Modifiers::SHIFT, Key::R);
        prefs.shortcuts.insert(PianoC, free);
        assert!(prefs.conflict().is_none());
        prefs.shortcuts.insert(PianoC, bare(Key::R));
        assert!(prefs.conflict().is_none());
        let decoded: Preferences =
            serde_json::from_value(serde_json::to_value(prefs).unwrap()).unwrap();
        assert_eq!(decoded.piano_keys()[0], Some(bare(Key::R)));
    }

    #[test]
    fn binding_conflict_cancellation_and_persistence() {
        let ctx = Context::default();
        let mut settings = Settings::default();
        settings.open();
        let mut capture = |key| {
            settings.shortcut_editor.edit =
                Some(shortcuts::Edit::Capture(Open, Slot::Primary, None));
            let event = Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: if key == Key::Escape {
                    Modifiers::NONE
                } else {
                    Modifiers::COMMAND
                },
            };
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![event],
                    ..Default::default()
                },
                |ctx| settings.capture(ctx, &[]),
            );
            if key == Key::K {
                settings
                    .shortcut_editor
                    .confirm(settings.draft.as_mut().unwrap());
            }
            (
                settings.shortcut_editor.editing(),
                settings.preview().binding(Open).logical_key,
            )
        };
        assert_eq!(capture(Key::S), (true, Key::O));
        assert_eq!(capture(Key::Escape), (false, Key::O));
        assert_eq!(capture(Key::K), (false, Key::K));
        assert_eq!(settings.current.binding(Open).logical_key, Key::O);
        let bytes = serde_json::to_vec(settings.preview()).unwrap();
        let decoded: Preferences = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded.binding(Open).logical_key, Key::K);
        assert_eq!(decoded.conflict(), None);
        assert_eq!(Language::Japanese.text("fallback"), "fallback");
    }

    #[test]
    fn fullscreen_keeps_f11_and_migrates_only_the_conflicting_assignment() {
        let ctx = Context::default();
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let mut old = Preferences::default();
        old.shortcuts.insert(Rename, FULLSCREEN_BINDING);
        old.shortcuts
            .insert(Export, KeyboardShortcut::new(Modifiers::NONE, Key::F2));
        let mut store = Store::default();
        eframe::set_value(&mut store, "preferences", &old);

        let mut settings = Settings {
            current: Preferences::load(Some(&store)),
            ..Default::default()
        };
        assert_eq!(settings.current.label(&ctx, Fullscreen), "F11");
        assert_eq!(settings.current.label(&ctx, Export), "F2");
        assert_eq!(settings.current.conflict(), None);
        let migrated_rename = settings.current.binding(Rename);

        settings.open();
        settings.shortcut_editor.edit = Some(shortcuts::Edit::Capture(Rename, Slot::Primary, None));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![Event::Key {
                    key: Key::F11,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| settings.capture(ctx, &[]),
        );
        assert!(settings.shortcut_editor.editing());
        assert_eq!(settings.preview().binding(Rename), migrated_rename);
        assert_eq!(settings.preview().label(&ctx, Fullscreen), "F11");
    }

    #[test]
    fn remapped_fullscreen_frees_f11_and_survives_reload() {
        let mut settings = Settings::default();
        settings.open();
        let ctx = Context::default();
        assert!(!Fullscreen.is_fixed());
        for (command, key) in [(Fullscreen, Key::F8), (Rename, Key::F11)] {
            settings.shortcut_editor.edit =
                Some(shortcuts::Edit::Capture(command, Slot::Primary, None));
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ctx| settings.capture(ctx, &[]),
            );
            settings
                .shortcut_editor
                .confirm(settings.draft.as_mut().unwrap());
            assert!(!settings.shortcut_editor.editing());
        }
        let mut store = Store::default();
        eframe::set_value(&mut store, "preferences", settings.preview());
        let prefs = Preferences::load(Some(&store));
        assert_eq!(prefs.label(&ctx, Fullscreen), "F8");
        assert_eq!(prefs.label(&ctx, Rename), "F11");
        let mut input = InputState::default();
        input.events.push(Event::Key {
            key: Key::F8,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        assert!(!prefs.consume(&mut input, Rename));
        assert!(prefs.consume(&mut input, Fullscreen));
        assert!(!prefs.consume(&mut input, Fullscreen));
    }

    #[test]
    fn custom_shortcut_does_not_consume_a_more_specific_binding() {
        let prefs = Preferences::default();
        let mut input = InputState::default();
        input.events.push(Event::Key {
            key: Key::Z,
            pressed: true,
            repeat: false,
            physical_key: None,
            modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
        });
        assert!(!prefs.consume(&mut input, Undo));
        assert!(prefs.consume(&mut input, Redo));
        assert!(!prefs.consume(&mut input, Redo));
    }
}
