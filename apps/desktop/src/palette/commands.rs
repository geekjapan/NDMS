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
    (ToggleOverview, "Arrangement overview", "View", "view.toggleOverview", "minimap アレンジ概観"),
    (ClipNames, "Cycle clip names", "View", "view.clipNames", "labels クリップ名の表示切替"),
    (New, "New project", "File", "file.new", "create blank empty 新規プロジェクト"),
    (Open, "Open project…", "File", "file.open", "load プロジェクトを開く"),
    (Save, "Save", "File", "file.save", "store write 保存"),
    (SaveAs, "Save as…", "File", "file.saveAs", "copy rename 名前を付けて保存"),
    (SaveVersion, "Save version as…", "File", "file.saveVersion", "snapshot history commit バージョンを保存"),
    (ImportAudio, "Import audio…", "File", "file.import", "add file wav オーディオをインポート"),
    (Export, "Export audio…", "File", "file.export", "render bounce mixdown stems 書き出し エクスポート"),
    (Quit, "Quit NDMS", "File", "file.exit", "quit close leave 終了"),
    (Undo, "Undo", "Edit", "edit.undo", "back revert 元に戻す"),
    (Redo, "Redo", "Edit", "edit.redo", "forward やり直し"),
    (Consolidate, "Consolidate clips", "Edit", "edit.consolidate", "join merge glue クリップを結合"),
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
    (InputSettings, "Settings: Inputs", "Settings", "prefs.inputs", "preferences input device channels microphone names stereo pairs 設定：入力"),
    (MidiSettings, "Settings: MIDI", "Settings", "prefs.midi", "preferences controller keyboard 設定：MIDI"),
    (GamepadSettings, "Settings: Gamepads", "Settings", "prefs.gamepads", "preferences joystick controller 設定：ゲームパッド"),
    (RemoteSettings, "Settings: Remote", "Settings", "prefs.remote", "preferences phone 設定：リモート"),
    (McpSettings, "Settings: AI control (MCP)", "Settings", "prefs.mcp", "preferences ai mcp claude assistant server port 設定：AI制御"),
    (AssistantSettings, "Settings: Assistant", "Settings", "prefs.assistant", "preferences ai model ollama lm studio openai llm server key 設定：アシスタント"),
    (PluginSettings, "Settings: Plug-ins", "Settings", "prefs.plugins", "preferences vst3 au scan folders 設定：プラグイン"),
    (Downloads, "Downloads…", "Settings", "prefs.downloads", "preferences store models sample packs ダウンロード"),
    (LibrarySettings, "Settings: Library", "Settings", "prefs.library", "preferences folders 設定：ライブラリ"),
    (AppearanceSettings, "Settings: Appearance", "Settings", "prefs.appearance", "preferences theme dark light skin accent scale text size waveform 設定：外観"),
    (LayoutSettings, "Settings: Layout", "Settings", "prefs.layout", "preferences layout detail panel placement bottom center track headers left right clip editor panel side 設定：レイアウト"),
    (GraphicsSettings, "Settings: Graphics", "Settings", "prefs.graphics", "preferences graphics gpu cpu rendering direct3d opengl vulkan metal video card black window 設定：グラフィックス"),
    (LanguageSettings, "Settings: Language", "Settings", "prefs.language", "preferences language langue francais english russian 設定：言語"),
    (EditingSettings, "Settings: Editing", "Settings", "prefs.editing", "preferences piano roll note names labels split fades detail panel 設定：編集"),
    (ShortcutSettings, "Settings: Shortcuts", "Settings", "prefs.shortcuts", "preferences hotkeys keys keyboard 設定：ショートカット"),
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
            AudioSettings => Page::AudioEngine,
            InputSettings => Page::Connection(ConnectionPage::Inputs),
            MidiSettings => Page::Midi,
            GamepadSettings => Page::Connection(ConnectionPage::Gamepads),
            RemoteSettings => Page::Connection(ConnectionPage::Remote),
            McpSettings => Page::Connection(ConnectionPage::Mcp),
            PluginSettings => Page::Plugins,
            LibrarySettings => Page::Library,
            AppearanceSettings => Page::Appearance,
            LayoutSettings => Page::Layout,
            GraphicsSettings => Page::Graphics,
            LanguageSettings => Page::Language,
            EditingSettings => Page::Editing,
            ShortcutSettings => Page::Shortcuts,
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
        if self.recording.busy()
            && !matches!(
                id,
                Stop | Play | PlayPause | Record | Metronome | LoopRecordMode
            )
        {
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
            New => Action::Transition(Transition::New),
            Open => Action::OpenPicker,
            Save => Action::Save,
            SaveAs => Action::SaveAs { version: false },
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
            ShowPlayhead if self.arrangement_visible() => Action::ShowPlayhead,
            ShowPlayhead => return Err("Show Arrangement to find the playhead."),
            ShowArrangement => Action::ShowWorkspaceView(View::Arrangement),
            ShowSession => Action::ShowWorkspaceView(View::Session),
            ShowModular => Action::ShowWorkspaceView(View::Modular),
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
            LaunchScene | InsertScene | ToggleSlot | StopTrack => {
                if self.view != View::Session {
                    return Err("Open the Session view first.");
                }
                let (scene, track) = match self.studio.session_selection(session) {
                    Some(SessionSelection::Slot { scene, track }) => (scene, Some(track)),
                    Some(SessionSelection::Scene(scene)) => (scene, None),
                    None if id == InsertScene => (crate::studio::scene_count(session), None),
                    None => return Err("Select a scene or slot first."),
                };
                match id {
                    LaunchScene => Action::Studio(StudioPlayback::LaunchScene(scene)),
                    InsertScene => {
                        Action::PanelCommands(stamp, vec![Command::InsertSessionScene { scene }])
                    }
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
        !matches!(
            self,
            New | Open
                | Save
                | SaveAs
                | Export
                | Quit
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
