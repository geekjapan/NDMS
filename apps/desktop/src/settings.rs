// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, InputState, Key, KeyboardShortcut, Modifiers};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::theme;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum Shortcut {
    New,
    Open,
    Save,
    SaveAs,
    Export,
    Quit,
    #[serde(rename = "view.fullscreen")]
    Fullscreen,
    Undo,
    Redo,
    Consolidate,
    GroupTracks,
    UngroupTracks,
    Rename,
    Home,
    Play,
    Stop,
    Record,
    Metronome,
    Loop,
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
}

use Shortcut::*;

impl Shortcut {
    fn is_fixed(self) -> bool {
        self == Quit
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
    COMMANDS.into_iter().chain(
        PIANO.map(|(id, label, key)| (id, label, KeyboardShortcut::new(Modifiers::NONE, key))),
    )
}

const COMMANDS: [(Shortcut, &str, KeyboardShortcut); 26] = [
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
        Export,
        "Export audio…",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::E),
    ),
    (
        Quit,
        "Quit NDMS",
        KeyboardShortcut::new(Modifiers::COMMAND, Key::Q),
    ),
    (Fullscreen, "Toggle full screen", FULLSCREEN_BINDING),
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
    pub fn text(self, english: &str) -> &str {
        if self == Self::English {
            return english;
        }
        match english {
            "File" => "ファイル",
            "Edit" => "編集",
            "View" => "表示",
            "Toggle full screen" => "全画面表示を切り替え",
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
            "+ Add" => "+ 追加",
            "Add a time signature at the playhead" => "再生ヘッドの位置に拍子を追加",
            "Edit time signature at bar" => "拍子を編集する小節",
            "Tools" => "ツール",
            "Settings…" => "設定…",
            "Settings" => "設定",
            "Editing" => "編集",
            "Session grid" => "セッショングリッド",
            "Scenes down" => "シーンを縦に並べる",
            "Scenes across" => "シーンを横に並べる",
            "More Session controls" => "その他のセッション操作",
            "Session Inspector" => "セッションインスペクター",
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
            "Lookahead for eligible audio tracks" => "対応する音声トラックを先読みする",
            "Lookahead uses background workers for audio clips in memory. Other tracks use live processing." => {
                "メモリ上の音声クリップをバックグラウンドで先読みし、それ以外のトラックは再生時に処理します。"
            }
            "Stream arrangement WAVs from disk" => "アレンジメントの WAV をディスクから読み込む",
            "Switch while stopped. This disconnects audio output. Warp, clip loops and Session audio require memory playback." => {
                "停止中に切り替えると出力を切断します。ワープ、クリップ内ループ、Session 音声はメモリ再生が必要です。"
            }
            "Appearance" => "外観",
            "Phrase lines" => "フレーズ区切り線",
            "4 bars" => "4 小節",
            "8 bars" => "8 小節",
            "16 bars" => "16 小節",
            "32 bars" => "32 小節",
            "Current" => "標準",
            "Classic" => "クラシック",
            "Language" => "表示言語",
            "Browser: Back" => "ブラウザーで戻る",
            "Browser: Forward" => "ブラウザーで進む",
            "Browser: Up" => "ブラウザーで上へ",
            "Browser: Edit path" => "ブラウザーでパスを編集",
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
            "Save" => "保存",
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
            "Catalog" => "カタログ",
            "Installed" => "インストール済み",
            "Built-in skills" => "同梱スキル資料",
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
            "Scripts…" => "スクリプト…",
            "Devices" => "デバイス",
            "Mixer" => "ミキサー",
            "Inspector" => "詳細",
            "Return to the start" => "先頭に戻る",
            "Playback" | "Play" => "再生",
            "Pause" => "一時停止",
            "Playing" => "再生中",
            "Stop" => "停止",
            "Record" => "録音",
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
            "Stop local MCP" => "ローカル MCP を停止",
            "Untitled" => "名称未設定",
            "Audio output and MIDI ports" => "音声出力と MIDI ポート",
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
            "Click" => "クリック",
            "Transport" => "トランスポート",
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
            "Tap the beat to set the tempo" => "拍に合わせてタップしてテンポを設定",
            "Re-enable automation" => "オートメーションを再有効化",
            "Beat" => "拍",
            "Add track" => "トラックを追加",
            "+ Instrument" => "+ 楽器",
            "+ Audio" => "+ オーディオ",
            "+ Return" => "+ リターン",
            "Instrument" => "楽器",
            "Audio" => "オーディオ",
            "Return" => "リターン",
            "Recent" => "最近追加した楽器",
            "Follow" => "追従",
            "Fit" => "全体表示",
            "Fit project to timeline" => "タイムラインにプロジェクト全体を表示",
            "No tracks in this project" => "このプロジェクトにはトラックがありません",
            "Open a project" => "プロジェクトを開く",
            "Choose a Nota project bundle to view its arrangement and mix." => {
                "Nota プロジェクトを選ぶと、アレンジとミックスを表示できます。"
            }
            "Recent projects" => "最近のプロジェクト",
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
            "No saved versions. Use File → Save version as… to record one." => {
                "保存済みの版がありません。「ファイル → 版を付けて保存…」で保存できます。"
            }
            "Saved version" => "保存済みの版",
            "Version" => "版",
            "Current version" => "現在の版",
            "Switch to this version…" => "この版に切り替える…",
            "Switch this working copy to the selected version? The previous copy will be kept beside it." => {
                "作業コピーを選んだ版に切り替えますか？ 切り替え前のコピーも同じ場所に残ります。"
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
            "Local MCP · Running" => "ローカル MCP · 実行中",
            "Local MCP…" => "ローカル MCP…",
            "Remote Control · Running" => "リモート操作 · 実行中",
            "Remote Control…" => "リモート操作…",
            "Cancelling…" => "キャンセル中…",
            "Cancel export" => "書き出しをキャンセル",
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
            _ => english,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct McpListenerPreferences {
    pub(crate) port: u16,
    pub(crate) toolsets: String,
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

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub language: Language,
    pub classic: bool,
    pub stream_wav: bool,
    pub lookahead: bool,
    pub piano_roll_single_click_adds_note: bool,
    pub piano_roll_label_all_notes: bool,
    pub fade_audio_on_split: bool,
    pub open_detail_on_select: bool,
    pub arrangement_show_meter_track: bool,
    pub transport_show_time: bool,
    pub(crate) session_grid: SessionGridOrientation,
    pub(crate) session_inspector: bool,
    pub(crate) metronome_sounds: crate::workspace_ui::metronome::SoundFiles,
    pub(crate) metronome_patterns: BTreeMap<String, crate::workspace_ui::metronome::Preset>,
    pub(crate) mcp_listener: Option<McpListenerPreferences>,
    pub(crate) arrangement_grid: crate::edit_grid::GridSettings,
    #[serde(default = "crate::edit_grid::GridSettings::clip_default")]
    pub(crate) clip_grid: crate::edit_grid::GridSettings,
    pub(crate) controller_lanes: crate::editor::ControllerLanePreferences,
    pub(crate) phrase_bars: crate::edit_grid::PhraseBars,
    pub(crate) recent_instruments: Vec<crate::arrangement::add_track::Instrument>,
    shortcuts: BTreeMap<Shortcut, KeyboardShortcut>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: Language::default(),
            classic: false,
            stream_wav: false,
            lookahead: false,
            piano_roll_single_click_adds_note: false,
            piano_roll_label_all_notes: false,
            fade_audio_on_split: true,
            open_detail_on_select: false,
            arrangement_show_meter_track: false,
            transport_show_time: false,
            session_grid: SessionGridOrientation::default(),
            session_inspector: false,
            metronome_sounds: Default::default(),
            metronome_patterns: BTreeMap::new(),
            mcp_listener: None,
            arrangement_grid: crate::edit_grid::GridSettings::default(),
            clip_grid: crate::edit_grid::GridSettings::clip_default(),
            controller_lanes: Default::default(),
            phrase_bars: crate::edit_grid::PhraseBars::Off,
            recent_instruments: Vec::new(),
            shortcuts: BTreeMap::new(),
        }
    }
}

impl Preferences {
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
        prefs.controller_lanes.normalize();
        // Profiles from before Fullscreen was registered may have used F11 elsewhere.
        let displaced = prefs.shortcuts.iter().find_map(|(&id, &binding)| {
            (id != Fullscreen
                && binding == FULLSCREEN_BINDING
                && prefs.binding(Fullscreen) == FULLSCREEN_BINDING)
                .then_some(id)
        });
        if let Some(id) = displaced {
            prefs.shortcuts.remove(&id);
        }
        // Older profiles could use a newly registered default for another command.
        for id in [
            Save,
            SaveAs,
            Consolidate,
            Record,
            Loop,
            LoopRecordMode,
            BrowserBack,
            BrowserForward,
            BrowserUp,
            BrowserEditPath,
        ]
        .into_iter()
        .chain(displaced)
        {
            if !prefs.shortcuts.contains_key(&id)
                && prefs.shortcuts.iter().any(|(&other, &key)| {
                    key == prefs.binding(id) && !shares_loop_binding(id, other, key)
                })
            {
                let default = prefs.binding(id);
                let alternate = KeyboardShortcut::new(
                    default.modifiers.plus(Modifiers::ALT),
                    default.logical_key,
                );
                let fallback = std::iter::once(alternate)
                    .chain(
                        Key::ALL
                            .iter()
                            .map(|&key| KeyboardShortcut::new(Modifiers::NONE, key)),
                    )
                    .find(|&key| {
                        valid_replacement(id, key)
                            && commands().all(|(other, ..)| prefs.binding(other) != key)
                    })
                    .expect("there are more function keys than other assignable commands");
                prefs.shortcuts.insert(id, fallback);
            }
        }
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
            found |= matches
                && !(matches!(
                    command,
                    Fullscreen
                        | Consolidate
                        | GroupTracks
                        | UngroupTracks
                        | Loop
                        | LoopRecordMode
                        | Play
                        | Stop
                        | Record
                        | Metronome
                ) && matches!(event, Event::Key { repeat: true, .. }));
            !matches
        });
        found
    }

    pub(crate) fn consume_browser(&self, input: &mut InputState, command: Shortcut) -> bool {
        if self.consume(input, command) {
            return true;
        }
        if cfg!(target_os = "macos") || self.shortcuts.contains_key(&command) {
            return false;
        }
        let key = match command {
            BrowserBack => Key::ArrowLeft,
            BrowserForward => Key::ArrowRight,
            BrowserUp => Key::ArrowUp,
            _ => return false,
        };
        let mut pressed = false;
        input.events.retain(|event| {
            let hit = matches!(event, Event::Key {
                key: actual, pressed: true, modifiers, ..
            } if *actual == key && modifiers.matches_exact(Modifiers::ALT));
            pressed |= hit;
            !hit
        });
        pressed
    }

    fn conflict(&self) -> Option<&'static str> {
        for (index, (id, _, default)) in commands().enumerate() {
            let binding = self.binding(id);
            if binding != default && (id.is_fixed() || !valid_replacement(id, binding)) {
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

fn shares_loop_binding(a: Shortcut, b: Shortcut, binding: KeyboardShortcut) -> bool {
    // Browser path editing handles its default first while the file list has focus.
    matches!((a, b), (Loop, BrowserEditPath) | (BrowserEditPath, Loop))
        && binding == KeyboardShortcut::new(Modifiers::COMMAND, Key::L)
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
                for (classic, label) in [(false, tr("Current")), (true, tr("Classic"))] {
                    let selected = draft.classic == classic;
                    let choice = ui.selectable_value(&mut draft.classic, classic, label);
                    choice.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            choice.enabled(),
                            selected,
                            label,
                        )
                    });
                }
            });
            ui.horizontal(|ui| {
                let label = ui.label(tr("Phrase lines"));
                egui::ComboBox::from_id_salt("arrangement-phrase-lines")
                    .selected_text(tr(draft.phrase_bars.label()))
                    .show_ui(ui, |ui| {
                        for (bars, name) in crate::edit_grid::PhraseBars::OPTIONS {
                            ui.selectable_value(&mut draft.phrase_bars, bars, tr(name));
                        }
                    })
                    .response
                    .labelled_by(label.id);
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
            ui.strong(tr("Editing"));
            ui.horizontal(|ui| {
                let label = ui.label(tr("Session grid"));
                egui::ComboBox::from_id_salt("session-grid-orientation")
                    .selected_text(tr(draft.session_grid.label()))
                    .show_ui(ui, |ui| {
                        for orientation in [SessionGridOrientation::Down, SessionGridOrientation::Across] {
                            ui.selectable_value(&mut draft.session_grid, orientation, tr(orientation.label()));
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
            ui.checkbox(
                &mut draft.piano_roll_label_all_notes,
                tr("Label every note in the piano roll"),
            );
            ui.checkbox(
                &mut draft.fade_audio_on_split,
                tr("Fade audio clips when splitting"),
            );
            ui.checkbox(
                &mut draft.open_detail_on_select,
                tr("Open the detail panel when you select a track or clip"),
            );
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
                                    .add_enabled(!id.is_fixed(), egui::Button::new(caption))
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
            ctx.request_repaint();
        }
        if !can_change_storage {
            draft.stream_wav = self.current.stream_wav;
            draft.lookahead = self.current.lookahead;
        }
        if apply {
            self.current = Preferences {
                mcp_listener: self.current.mcp_listener.take(),
                recent_instruments: std::mem::take(&mut self.current.recent_instruments),
                ..self.draft.take().unwrap()
            };
        } else if cancel || modal.should_close() {
            self.draft = None;
            theme::apply(ctx, self.current.classic);
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Store(String);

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
                ctx.input_mut(|input| prefs.clip_grid.shortcut(input));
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
            (SaveAs, Save),
            (Export, Consolidate),
            (Export, Record),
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
        settings.listening = Some(Rename);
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
            |ctx| settings.capture(ctx),
        );
        assert_eq!(
            settings.error.as_deref(),
            Some("Already assigned to · Toggle full screen")
        );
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
            settings.listening = Some(command);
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
                |ctx| settings.capture(ctx),
            );
            assert_eq!(settings.error, None);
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
