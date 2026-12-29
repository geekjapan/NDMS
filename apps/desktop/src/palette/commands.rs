// SPDX-License-Identifier: AGPL-3.0-only
// Commands adapted from Nota CommandCatalog and MainWindow.Commands at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::arrangement::add_track::{AddTrack, KINDS};
use crate::settings::{ConnectionPage, Page, Shortcut::*};
use crate::studio::{SessionSelection, StudioPlayback};
use crate::{Transition, workspace_ui};
use ndms_session::Command;

pub(crate) type Item = (
    Shortcut,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

#[rustfmt::skip]
pub(crate) const CATALOG: &[Item] = &[
    (RollQuantize, "Quantize selected notes", "Piano roll", "roll.quantize", "quantise grid snap align 選択したノートをクオンタイズ 量子化"),
    (RollOctaveUp, "Transpose notes up an octave", "Piano roll", "roll.octaveUp", "pitch shift ノートを1オクターブ上げる"),
    (RollOctaveDown, "Transpose notes down an octave", "Piano roll", "roll.octaveDown", "pitch shift ノートを1オクターブ下げる"),
    (RollFold, "Fold the piano roll", "Piano roll", "roll.fold", "fold scale rows drum pads names hide keys ピアノロールを折り畳む"),
    (RollFitNotes, "Fit to notes", "Piano roll", "roll.fitNotes", "zoom vertical rows height ノートに合わせる"),
    (RollRemoveOutOfScale, "Remove out-of-scale notes", "Piano roll", "roll.removeOutOfScale", "key fix スケール外のノートを削除"),
    (RollRandomize, "Randomize", "Piano roll · Transform", "roll.randomize", "randomise notes clip tools variation ランダム化"),
    (PopOutDetail, "Open detail in its own window", "View", "view.popOutDetail", "detach float pop out 詳細を別ウィンドウで表示"),
    (MidiLearn, "MIDI Learn", "View", "view.midiLearn", "map controller MIDI学習"),
    (EditDuplicate, "Duplicate clips", "Edit", "edit.duplicate", "copy clone クリップを複製"),
    (EditSplit, "Split at playhead", "Edit", "edit.split", "cut slice 再生位置で分割"),
    (EditDuplicateTime, "Duplicate time", "Edit", "edit.duplicateTime", "repeat range 時間を複製"),
    (EditInsertSilence, "Insert silence", "Edit", "edit.insertSilence", "gap space 無音を挿入"),
    (EditCut, "Cut clip", "Edit", "edit.cut", " クリップを切り取り"),
    (EditCopy, "Copy clip", "Edit", "edit.copy", " クリップをコピー"),
    (EditPaste, "Paste at playhead", "Edit", "edit.paste", " 再生位置に貼り付け"),
    (EditPasteLinked, "Paste linked at playhead", "Edit", "edit.pasteLinked", " 再生位置にリンク貼り付け"),
    (EditCopyAcross, "Copy clips to Session or Arrangement", "Edit", "edit.copyToOtherView", "transfer セッションまたはアレンジへコピー"),
    (EditDelete, "Delete clips", "Edit", "edit.delete", "remove erase クリップを削除"),
    (EditSelectAll, "Select all clips", "Edit", "edit.selectAll", "everything すべてのクリップを選択"),
    (EditToggleActive, "Activate or deactivate clips", "Edit", "edit.toggleClipActive", "mute disable クリップの有効切替"),
    (NudgeLeft, "Nudge clips left", "Edit", "arr.nudgeLeft", " クリップを左へ"),
    (NudgeRight, "Nudge clips right", "Edit", "arr.nudgeRight", " クリップを右へ"),
    (NudgeFineLeft, "Nudge clips left finely", "Edit", "arr.nudgeFineLeft", " クリップを少し左へ"),
    (NudgeFineRight, "Nudge clips right finely", "Edit", "arr.nudgeFineRight", " クリップを少し右へ"),
    (MoveToTrackUp, "Move clips to track above", "Edit", "arr.moveToTrackUp", " クリップを上のトラックへ"),
    (MoveToTrackDown, "Move clips to track below", "Edit", "arr.moveToTrackDown", " クリップを下のトラックへ"),
    (GridNarrower, "Narrow grid", "Grid", "grid.narrower", "finer smaller snap グリッドを細かく"),
    (GridWider, "Widen grid", "Grid", "grid.wider", "coarser larger snap グリッドを粗く"),
    (GridTriplets, "Triplets", "Grid", "grid.triplets", "triplet 1/8T swing 三連符"),
    (GridSnap, "Snap to grid", "Grid", "grid.snap", "magnet free グリッドにスナップ"),
    (GridAdaptive, "Adaptive grid", "Grid", "grid.adaptive", "auto zoom fixed 自動グリッド"),
    (ToggleSections, "Toggle sections", "View", "view.toggleSections", "markers locators セクション表示切替"),
    (AutomationMode, "Toggle automation mode", "View", "view.automation", "envelopes lanes オートメーションモード"),
    (LockEnvelopes, "Lock envelopes", "Edit", "edit.lockEnvelopes", "automation pin エンベロープを固定"),
    (ResetSection, "Reset section name", "Edit", "edit.resetSectionName", "default automatic rename section at playhead セクション名をリセット"),
    (EarlierSection, "Move section earlier", "Edit", "edit.moveSectionEarlier", "rearrange reorder section content left before previous at playhead セクションを前へ"),
    (LaterSection, "Move section later", "Edit", "edit.moveSectionLater", "rearrange reorder section content right after next at playhead セクションを後ろへ"),
    (DuplicateSection, "Duplicate section with content", "Edit", "edit.duplicateSectionWithContent", "copy repeat section clips automation ripple at playhead セクションを内容ごと複製"),
    (DeleteSection, "Delete section with content", "Edit", "edit.deleteSectionWithContent", "remove cut section clips automation ripple close gap at playhead セクションを内容ごと削除"),
    (TapTempo, "Tap tempo", "Transport", "transport.tapTempo", "bpm beat tap タップテンポ"),
    (RetryTake, "Discard and retry take", "Transport", "transport.retryTake", "undo restart retry discard take again redo record over punch 録音をやり直す"),
    (ClipTrackMode, "Toggle clip editor track mode", "Piano roll", "roll.trackMode", "track mode whole track all clips every clip piano roll トラックモード切替"),
    (EditSelected, "Edit selected clips together", "Piano roll", "roll.editSelected", "multi clip several open piano roll 選択したクリップをまとめて編集"),
    (FadeSplits, "Fade at splits", "Arrangement", "edit.fadeSplits", "crossfade declick 分割点をフェード"),
    (EditScript, "Edit custom device script…", "Devices", "device.editScript", "custom device script code DSP editor カスタムデバイスのスクリプトを編集"),
    (ImportCustom, "Import custom device…", "Devices", "device.importSaved", "custom device patch import share file カスタムデバイスを読み込み"),
    (ImportPreset, "Import preset…", "Devices", "device.importPreset", "notapreset patch sound load file プリセットを読み込み"),
    (ShowScripts, "Show scripts", "View", "view.scripts", "code javascript tools user tool automate スクリプトを表示"),
    (FocusNext, "Focus next device", "Devices", "device.focusNext", " 次のデバイスを選択"),
    (FocusPrevious, "Focus previous device", "Devices", "device.focusPrevious", " 前のデバイスを選択"),
    (ToggleOverview, "Arrangement overview", "View", "view.toggleOverview", "minimap アレンジ概観"),
    (ClipNames, "Cycle clip names", "View", "view.clipNames", "labels クリップ名の表示切替"),
    (New, "New project", "File", "file.new", "create blank empty 新規プロジェクト"),
    (Open, "Open project…", "File", "file.open", "load プロジェクトを開く"),
    (Save, "Save", "File", "file.save", "store write 保存"),
    (SaveAs, "Save as…", "File", "file.saveAs", "copy rename 名前を付けて保存"),
    (SaveVersionWithNote, "Save version with note…", "File", "file.saveVersion", "snapshot history commit メモ付きで版を保存"),
    (SaveVersion, "Save version as…", "File", "file.saveVersionAs", "snapshot history commit バージョンを保存"),
    (ImportAudio, "Import audio…", "File", "file.import", "add file wav オーディオをインポート"),
    (Export, "Export audio…", "File", "file.export", "render bounce mixdown stems 書き出し エクスポート"),
    (Quit, "Quit NDMS", "File", "file.exit", "quit close leave 終了"),
    (Undo, "Undo", "Edit", "edit.undo", "back revert 元に戻す"),
    (Redo, "Redo", "Edit", "edit.redo", "forward やり直し"),
    (Consolidate, "Consolidate clips", "Edit", "edit.consolidate", "join merge glue クリップを結合"),
    (PasteBounced, "Paste bounced audio", "Edit", "edit.pasteBounced", "render selection print バウンスした音声を貼り付け"),
    (ShowArrangement, "Show Arrangement", "View", "view.arrangement", "timeline linear アレンジを表示"),
    (ShowSession, "Show Session", "View", "view.session", "clips grid launch セッションを表示"),
    (ShowModular, "Show Modular", "View", "view.modular", "graph patch cv モジュラーを表示"),
    (ShowMixer, "Show mixer", "View", "view.mixer", "faders channels ミキサーを表示"),
    (FloatMixer, "Mixer in its own window", "View", "view.mixerFloat", "dock undock float pop out mixer window ミキサーを別ウィンドウで表示"),
    (MidiRoutes, "MIDI routes", "View", "view.midiRoutes", "midi routing routes ports inputs outputs external overview MIDI経路"),
    (ConnectPhone, "Connect phone…", "View", "view.connectPhone", "remote mobile qr スマートフォンを接続"),
    (ArticulationMaps, "Articulation maps…", "View", "view.articulationMaps", "expression map keyswitch articulation manager library アーティキュレーションマップ"),
    (ToggleBrowser, "Toggle browser", "View", "view.toggleBrowser", "library sidebar ブラウザー表示切替"),
    (ToggleDetail, "Detail panel", "View", "view.toggleDetail", "devices clip 詳細パネル"),
    (MaximizeClip, "Clip editor fills the window", "View", "view.maximizeDetail", "maximize maximise full detail panel piano roll restore split クリップエディターを最大化"),
    (ShowDevices, "Show devices", "View", "view.showDevices", "chain detail デバイスを表示"),
    (ToggleMeterTrack, "Time signature track", "View", "view.toggleMeterTrack", " 拍子トラック"),
    (Follow, "Follow", "View", "view.follow", "scroll 追従"),
    (ShowPlayhead, "Show playhead", "View", "view.showPlayhead", "find locate scroll reveal cursor position 再生位置を表示"),
    (HeadersRight, "Track headers on the right", "View", "view.headersRight", "track list side left right swap mirror ableton トラックヘッダーを右側に表示"),
    (History, "Version history…", "View", "view.history", "undo history versions snapshots バージョン履歴"),
    (ToggleAssistant, "Assistant", "View", "view.assistant", "help manual docs chat ask how assistant アシスタント"),
    (Fullscreen, "Toggle full screen", "View", "view.fullscreen", "maximize immersive hide chrome 全画面"),
    (MenuBar, "Show menu bar", "View", "view.menuBar", "menu bar menubar hamburger file edit row classic メニューバーを表示"),
    (Play, "Play / Stop", "Transport", "transport.playStop", "start pause 再生 停止"),
    (PlayPause, "Play / Pause", "Transport", "transport.playPause", "resume continue hold 再生 一時停止"),
    (Stop, "Stop", "Transport", "transport.stop", "halt 停止"),
    (Record, "Record", "Transport", "transport.record", "arm capture 録音"),
    (ArmOnSelect, "Auto-arm selected track", "Transport", "transport.armOnSelect", "arm on select follow selection record keyboard 選択したトラックを録音待機"),
    (Loop, "Loop", "Transport", "transport.loop", "cycle repeat ループ"),
    (Metronome, "Metronome", "Transport", "transport.metronome", "click メトロノーム"),
    (LoopRecordMode, "Switch MIDI loop recording mode", "Transport", "transport.loopRecordMode", "overdub replace take pass loop record ループ録音モード"),
    (TempoDown, "Decrease tempo", "Transport", "transport.tempoDown", " テンポを下げる"),
    (TempoUp, "Increase tempo", "Transport", "transport.tempoUp", " テンポを上げる"),
    (NewInstrument, "New instrument track", "Track", "track.newInstrument", "add instrument track 楽器トラックを追加"),
    (FreezeTrack, "Freeze or unfreeze track", "Track", "track.freeze", "render bounce cpu トラックをフリーズまたは解除"),
    (NewAudio, "New audio track", "Track", "track.newAudio", "add オーディオトラックを追加"),
    (NewReturn, "New return track", "Track", "track.newReturn", "add send bus aux リターントラックを追加"),
    (GroupTracks, "Group tracks", "Track", "track.group", "folder bus トラックをグループ化"),
    (UngroupTracks, "Ungroup tracks", "Track", "track.ungroup", " トラックのグループ解除"),
    (LaunchScene, "Launch scene", "Session", "session.launchScene", "play row シーンを起動"),
    (StopAll, "Stop all clips", "Session", "session.stopAll", "halt すべてのクリップを停止"),
    (InsertScene, "Insert scene", "Session", "session.insertScene", "add scene row シーンを挿入"),
    (ToggleSlot, "Toggle selected slot", "Session", "session.toggleSlot", " 選択スロットの再生を切替"),
    (StopTrack, "Stop selected track", "Session", "session.stopTrack", " 選択したトラックを停止"),
    (SettingsOpen, "Settings…", "Settings", "prefs.open", "preferences options 設定"),
    (AudioSettings, "Settings: Audio", "Settings", "prefs.audio", "preferences driver asio sample rate buffer latency cpu 設定：オーディオ"),
    (OutputSettings, "Settings: Audio output and MIDI ports", "Settings", "prefs.outputs", "preferences output device speakers headphones test tone 設定：音声出力と MIDI ポート"),
    (InputSettings, "Settings: Inputs", "Settings", "prefs.inputs", "preferences input device channels microphone names stereo pairs 設定：入力"),
    (MidiSettings, "Settings: MIDI", "Settings", "prefs.midi", "preferences controller keyboard 設定：MIDI"),
    (GamepadSettings, "Settings: Gamepads", "Settings", "prefs.gamepads", "preferences joystick controller 設定：ゲームパッド"),
    (RemoteSettings, "Settings: Remote", "Settings", "prefs.remote", "preferences phone 設定：リモート"),
    (McpSettings, "Settings: AI control (MCP)", "Settings", "prefs.mcp", "preferences ai mcp claude assistant server port 設定：AI制御"),
    (AssistantSettings, "Settings: Assistant", "Settings", "prefs.assistant", "preferences ai model ollama lm studio openai llm server key 設定：アシスタント"),
    (PluginSettings, "Settings: Plug-ins", "Settings", "prefs.plugins", "preferences vst3 au scan folders 設定：プラグイン"),
    (Downloads, "Downloads…", "Settings", "prefs.downloads", "preferences store models sample packs ダウンロード"),
    (LibrarySettings, "Settings: Library", "Settings", "prefs.library", "preferences folders 設定：ライブラリ"),
    (ConnectionsSettings, "Settings: Connections", "Settings", "prefs.connections", "GitHub sign-in account connect submit themes 設定：外部サービス連携"),
    (AppearanceSettings, "Settings: Appearance", "Settings", "prefs.appearance", "preferences theme dark light skin accent scale text size waveform 設定：外観"),
    (LayoutSettings, "Settings: Layout", "Settings", "prefs.layout", "preferences layout detail panel placement bottom center track headers left right clip editor panel side 設定：レイアウト"),
    (GraphicsSettings, "Settings: Graphics", "Settings", "prefs.graphics", "preferences graphics gpu cpu rendering direct3d opengl vulkan metal video card black window 設定：グラフィックス"),
    (LanguageSettings, "Settings: Language", "Settings", "prefs.language", "preferences language langue francais english russian 設定：言語"),
    (EditingSettings, "Settings: Editing", "Settings", "prefs.editing", "preferences piano roll note names labels split fades detail panel 設定：編集"),
    (KeySettings, "Settings: Shortcuts", "Settings", "prefs.shortcuts", "preferences hotkeys keys keyboard 設定：ショートカット"),
    (UpdateSettings, "Settings: Updates", "Settings", "prefs.updates", "preferences update automatic check version 設定：更新"),
    (Documentation, "Documentation", "Help", "help.docs", "manual guide マニュアル"),
    (WhatsNew, "What's New", "Help", "help.whatsNew", "changelog release notes 新機能"),
    (CheckUpdates, "Check for updates…", "Help", "help.checkUpdates", "update upgrade new version download install 更新を確認"),
    (About, "About NDMS", "Help", "help.about", "version NDMSについて"),
];

impl Shortcut {
    pub(crate) fn info(self) -> Option<&'static Item> {
        CATALOG.iter().find(|item| item.0 == self)
    }

    pub(super) fn settings_page(self) -> Option<Page> {
        Some(match self {
            AudioSettings => Page::Connection(ConnectionPage::Audio),
            InputSettings => Page::Connection(ConnectionPage::Inputs),
            MidiSettings => Page::Midi,
            GamepadSettings => Page::Connection(ConnectionPage::Gamepads),
            RemoteSettings => Page::Connection(ConnectionPage::Remote),
            McpSettings => Page::Connection(ConnectionPage::Mcp),
            PluginSettings => Page::Plugins,
            LibrarySettings => Page::Library,
            ConnectionsSettings => Page::Connections,
            AppearanceSettings => Page::Appearance,
            LayoutSettings => Page::Layout,
            GraphicsSettings => Page::Graphics,
            LanguageSettings => Page::Language,
            EditingSettings => Page::Editing,
            KeySettings => Page::Shortcuts,
            UpdateSettings => Page::Updates,
            _ => return None,
        })
    }
}

impl Desktop {
    pub(crate) fn command_action(
        &self,
        id: Shortcut,
        ctx: &Context,
        host: egui::ViewportId,
    ) -> Result<Action, &'static str> {
        let workspace = self.workspace.as_ref().ok_or("Open a project first.")?;
        let session = &workspace.session;
        let stamp = session.stamp();
        let arrangement = &workspace.arrangement;
        let runs = match id {
            Stop | Play | PlayPause | Record | Metronome | LoopRecordMode | RetryTake
            | TapTempo => true,
            Undo | Redo | EditCut | EditCopy | EditPaste | EditPasteLinked | EditDuplicate
            | EditSplit | EditDuplicateTime | EditInsertSilence | EditCopyAcross
            | EditSelectAll | EditDelete | EditToggleActive | NudgeLeft | NudgeRight
            | NudgeFineLeft | NudgeFineRight | MoveToTrackUp | MoveToTrackDown | FadeSplits
            | RollFold | RollFitNotes | RollQuantize | RollOctaveUp | RollOctaveDown
            | RollRemoveOutOfScale | GridNarrower | GridWider | GridTriplets | GridSnap
            | GridAdaptive => self.take_allows_edits(),
            _ => false,
        };
        if self.recording.busy() && !runs {
            return Err("Finish recording before running this command.");
        }
        if self.after_export.is_some() {
            return Err("Close the export result before running this command.");
        }
        if let Some(page) = id.settings_page() {
            return Ok(Action::OpenPaletteSettings(page, host));
        }
        if let Some(&(step, ..)) = SessionStep::ALL.iter().find(|entry| entry.1 == id) {
            return if self.view == View::Session {
                Ok(Action::MoveSession(step))
            } else {
                Err("Open the Session view first.")
            };
        }
        Ok(match id {
            RollFold | RollFitNotes | RollRandomize | RollQuantize | RollOctaveUp
            | RollOctaveDown | RollRemoveOutOfScale => {
                if self.view != View::Arrangement {
                    return Err("Select a MIDI clip in Arrangement first.");
                }
                let clip = Editor::palette_target(session, &workspace.song, arrangement.selection)
                    .ok_or("Select a MIDI clip")?;
                if id == RollRemoveOutOfScale
                    && !workspace.editor.has_out_of_scale_notes(
                        session,
                        &workspace.song,
                        arrangement.selection,
                    )
                {
                    return Err("No editable notes outside the active scale.");
                }
                if id == RollQuantize && !workspace.editor.has_note_selection() {
                    return Err("Select notes in the piano roll first.");
                }
                if id == RollRandomize {
                    Action::OpenPaletteTransform(stamp, clip, "Randomize")
                } else {
                    Action::RollCommand(stamp, clip, id)
                }
            }
            PopOutDetail | MidiLearn => Action::WindowCommand(id),
            EditCut | EditCopy | EditPaste | EditDuplicate | EditDelete | EditCopyAcross
                if self.view == View::Session =>
            {
                self.studio
                    .selection_edit(session, id, self.playback.beat)?;
                Action::SessionEdit(stamp, id)
            }
            EditCut | EditCopy | EditPaste | EditPasteLinked => {
                use crate::arrangement::ClipClipboardAction;
                let action = match id {
                    EditCut => ClipClipboardAction::Cut,
                    EditCopy => ClipClipboardAction::Copy,
                    EditPaste => ClipClipboardAction::Paste,
                    _ => ClipClipboardAction::PasteLinked,
                };
                if !self.arrangement_visible() || !arrangement.clipboard_enabled(action) {
                    return Err("Select an Arrangement target and copy a compatible clip first.");
                }
                Action::ClipClipboard(action)
            }
            EditDuplicate | EditSplit | EditDuplicateTime | EditInsertSilence | EditCopyAcross
            | EditSelectAll | EditDelete | EditToggleActive | NudgeLeft | NudgeRight
            | NudgeFineLeft | NudgeFineRight | MoveToTrackUp | MoveToTrackDown => {
                use crate::arrangement::ClipEdit;
                if !self.arrangement_visible() {
                    return Err("Open Arrangement first.");
                }
                if id != EditSelectAll && !arrangement.has_clip_or_range_selection() {
                    return Err("Select clips or a time range first.");
                }
                let range = arrangement.has_time_selection();
                let edit = match id {
                    EditDuplicate => ClipEdit::Duplicate,
                    EditSplit => ClipEdit::Split,
                    EditSelectAll => ClipEdit::SelectAll,
                    EditDelete => ClipEdit::Delete,
                    EditDuplicateTime if range => ClipEdit::DuplicateTime,
                    EditInsertSilence if range => ClipEdit::InsertSilence,
                    EditDuplicateTime | EditInsertSilence => {
                        return Err("Select a time range first.");
                    }
                    _ if range => return Err("Select clips instead of a time range."),
                    EditCopyAcross => ClipEdit::CopyToSession(None),
                    EditToggleActive => ClipEdit::ToggleActive,
                    MoveToTrackUp | MoveToTrackDown => ClipEdit::MoveTrack {
                        down: id == MoveToTrackDown,
                    },
                    _ => ClipEdit::Nudge {
                        right: matches!(id, NudgeRight | NudgeFineRight),
                        fine: matches!(id, NudgeFineLeft | NudgeFineRight),
                    },
                };
                Action::ClipEdit(stamp, edit)
            }
            GridNarrower | GridWider | GridTriplets | GridSnap | GridAdaptive => {
                Action::Grid(id, host)
            }
            TapTempo if self.can_tap_tempo() => Action::TapTempo(ctx.input(|input| input.time)),
            TapTempo => return Err("Finish the current tempo edit first."),
            RetryTake if self.recording.can_retry_take() => {
                Action::Recording(RecordingAction::RetryTake)
            }
            RetryTake => return Err("Start recording first."),
            AutomationMode => Action::ToggleAutomationMode,
            ClipTrackMode if self.view == View::Arrangement => Action::ToggleClipTrackMode,
            EditSelected
                if self.view == View::Arrangement
                    && Editor::palette_target(session, &workspace.song, arrangement.selection)
                        .is_some()
                    && !arrangement
                        .additional_midi_selections(session, &workspace.song)
                        .is_empty() =>
            {
                Action::ShowSelectionDetail(crate::arrangement::SelectionDetail::OpenSelectedMidi)
            }
            EditSelected => return Err("Select at least two MIDI clips first."),
            ClipTrackMode => return Err("Open Arrangement first."),
            FadeSplits => {
                let commands = arrangement.fade_selected_splits(session, &workspace.song);
                if self.view != View::Arrangement || commands.is_empty() {
                    return Err("Select adjoining audio clips first.");
                }
                Action::PanelCommands(stamp, commands)
            }
            EditScript if !self.device_editing_blocked() => Action::EditCustomScript(
                stamp,
                self.device_editor
                    .script_target(workspace)
                    .ok_or("Select a track with a Custom audio effect first.")?,
            ),
            ImportCustom
                if self.browser.saved_devices.available() && !self.device_editing_blocked() =>
            {
                Action::ImportCustomDevice
            }
            ImportCustom => return Err("The custom device library is unavailable."),
            ImportPreset if self.browser.mcp_preset_store_available() => Action::ImportPreset,
            ImportPreset => return Err("Saved preset storage is unavailable."),
            ShowScripts if !self.scripts_visible => Action::OpenScripts,
            ShowScripts => Action::WindowCommand(id),
            FocusNext | FocusPrevious if workspace.selected_track().is_some() => {
                Action::WindowCommand(id)
            }
            FocusNext | FocusPrevious => return Err("Select a track first."),
            ToggleSections | LockEnvelopes | ResetSection | EarlierSection | LaterSection
            | DuplicateSection | DeleteSection => {
                use crate::arrangement::ArrangementCommand as Section;
                if id != LockEnvelopes && self.view != View::Arrangement {
                    return Err("Open Arrangement first.");
                }
                Action::ArrangementCommand(match id {
                    ToggleSections => Section::ToggleSections,
                    LockEnvelopes => Section::LockEnvelopes,
                    ResetSection => Section::ResetName,
                    EarlierSection => Section::Earlier,
                    LaterSection => Section::Later,
                    DuplicateSection => Section::Duplicate,
                    _ => Section::Delete,
                })
            }
            New => Action::Transition(Transition::New),
            Open => Action::OpenPicker,
            Save => Action::Save,
            SaveAs => Action::SaveAs { version: false },
            SaveVersionWithNote if self.settings.current.record_version_history => {
                Action::SaveVersionWithNote
            }
            SaveVersionWithNote => return Err("Enable version history first."),
            SaveVersion if self.settings.current.record_version_history => {
                Action::SaveAs { version: true }
            }
            SaveVersion => return Err("Enable version history first."),
            ImportAudio => Action::ImportAudio,
            Export if self.export_ready() => Action::Export,
            Export => return Err("The project is not ready to export."),
            Quit => Action::Transition(Transition::Quit),
            Undo if session.can_undo() || self.parameter_recording_pending() => Action::Undo,
            Undo => return Err("Nothing to undo"),
            Redo if self.parameter_recording_pending() => {
                return Err("Finish the automation recording before redoing a project edit.");
            }
            Redo if session.can_redo() => Action::Redo,
            Redo => return Err("Nothing to redo"),
            Consolidate
                if self.arrangement_visible()
                    && self.consolidation.is_none()
                    && arrangement.has_clip_or_range_selection() =>
            {
                Action::ConsolidateClips
            }
            Consolidate => return Err("Select clips or a range in Arrangement first."),
            PasteBounced
                if self.arrangement_visible()
                    && self
                        .freeze_availability()
                        .blocked(crate::freeze::Edit::Freeze)
                        .is_none()
                    && arrangement.selection.is_some_and(|selection| {
                        arrangement.can_paste_bounced(session, selection.track)
                    }) =>
            {
                Action::PasteBounced(stamp, None)
            }
            PasteBounced => return Err("Select a range and a destination audio track first."),
            ShowPlayhead if self.arrangement_visible() => Action::ShowPlayhead,
            ShowPlayhead => return Err("Show Arrangement to find the playhead."),
            ShowArrangement => Action::ShowWorkspaceView(View::Arrangement),
            ShowSession => Action::ShowWorkspaceView(View::Session),
            ShowModular => Action::ShowWorkspaceView(View::Modular),
            OutputSettings => Action::DeviceWindow,
            ConnectPhone => Action::OpenRemote,
            ToggleAssistant => Action::ToggleAssistant,
            AssistantSettings => Action::OpenAssistant,
            Follow => Action::ToggleFollowPlayhead,
            History if self.path().is_some() => Action::History,
            History => return Err("Save this project first."),
            Fullscreen if host == egui::ViewportId::ROOT => Action::ToggleFullscreen,
            Fullscreen => return Err("Use the main window for this command."),
            MaximizeClip if host == egui::ViewportId::ROOT && self.can_maximize_clip() => {
                Action::ToggleClipMaximized
            }
            MaximizeClip => return Err("Open a clip in the docked editor first."),
            MenuBar if !workspace_ui::app_menu::enabled(ctx) => {
                return Err("The system menu bar is always visible.");
            }
            ToggleOverview | ClipNames | ShowMixer | FloatMixer | MidiRoutes | ToggleBrowser
            | ToggleDetail | ShowDevices | ToggleMeterTrack | HeadersRight | MenuBar
            | ArmOnSelect | ArticulationMaps | SettingsOpen | Downloads | Documentation | About
            | WhatsNew => Action::WindowCommand(id),
            CheckUpdates => Action::OpenUpdates { check: true },
            Play | PlayPause if !self.playback.playing && !self.play_ready() => {
                return Err("Playback is not ready.");
            }
            Play => Action::PlayStop,
            PlayPause => Action::PlayPause,
            Stop => Action::Stop,
            Record => Action::Recording(RecordingAction::Toggle),
            Loop => Action::PanelCommands(
                stamp,
                vec![arrangement.keyboard_loop(session, &workspace.song)],
            ),
            Metronome => Action::ToggleMetronome,
            LoopRecordMode => Action::Recording(RecordingAction::SetLoopMode {
                replace: !self.recording.loop_record_replace(),
            }),
            TempoDown | TempoUp => {
                let bpm = (workspace.song.base_bpm.round()
                    + if id == TempoUp { 1.0 } else { -1.0 })
                .clamp(20., 300.);
                Action::PanelCommands(stamp, vec![Command::SetTempo { bpm }])
            }
            NewInstrument | NewAudio | NewReturn => {
                let index = match id {
                    NewInstrument => 0,
                    NewAudio => 1,
                    _ => 2,
                };
                Action::AddTrack(
                    stamp,
                    AddTrack {
                        kind: KINDS[index].0,
                        after: workspace.selected_track(),
                    },
                )
            }
            FreezeTrack => {
                use crate::freeze::Edit;
                let track = workspace
                    .selected_track()
                    .ok_or("Select a track in the arrangement.")?;
                let edit = Edit::entries(session, track)
                    .iter()
                    .copied()
                    .find(|edit| matches!(edit, Edit::Freeze | Edit::Unfreeze))
                    .ok_or("The selected tracks cannot change freeze state.")?;
                if let Some(reason) = self.freeze_availability().blocked_for(edit, session, track) {
                    return Err(reason);
                }
                Action::TrackFreeze(stamp, edit, vec![track])
            }
            GroupTracks | UngroupTracks => {
                if !self.arrangement_visible() || arrangement.selection.is_none() {
                    return Err("Select tracks in Arrangement first.");
                }
                let commands =
                    arrangement.group_selection(session, &workspace.song, id == UngroupTracks);
                if commands.is_empty() {
                    return Err("Select tracks that can be grouped or ungrouped.");
                }
                Action::PanelCommands(stamp, commands)
            }
            StopAll => Action::Studio(StudioPlayback::StopAll),
            InsertScene if self.view == View::Session => {
                let scenes = crate::studio::scene_count(session);
                let scene = match self.studio.session_selection(session) {
                    Some(SessionSelection::Slot { scene, .. } | SessionSelection::Scene(scene)) => {
                        (scene + 1).min(scenes)
                    }
                    None => scenes,
                };
                Action::PanelCommands(stamp, vec![Command::InsertSessionScene { scene }])
            }
            LaunchScene | InsertScene | ToggleSlot | StopTrack => {
                if self.view != View::Session {
                    return Err("Open the Session view first.");
                }
                let (scene, track) = match self.studio.session_selection(session) {
                    Some(SessionSelection::Slot { scene, track }) => (scene, Some(track)),
                    Some(SessionSelection::Scene(scene)) => (scene, None),
                    None => return Err("Select a scene or slot first."),
                };
                match id {
                    LaunchScene => Action::Studio(StudioPlayback::LaunchScene(scene)),
                    ToggleSlot => Action::Studio(StudioPlayback::ToggleSlot {
                        track: track.ok_or("Select a slot first.")?,
                        scene,
                    }),
                    _ => Action::Studio(StudioPlayback::StopSlot(
                        track.ok_or("Select a slot first.")?,
                    )),
                }
            }
            _ => return Err("This shortcut belongs to another view."),
        })
    }
}

impl Shortcut {
    pub(crate) fn uses_command_key(self) -> bool {
        self.clip_default().is_none()
            && !matches!(
                self,
                RollFold
                    | RollFitNotes
                    | RollQuantize
                    | RollOctaveUp
                    | RollOctaveDown
                    | EditPasteLinked
                    | New
                    | Open
                    | Save
                    | SaveAs
                    | SaveVersionWithNote
                    | PasteBounced
                    | Export
                    | Quit
                    | RetryTake
                    | AutomationMode
                    | GridNarrower
                    | GridWider
                    | GridTriplets
                    | GridSnap
                    | GridAdaptive
                    | Fullscreen
                    | ToggleAssistant
                    | MaximizeClip
                    | Undo
                    | Redo
                    | Consolidate
                    | GroupTracks
                    | UngroupTracks
                    | ShowPlayhead
                    | Play
                    | PlayPause
                    | Stop
                    | Record
                    | Metronome
                    | Loop
                    | LoopRecordMode
            )
    }
}
