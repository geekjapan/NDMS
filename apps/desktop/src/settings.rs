// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, InputState, Key, KeyboardShortcut, Modifiers};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::theme;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum Shortcut {
    New,
    Open,
    SaveAs,
    Export,
    Quit,
    Undo,
    Redo,
    Rename,
    Home,
    Play,
    ZoomOut,
    ZoomIn,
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
}

use Shortcut::*;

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
    COMMANDS.into_iter().chain(
        PIANO.map(|(id, label, key)| (id, label, KeyboardShortcut::new(Modifiers::NONE, key))),
    )
}

const COMMANDS: [(Shortcut, &str, KeyboardShortcut); 12] = [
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
        SaveAs,
        "Save as…",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::S),
    ),
    (
        Export,
        "Export audio…",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::E),
    ),
    (
        Quit,
        "Quit NDMS",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Q),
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
        ZoomOut,
        "Zoom out",
        KeyboardShortcut::new(Modifiers::NONE, Key::Minus),
    ),
    (
        ZoomIn,
        "Zoom in",
        KeyboardShortcut::new(Modifiers::NONE, Key::Equals),
    ),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    English,
    Japanese,
}

impl Language {
    pub fn text(self, english: &str) -> &str {
        if self == Self::English {
            return english;
        }
        match english {
            "File" => "ファイル",
            "Edit" => "編集",
            "Tools" => "ツール",
            "Settings…" => "設定…",
            "Settings" => "設定",
            "Lookahead for eligible audio tracks" => "対応する音声トラックを先読みする",
            "Lookahead uses background workers for audio clips in memory. Other tracks use live processing." => {
                "メモリ上の音声クリップをバックグラウンドで先読みし、それ以外のトラックは再生時に処理します。"
            }
            "Stream arrangement WAVs from disk" => "アレンジメントの WAV をディスクから読み込む",
            "Switch while stopped. This disconnects audio output. Warp, clip loops and Session audio require memory playback." => {
                "停止中に切り替えると出力を切断します。ワープ、クリップ内ループ、Session 音声はメモリ再生が必要です。"
            }
            "Appearance" => "外観",
            "Current" => "標準",
            "Classic" => "クラシック",
            "Language" => "表示言語",
            "Keyboard shortcuts" => "キーボードショートカット",
            "Restore defaults" => "初期設定に戻す",
            "Apply" => "適用",
            "Cancel" => "キャンセル",
            "Press keys…" => "キーを入力…",
            "Already assigned to" => "割り当て済み",
            "Reserved shortcut" => "予約済みのキーです",
            "New project" => "新規プロジェクト",
            "Open project…" => "プロジェクトを開く…",
            "Open…" => "開く…",
            "Open recent" => "最近の項目",
            "Import audio…" => "音声を読み込む…",
            "Save as…" => "別名で保存…",
            "Save version as…" => "版を付けて保存…",
            "Version history…" => "版履歴…",
            "Export audio…" => "音声を書き出す…",
            "Crash recovery…" => "作業を復元…",
            "Quit NDMS" => "NDMS を終了",
            "Undo" => "取り消す",
            "Redo" => "やり直す",
            "Cut clip" => "クリップを切り取る",
            "Copy clip" => "クリップをコピー",
            "Clip copied" => "クリップをコピーしました",
            "Paste at playhead" => "再生位置に貼り付ける",
            "Paste linked at playhead" => "再生位置にリンクして貼り付ける",
            "Rename track…" => "トラック名を変更…",
            "Sample browser" => "素材ブラウザー",
            "Audio analysis…" => "音声解析…",
            "Downloads…" => "ダウンロード…",
            "Assistant…" => "アシスタント…",
            "Scripts…" => "スクリプト…",
            "Devices" => "デバイス",
            "Mixer" => "ミキサー",
            "Inspector" => "詳細",
            "Return to the start" => "先頭に戻る",
            "Playback" | "Play" => "再生",
            "Pause" => "一時停止",
            "Playing" => "再生中",
            "Stop" => "停止",
            "Zoom out" => "縮小",
            "Zoom in" => "拡大",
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
            _ => english,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub language: Language,
    pub classic: bool,
    pub stream_wav: bool,
    pub lookahead: bool,
    shortcuts: BTreeMap<Shortcut, KeyboardShortcut>,
}

impl Preferences {
    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut prefs: Self = storage
            .and_then(|s| eframe::get_value(s, "preferences"))
            .unwrap_or_default();
        if prefs.conflict().is_some() {
            prefs.shortcuts.clear();
        }
        prefs
    }

    fn binding(&self, command: Shortcut) -> KeyboardShortcut {
        self.shortcuts.get(&command).copied().unwrap_or_else(|| {
            commands()
                .find(|(id, ..)| *id == command)
                .expect("registered shortcut")
                .2
        })
    }

    pub fn piano_keys(&self) -> [Key; 17] {
        PIANO.map(|(id, _, key)| self.shortcuts.get(&id).map_or(key, |b| b.logical_key))
    }

    pub fn label(&self, ctx: &Context, command: Shortcut) -> String {
        ctx.format_shortcut(&self.binding(command))
    }

    pub fn consume(&self, input: &mut InputState, command: Shortcut) -> bool {
        let binding = self.binding(command);
        let mut found = false;
        input.events.retain(|event| {
            let matches = matches!(event, Event::Key { key, pressed: true, modifiers, .. }
                if *key == binding.logical_key && modifiers.matches_exact(binding.modifiers));
            found |= matches;
            !matches
        });
        found
    }

    fn conflict(&self) -> Option<&'static str> {
        for (index, (id, _, default)) in commands().enumerate() {
            let binding = self.binding(id);
            if binding != default && (id == Quit || !valid_replacement(id, binding)) {
                return Some("Reserved shortcut");
            }
            if let Some((_, label, _)) = commands()
                .take(index)
                .find(|(previous, ..)| self.binding(*previous) == binding)
            {
                return Some(label);
            }
        }
        None
    }
}

fn valid_replacement(command: Shortcut, binding: KeyboardShortcut) -> bool {
    if PIANO.iter().any(|(id, ..)| *id == command) {
        let key = binding.logical_key.name();
        return binding.modifiers == Modifiers::NONE
            && key.len() == 1
            && key.as_bytes()[0].is_ascii_alphabetic();
    }
    let m = binding.modifiers;
    let key = binding.logical_key;
    if m.ctrl
        || m.mac_cmd
        || matches!(
            key,
            Key::Escape | Key::Tab | Key::Enter | Key::Delete | Key::Backspace
        )
    {
        return false;
    }
    if m.command {
        return !matches!(
            key,
            Key::A | Key::C | Key::V | Key::X | Key::Q | Key::W | Key::H | Key::M
        );
    }
    matches!(
        key,
        Key::F1
            | Key::F2
            | Key::F3
            | Key::F4
            | Key::F5
            | Key::F6
            | Key::F7
            | Key::F8
            | Key::F9
            | Key::F10
            | Key::F11
            | Key::F12
    )
}

#[derive(Default)]
pub struct Settings {
    pub current: Preferences,
    draft: Option<Preferences>,
    listening: Option<Shortcut>,
    mcp_preview: Option<theme::SkinPreview>,
    error: Option<String>,
}

impl Settings {
    pub fn open(&mut self) {
        self.revert_mcp_theme();
        self.draft = Some(self.current.clone());
        self.listening = None;
        self.error = None;
    }

    pub fn preview(&self) -> &Preferences {
        self.draft.as_ref().unwrap_or(&self.current)
    }

    pub fn is_open(&self) -> bool {
        self.draft.is_some()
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
        self.revert_mcp_theme();
        self.current.classic = look == ndms_mcp::AppearanceLook::Classic;
        theme::apply(ctx, self.current.classic);
        true
    }

    pub(crate) fn mcp_preview_id(&self) -> Option<&str> {
        self.mcp_preview.as_ref().map(theme::SkinPreview::id)
    }

    pub(crate) fn supports_mcp_theme(&self, theme: &ndms_mcp::ThemeDraft) -> bool {
        !self.is_open() && theme::SkinPreview::applicable(self.mcp_appearance_view().stored, theme)
    }

    pub(crate) fn try_mcp_theme(&mut self, ctx: &Context, theme: &ndms_mcp::ThemeDraft) -> bool {
        if !self.supports_mcp_theme(theme) {
            return false;
        }
        self.revert_mcp_theme();
        self.mcp_preview =
            theme::SkinPreview::apply(ctx, self.mcp_appearance_view().stored, theme, true);
        self.mcp_preview.is_some()
    }

    pub(crate) fn revert_mcp_theme(&mut self) {
        self.mcp_preview = None;
    }

    pub fn capture(&mut self, ctx: &Context) {
        let (Some(command), Some(draft)) = (self.listening, &mut self.draft) else {
            return;
        };
        let Some((key, modifiers)) = ctx.input_mut(|input| {
            let index = input.events.iter().position(|e| {
                matches!(
                    e,
                    Event::Key {
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })?;
            let Event::Key { key, modifiers, .. } = input.events.remove(index) else {
                unreachable!()
            };
            Some((key, modifiers))
        }) else {
            return;
        };
        self.listening = None;
        self.error = None;
        if key == Key::Escape {
            return;
        }
        let binding = KeyboardShortcut::new(
            Modifiers {
                command: modifiers.command,
                alt: modifiers.alt,
                shift: modifiers.shift,
                ..Modifiers::NONE
            },
            key,
        );
        let text = |s: &'static str| draft.language.text(s);
        if let Some((_, name, _)) =
            commands().find(|(id, ..)| *id != command && draft.binding(*id) == binding)
        {
            self.error = Some(format!("{} · {}", text("Already assigned to"), text(name)));
        } else if (!valid_replacement(command, binding)
            && !commands().any(|(id, _, b)| id == command && b == binding))
            || (cfg!(target_os = "macos") && modifiers.ctrl)
        {
            self.error = Some(text("Reserved shortcut").to_owned());
        } else {
            draft.shortcuts.insert(command, binding);
        }
    }

    pub fn show(&mut self, ctx: &Context, can_change_storage: bool) {
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        let before = draft.classic;
        let mut apply = false;
        let mut cancel = false;
        let modal = egui::Modal::new("ndms.settings".into()).show(ctx, |ui| {
            let lang = draft.language;
            let tr = |s: &'static str| lang.text(s);
            ui.set_width(398.0);
            ui.heading(tr("Settings"));
            ui.horizontal(|ui| {
                ui.label(tr("Appearance"));
                ui.selectable_value(&mut draft.classic, false, tr("Current"));
                ui.selectable_value(&mut draft.classic, true, tr("Classic"));
            });
            ui.horizontal(|ui| {
                ui.label(tr("Language"));
                ui.selectable_value(&mut draft.language, Language::English, "English");
                ui.selectable_value(&mut draft.language, Language::Japanese, "日本語");
            });
            ui.separator();
            ui.add_enabled(can_change_storage, egui::Checkbox::new(&mut draft.stream_wav, tr("Stream arrangement WAVs from disk")));
            ui.small(tr("Switch while stopped. This disconnects audio output. Warp, clip loops and Session audio require memory playback."));
            ui.separator();
            ui.add_enabled(can_change_storage && !draft.stream_wav, egui::Checkbox::new(&mut draft.lookahead, tr("Lookahead for eligible audio tracks")));
            ui.small(tr("Lookahead uses background workers for audio clips in memory. Other tracks use live processing."));
            ui.separator();
            ui.strong(tr("Keyboard shortcuts"));
            egui::ScrollArea::vertical()
                .max_height(275.0)
                .show(ui, |ui| {
                    egui::Grid::new("shortcuts")
                        .min_col_width(165.0)
                        .show(ui, |ui| {
                            for (id, name, _) in commands() {
                                let label = ui.label(tr(name));
                                let caption = if self.listening == Some(id) {
                                    tr("Press keys…").to_owned()
                                } else {
                                    draft.label(ctx, id)
                                };
                                if ui
                                    .add_enabled(id != Quit, egui::Button::new(caption))
                                    .labelled_by(label.id)
                                    .clicked()
                                {
                                    self.listening = Some(id);
                                    self.error = None;
                                }
                                ui.end_row();
                            }
                        });
                });
            if let Some(error) = &self.error {
                ui.colored_label(theme::WARNING, error);
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(tr("Restore defaults")).clicked() {
                    *draft = Preferences::default();
                    self.listening = None;
                    self.error = None;
                }
                cancel = ui.button(tr("Cancel")).clicked();
                apply = ui
                    .add_enabled(
                        self.listening.is_none() && self.error.is_none(),
                        theme::primary_button(tr("Apply")),
                    )
                    .clicked();
            });
        });
        if before != draft.classic {
            theme::apply(ctx, draft.classic);
        }
        if !can_change_storage {
            draft.stream_wav = self.current.stream_wav;
            draft.lookahead = self.current.lookahead;
        }
        if apply {
            self.current = self.draft.take().unwrap();
        } else if cancel || modal.should_close() {
            self.draft = None;
            theme::apply(ctx, self.current.classic);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(!settings.try_mcp_theme(&ctx, &ndms_mcp::theme_template(data).unwrap()));
        assert_eq!(ctx.style().visuals.window_fill, shown.visuals.window_fill);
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
            egui::CornerRadius::same(1)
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
            prefs.piano_keys().map(|key| key.name()).concat(),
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
        prefs.shortcuts.insert(PianoC, bare(Key::R));
        assert!(prefs.conflict().is_none());
        let decoded: Preferences =
            serde_json::from_value(serde_json::to_value(prefs).unwrap()).unwrap();
        assert_eq!(decoded.piano_keys()[0], Key::R);
    }

    #[test]
    fn binding_conflict_cancellation_and_persistence() {
        let ctx = Context::default();
        let mut settings = Settings::default();
        settings.open();
        let mut capture = |key| {
            settings.listening = Some(Open);
            let event = Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            };
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![event],
                    ..Default::default()
                },
                |ctx| settings.capture(ctx),
            );
            (
                settings.error.is_some(),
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
