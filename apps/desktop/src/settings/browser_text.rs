// SPDX-License-Identifier: AGPL-3.0-only

//! The Japanese wording of the library browser, for text that no other screen had translated.

pub(super) fn japanese(english: &str) -> Option<&'static str> {
    Some(match english {
        "Instruments" => "楽器",
        "Audio Effects" => "オーディオエフェクト",
        "MIDI Effects" => "MIDIエフェクト",
        "Files" => "ファイル",
        "Presets" => "プリセット",
        "Packs" => "パック",
        "Projects" => "プロジェクト",
        "Content folders" => "コンテンツのフォルダー",
        "custom" => "指定",
        "default" => "既定",
        "The browser's Files tab shows every folder here. Downloaded sample packs go into the default folder. Removing a folder only takes it out of the browser — nothing on disk changes." => {
            "ブラウザーの「ファイル」タブには、ここにあるすべてのフォルダーが表示されます。ダウンロードしたサンプルパックは既定のフォルダーに入ります。フォルダーを外してもブラウザーから消えるだけで、ディスク上のファイルは変わりません。"
        }
        "Map" => "マップ",
        "History" => "履歴",
        "Track inspector" => "トラックインスペクター",
        "Mute" => "ミュート",
        "Solo" => "ソロ",
        "Synths" => "シンセ",
        "Keys & physical" => "鍵盤・物理モデル",
        "Drums" => "ドラム",
        "Samplers" => "サンプラー",
        "EQ & filter" => "EQ・フィルター",
        "Dynamics" => "ダイナミクス",
        "Reverb & delay" => "リバーブ・ディレイ",
        "Modulation" => "モジュレーション",
        "Distortion" => "歪み",
        "Pitch & time" => "ピッチ・タイム",
        "Utility" => "ユーティリティ",
        "Generate" => "生成",
        "Shape" => "加工",
        "Other" => "その他",
        "Physical synth" => "物理モデルシンセ",
        "Wavetable synth" => "ウェーブテーブルシンセ",
        "Analog synth" => "アナログシンセ",
        "Arp synth" => "アルペジオシンセ",
        "FM synth" => "FMシンセ",
        "Granular synth" => "グラニュラーシンセ",
        "Vector-morph synth" => "ベクターモーフシンセ",
        "Drum machine" => "ドラムマシン",
        "Mono synth" => "モノシンセ",
        "Poly synth" => "ポリシンセ",
        "Paraphonic synth" => "パラフォニックシンセ",
        "Morphing poly" => "モーフィングポリシンセ",
        "Hardware synth" => "外部シンセ",
        "Custom instrument" => "自作の楽器",
        "Electric piano" => "エレクトリックピアノ",
        "Multisample" => "マルチサンプル",
        "3-band EQ" => "3バンドEQ",
        "8-band EQ" => "8バンドEQ",
        "Multiband dynamics" => "マルチバンドダイナミクス",
        "Analyzer / scope" => "アナライザー・スコープ",
        "Hybrid reverb" => "ハイブリッドリバーブ",
        "Gate" => "ゲート",
        "Amplifier" => "アンプ",
        "Envelope / LFO" => "エンベロープ／LFO",
        "Vintage saturator" => "ビンテージサチュレーター",
        "Saturator" => "サチュレーター",
        "Auto-pan" => "オートパン",
        "Flanger" => "フランジャー",
        "Phaser" => "フェイザー",
        "Chorus" => "コーラス",
        "Vocoder" => "ボコーダー",
        "Pitch quantizer" => "ピッチクオンタイザー",
        "Pitch shifter" => "ピッチシフター",
        "Morphing and cross-synthesis" => "モーフィングとクロスシンセシス",
        "Your own instrument" => "自作の楽器",
        "Your own effect" => "自作のエフェクト",
        "Your own MIDI effect" => "自作のMIDIエフェクト",
        "Pitch correction" => "ピッチ補正",
        "Glitch & repeats" => "グリッチとリピート",
        "Bit crusher" => "ビットクラッシャー",
        "Dynamic EQ" => "ダイナミックEQ",
        "Limiter" => "リミッター",
        "Looper" => "ルーパー",
        "Step arpeggiator" => "ステップアルペジエーター",
        "Stacked intervals" => "音程の重ね",
        "Pitch quantize" => "音階に補正",
        "Force note length" => "音符の長さを固定",
        "Velocity shaping" => "ベロシティの調整",
        "Random transpose" => "ランダム移調",
        "Chains of MIDI effects" => "MIDIエフェクトのチェーン",
        "Built-in" => "内蔵",
        "Patch" => "パッチ",
        "Found by an earlier scan. Review its file before using it in this project." => {
            "以前の走査で見つかった項目です。このプロジェクトで使う前にファイルを確認してください。"
        }
        "Plug-in filters" => "プラグインの絞り込み",
        "Plug-in filters (active)" => "プラグインの絞り込み（適用中）",
        "Vendor" => "提供元",
        "All vendors" => "すべての提供元",
        "Plug-in view" => "プラグインの表示",
        "Group plug-ins by vendor" => "プラグインを提供元別にまとめる",
        "Show alternate formats" => "別形式も表示",
        "Move {0} up" => "{0} を上へ",
        "Show type tags" => "種類を表示",
        "Show categories" => "分類を表示",
        "Group by source" => "入手元でまとめる",
        "Favorites first" => "お気に入りを先頭に",
        "Edit Tags" => "タグを編集",
        "Browser view options" => "ブラウザーの表示設定",
        "Search devices" => "機器を検索",
        "Search devices by name, category, format, vendor, or tag" => {
            "名前、分類、形式、提供元、タグで機器を検索"
        }
        "Search files and tags" => "ファイルとタグを検索",
        "Search presets" => "プリセットを検索",
        "Search projects" => "プロジェクトを検索",
        "Search nodes" => "ノードを検索",
        "Import device…" => "機器を読み込む…",
        "Refresh device library" => "機器ライブラリを更新",
        "Open Library Trash…" => "ライブラリのごみ箱を開く…",
        "Library over capacity. Move saved patches to Library Trash. If unrecognized files are taking up space, inspect the library folder, move those files aside, then refresh the device library." => {
            "ライブラリの容量を超えています。保存したパッチをライブラリのごみ箱へ移してください。認識できないファイルが容量を使っている場合は、フォルダーを確認して別の場所へ移し、機器ライブラリを更新してください。"
        }
        "The library folder is scripting/devices/library under the NDMS data folder." => {
            "ライブラリのフォルダーは、NDMS のデータフォルダー内の scripting/devices/library です。"
        }
        "Copy library folder path" => "ライブラリのパスをコピー",
        "First library page" => "ライブラリの最初のページ",
        "Next library page" => "ライブラリの次のページ",
        "Device editing is unavailable during the current operation." => {
            "処理中のため機器を編集できません。"
        }
        "Select an instrument track." => "楽器トラックを選択してください。",
        "Select an unfrozen track." => "フリーズしていないトラックを選択してください。",
        "Activate an effect to add it on a new audio track." => {
            "エフェクトを選ぶと新しいオーディオトラックに追加します。"
        }
        "Activate an effect to add it to Master." => "エフェクトを選ぶとマスターに追加します。",
        "Activate an instrument to add it on a new track." => {
            "楽器を選ぶと新しいトラックに追加します。"
        }
        "No instruments yet" => "楽器がありません",
        "Choose and approve an instrument in the track's Native plug-ins section to add it here." => {
            "トラックの「Native plug-ins」で楽器を選んで承認すると、ここに表示されます。"
        }
        "No audio effects yet" => "オーディオエフェクトがありません",
        "Choose and approve an effect in the track's Native plug-ins section to add it here." => {
            "トラックの「Native plug-ins」でエフェクトを選んで承認すると、ここに表示されます。"
        }
        "No MIDI effects yet" => "MIDIエフェクトがありません",
        "Add MIDI effects before an instrument to process incoming notes." => {
            "楽器の前にMIDIエフェクトを追加すると、入力された音符を加工できます。"
        }
        "Plug-in presets are unavailable for preview." => {
            "プラグインのプリセットは試聴できません。"
        }
        "This device has no self-contained preview." => "この機器は単独では試聴できません。",
        "Add device" => "機器を追加",
        "Export…" => "書き出す…",
        "Move to Trash…" => "ごみ箱へ移動…",
        "Matching devices and presets" => "該当する機器とプリセット",
        "Move saved device to Trash?" => "保存した機器をごみ箱へ移動しますか？",
        "Restore devices from Library Trash in the device browser’s view options." => {
            "ブラウザーの表示設定にある「ライブラリのごみ箱を開く」から元に戻せます。"
        }
        "Move to Library Trash" => "ライブラリのごみ箱へ移動",
        "System Trash can be emptied outside NDMS. Restore there first, then restore from Library Trash." => {
            "システムのごみ箱は NDMS の外で空にされることがあります。先にシステムのごみ箱から戻し、次にライブラリのごみ箱から戻してください。"
        }
        "Move to System Trash" => "システムのごみ箱へ移動",
        "Library Trash" => "ライブラリのごみ箱",
        "No restorable devices on this page." => "このページに復元できる機器はありません。",
        "No restorable devices in Library Trash." => {
            "ライブラリのごみ箱に復元できる機器はありません。"
        }
        "Restore {0}" => "{0} を元に戻す",
        "First page" => "最初のページ",
        "Next page" => "次のページ",
        "Double-click to review" => "ダブルクリックで確認",
        "Double-click to add" => "ダブルクリックで追加",
        "Drag to a track or device chain" => "トラックまたは機器の列にドラッグ",
        "Remove from Favorites" => "お気に入りから削除",
        "Add to Favorites" => "お気に入りに追加",
        "{0} built-in · {1}" => "内蔵 {0} · {1}",
        "{0} samples" => "サンプル {0}件",
        "{0} presets" => "プリセット {0}件",
        "{0} projects" => "プロジェクト {0}件",
        "{0} nodes" => "ノード {0}件",
        "Scanning folders…" => "フォルダーを走査中…",
        "Reading projects…" => "プロジェクトを読み込み中…",
        "Matching files and folders" => "該当するファイルとフォルダー",
        "Matching nodes" => "該当するノード",
        "Matching presets" => "該当するプリセット",
        "Matching projects" => "該当するプロジェクト",
        "No matches" => "一致する項目がありません",
        "Try a different search or clear the filters." => {
            "検索語を変えるか、絞り込みを解除してください。"
        }
        "Tree" => "階層",
        "Browse" => "参照",
        "Favorites only" => "お気に入りのみ",
        "Add this folder" => "このフォルダーを追加",
        "Relink WAV…" => "WAVを再リンク…",
        "Restore missing samples matching the audio content of a selected WAV." => {
            "選んだWAVと音声の内容が一致する、見つからないサンプルを復元します。"
        }
        "No local folders" => "登録したフォルダーがありません",
        "Choose Add folder to browse a local folder containing audio or MIDI files." => {
            "「フォルダーを追加」で、オーディオまたはMIDIファイルのあるフォルダーを選んでください。"
        }
        "Reading folder…" => "フォルダーを読み込み中…",
        "The file list will appear when the folder is ready." => {
            "読み込みが終わるとファイルを表示します。"
        }
        "Cannot read this folder" => "このフォルダーを読み込めません",
        "Check its location and permissions." => "場所とアクセス権を確認してください。",
        "No matches yet" => "まだ一致する項目がありません",
        "Sample analysis is still running. More matches may appear as it progresses." => {
            "サンプルを解析中です。進むと一致する項目が増えることがあります。"
        }
        "Reconnect the folder and try again." => {
            "フォルダーを接続し直してから、もう一度お試しください。"
        }
        "No audio or MIDI files here" => "オーディオまたはMIDIファイルがありません",
        "Browse another folder or add audio or MIDI files to this folder." => {
            "別のフォルダーを開くか、このフォルダーにファイルを追加してください。"
        }
        "No samples yet" => "サンプルがありません",
        "Folder" => "フォルダー",
        "Mosaic instrument" => "Mosaic の楽器",
        "MIDI file" => "MIDIファイル",
        "Sample" => "サンプル",
        "Collapse folder" => "フォルダーを閉じる",
        "Expand folder" => "フォルダーを開く",
        "Source of the selected audio clip" => "選択中のオーディオクリップの元ファイル",
        "Open" => "開く",
        "Add to sample folders" => "サンプルフォルダーに追加",
        "Show in {0}" => "{0} で表示",
        "Show similar sounds" => "似た音を表示",
        "Back" => "戻る",
        "Forward" => "進む",
        "Up" => "上へ",
        "Home" => "ホーム",
        "BPM" => "テンポ",
        "Nota Kits" => "Nota キット",
        "Go to the default sample folder" => "既定のサンプルフォルダーへ移動",
        "Path copied" => "パスをコピーしました",
        "This sample folder is already registered." => "このサンプルフォルダーは登録済みです。",
        "This folder is inside the sample folder {0}." => {
            "このフォルダーはサンプルフォルダー {0} の中にあります。"
        }
        "This folder contains the sample folder {0}." => {
            "このフォルダーはサンプルフォルダー {0} を含んでいます。"
        }
        "Could not open folder: {0}" => "フォルダーを開けませんでした: {0}",
        "Could not read {0} entries in {1}" => "{1} の {0} 件を読めませんでした",
        "Cancelled import of {0}." => "{0} の読み込みを取り消しました。",
        "Imported preset “{0}”." => "プリセット「{0}」を読み込みました。",
        "Remove the default sample folder?" => "既定のサンプルフォルダーを外しますか？",
        "{0} becomes the default sample folder. Files stay on disk." => {
            "{0} が既定のサンプルフォルダーになります。ファイルはディスクに残ります。"
        }
        "Volumes" => "ボリューム",
        "Approved folders" => "承認済みのフォルダー",
        "Browse without indexing" => "解析せずに参照",
        "Path…" => "パス…",
        "Edit path" => "パスを編集",
        "Copy path" => "パスをコピー",
        "Folder or file path" => "フォルダーまたはファイルのパス",
        "Computer" => "コンピューター",
        "Open in Mosaic…" => "Mosaic で開く…",
        "Add MIDI track" => "MIDIトラックを追加",
        "Add to track" => "トラックに追加",
        "Unfavorite" => "お気に入りを解除",
        "Favorite" => "お気に入り",
        "Remove tag" => "タグを外す",
        "Tag" => "タグ",
        "Add tag" => "タグを追加",
        "Show waveform previews" => "波形のプレビューを表示",
        "Formats  WAV, AIFF, FLAC, MP3" => "対応形式  WAV、AIFF、FLAC、MP3",
        "Recent imports" => "最近読み込んだファイル",
        "Play preview" => "プレビューを再生",
        "Play when selecting a preset" => "プリセットを選ぶと再生",
        "Play when selecting a sample" => "サンプルを選ぶと再生",
        "Demo input · {0}" => "試聴の入力 · {0}",
        "Files sample · {0}" => "ファイルのサンプル · {0}",
        "Warp loops to project tempo" => "ループをプロジェクトのテンポに合わせる",
        "Transpose to project key" => "プロジェクトのキーに移調",
        "One-shot" => "ワンショット",
        "Loops" => "ループ",
        "One-shots" => "ワンショット",
        "Min BPM" => "最小BPM",
        "Max BPM" => "最大BPM",
        "Project tempo ±5%" => "プロジェクトのテンポ ±5%",
        "Any tempo" => "すべてのテンポ",
        "Key" => "キー",
        "Project key · {0}" => "プロジェクトのキー · {0}",
        "Any key" => "すべてのキー",
        "Similar to {0}" => "{0} に似た音",
        "Finding sounds similar to {0}…" => "{0} に似た音を検索中…",
        "No similar sounds found." => "似た音は見つかりませんでした。",
        " · analysing {0} %" => " · 解析中 {0} %",
        "Similar sound search stopped." => "似た音の検索が止まりました。",
        "Could not start sample analysis." => "サンプルの解析を始められませんでした。",
        "Sample index could not be saved." => "サンプルの索引を保存できませんでした。",
        "Sample analysis stopped." => "サンプルの解析が止まりました。",
        "Could not start similar sound search." => "似た音の検索を始められませんでした。",
        "Repeat preview" => "繰り返し再生",
        "Switch preview waveform and spectrum" => "波形とスペクトラムを切り替え",
        "WAVE" => "波形",
        "SPEC" => "スペクトラム",
        "Preview volume" => "試聴の音量",
        "Preview volume · {0} dB" => "試聴の音量 · {0} dB",
        "Auto preview" => "自動試聴",
        "Loading…" => "読み込み中…",
        "Preview spectrum" => "試聴のスペクトラム",
        "Sample waveform" => "サンプルの波形",
        "Play to see the spectrum" => "再生するとスペクトラムを表示します",
        "Preview {0}" => "{0} を試聴",
        "Preview is unavailable during the current operation." => "処理中のため試聴できません。",
        "Hold" => "ホールド",
        "Keys" => "鍵盤",
        "Bass" => "ベース",
        "Pop" => "ポップ",
        "House" => "ハウス",
        "Techno" => "テクノ",
        "Hip-Hop" => "ヒップホップ",
        "Trap" => "トラップ",
        "Drum & Bass" => "ドラムンベース",
        "Synthwave" => "シンセウェーブ",
        "Ambient" => "アンビエント",
        "Files sample" => "ファイルのサンプル",
        "Modulator" => "モジュレーター",
        "Converter" => "変換",
        "Control" => "操作子",
        "CV utility" => "CVユーティリティ",
        "Monitor" => "モニター",
        "A low-frequency oscillator for cyclical modulation." => {
            "周期的に変化させる低周波オシレーターです。"
        }
        "Turns the track’s loudness into a control signal." => {
            "トラックの音量を制御信号に変えます。"
        }
        "Converts notes, velocity and controllers to control signals." => {
            "音符、ベロシティ、コントローラーを制御信号に変えます。"
        }
        "An attack, decay, sustain and release envelope." => {
            "アタック、ディケイ、サステイン、リリースのエンベロープです。"
        }
        "One knob for several modulation destinations." => {
            "1つのつまみで複数の変調先を動かします。"
        }
        "Adds, multiplies or mixes two control signals." => {
            "2つの制御信号を加算、乗算、混合します。"
        }
        "Displays a control signal over time." => "制御信号の時間変化を表示します。",
        "Modular nodes" => "モジュラーのノード",
        "Select an editable track to add nodes." => {
            "ノードを追加するには、編集できるトラックを選択してください。"
        }
        "Drag to the track diagram, double-click or press Enter to add a node." => {
            "図にドラッグ、ダブルクリック、または Enter でノードを追加します。"
        }
        "Audio effect" => "オーディオエフェクト",
        "MIDI effect" => "MIDIエフェクト",
        "Sampler" => "Sampler",
        "Preset" => "プリセット",
        "Select a track or the Master with a built-in effect, instrument or rack." => {
            "内蔵エフェクト、楽器、ラックのあるトラックかマスターを選択してください。"
        }
        "Select device" => "機器を選択",
        "Preset Trash" => "プリセットのごみ箱",
        "No presets yet" => "プリセットがありません",
        "Select a supported device, enter a preset name, then choose Save preset." => {
            "対応する機器を選び、名前を入力して「プリセットを保存」を押してください。"
        }
        "Delete preset…" => "プリセットを削除…",
        "Apply preset" => "プリセットを適用",
        "Remove preset" => "プリセットを削除",
        "This preset needs a matching approved plug-in in the browser." => {
            "このプリセットには、ブラウザーで承認済みの同じプラグインが必要です。"
        }
        "Select an unfrozen track for this effect." => {
            "このエフェクトを入れる、フリーズしていないトラックを選択してください。"
        }
        "Select a matching device" => "対応する機器を選択してください",
        "Create rack track" => "ラックのトラックを作成",
        "Add rack to track" => "トラックにラックを追加",
        "Add rack to Master" => "マスターにラックを追加",
        "Audition preset" => "プリセットを試聴",
        "Play this preset in the browser" => "このプリセットをブラウザーで再生します",
        "Replace rack contents?" => "ラックの中身を置き換えますか？",
        "This replaces the chains, their MIDI assignments and saved device state. Undo restores the previous rack." => {
            "チェーン、MIDIの割り当て、保存した機器の状態を置き換えます。取り消すと前のラックに戻ります。"
        }
        "External plug-ins need approval again. Review each Custom effect and clear its bypass to enable it." => {
            "外部プラグインは再び承認が必要です。自作エフェクトは内容を確認し、バイパスを外すと有効になります。"
        }
        "Replace rack contents" => "ラックの中身を置き換える",
        "Track {0} · {1} at position {2}" => "トラック {0} · {2} 番目の {1}",
        "Master · {0} at position {1}" => "マスター · {1} 番目の {0}",
        "Where should this preset go?" => "このプリセットをどこへ移動しますか？",
        "You can restore this preset from Preset Trash." => "プリセットのごみ箱から元に戻せます。",
        "System Trash moves the preset file to your computer’s trash. NDMS keeps a recovery entry in Preset Trash." => {
            "システムのごみ箱を選ぶと、プリセットのファイルをコンピューターのごみ箱へ移します。復元用の記録はプリセットのごみ箱に残ります。"
        }
        "Move to Preset Trash" => "プリセットのごみ箱へ移動",
        "Preset Trash is empty." => "プリセットのごみ箱は空です。",
        "Reveal {0} in {1}" => "{1} で{0}を表示",
        "Show {0} in {1}" => "{1} で{0}を表示",
        "presets folder" => "プリセットのフォルダー",
        "preset file" => "プリセットのファイル",
        "Projects folder…" => "プロジェクトのフォルダー…",
        "Use default folder" => "既定のフォルダーを使う",
        "Use {0} and create it if needed." => "{0} を使います。なければ作成します。",
        "Default · {0}" => "既定 · {0}",
        "Date" => "日付",
        "Name" => "名前",
        "Project Trash" => "プロジェクトのごみ箱",
        "Projects appear here as their summaries are read." => {
            "概要を読み込んだプロジェクトから順に表示します。"
        }
        "Project Trash is empty" => "プロジェクトのごみ箱は空です",
        "Projects moved to NDMS Trash can be restored here." => {
            "NDMS のごみ箱へ移したプロジェクトをここから復元できます。"
        }
        "No projects yet" => "プロジェクトがありません",
        "Choose a Projects folder and save a project there to see it here." => {
            "プロジェクトのフォルダーを選び、そこに保存するとここに表示されます。"
        }
        "Current project" => "開いているプロジェクト",
        "Current project · {0}" => "開いているプロジェクト · {0}",
        "Copy recovery path" => "復元用のパスをコピー",
        "Restore to original location" => "元の場所に戻す",
        "Move to Project Trash…" => "プロジェクトのごみ箱へ移動…",
        "Move to System Trash…" => "システムのごみ箱へ移動…",
        "Project actions" => "プロジェクトの操作",
        "Move project to System Trash?" => "プロジェクトをシステムのごみ箱へ移動しますか？",
        "Restore from System Trash first, then from Project Trash. Emptying System Trash can permanently delete this project." => {
            "戻すときは、先にシステムのごみ箱、次にプロジェクトのごみ箱から戻してください。システムのごみ箱を空にすると、このプロジェクトは完全に削除されることがあります。"
        }
        "Tags" => "タグ",
        "New tag" => "新しいタグ",
        "New tag…" => "新しいタグ…",
        "Favorites" => "お気に入り",
        "More tag filters" => "その他のタグ",
        "Delete tag…" => "タグを削除…",
        "Delete this tag and clear its assignments?" => {
            "このタグを削除し、割り当ても解除しますか？"
        }
        "Delete tag" => "タグを削除",
        "Gold" => "金",
        "Red" => "赤",
        "Yellow" => "黄",
        "Color" => "カラー",
        "Cyan" => "水色",
        "Purple" => "紫",
        "Gray" => "灰",
        "Enter a tag name." => "タグの名前を入力してください。",
        "A tag with that name already exists." => "同じ名前のタグがあります。",
        "Every track ends up here. Its devices are in the Devices panel." => {
            "すべてのトラックがここに集まります。デバイスは「デバイス」パネルにあります。"
        }
        "Select a track to inspect it." => "トラックを選択すると内容を表示します。",
        "Audio track" => "オーディオトラック",
        "Instrument track" => "楽器トラック",
        "Return track" => "リターントラック",
        "Group track" => "グループトラック",
        "Arm" => "録音待機",
        "Folder name" => "フォルダー名",
        "Save name" => "名前を保存",
        "Use the folder name" => "フォルダーの名前を使う",
        "{0} (Unavailable)" => "{0}（接続なし）",
        "Default · New packs in Downloaded" => "既定 · 新しいパックは Downloaded に保存",
        "Installed pack · {0}" => "導入済みのパック · {0}",
        "Set as default" => "既定にする",
        "Use for Home and save new packs in Downloaded." => {
            "ホームとして使い、新しいパックを Downloaded に保存します。"
        }
        "Remove from browser" => "ブラウザーから外す",
        "Files stay on disk." => "ファイルは削除しません。",
        "{0} plug-ins" => "プラグイン {0}",
        "{0} plug-in" => "プラグイン {0}",
        "{0} sample" => "サンプル {0}件",
        "{0} preset" => "プリセット {0}件",
        "{0} project" => "プロジェクト {0}件",
        "{0} node" => "ノード {0}件",
        "{0} samples could not be analysed" => "解析できなかったサンプル {0}件",
        "{0} sample could not be analysed" => "解析できなかったサンプル {0}件",
        "{0} tracks" => "{0} トラック",
        "{0} track" => "{0} トラック",
        "{0} zone" => "{0} ゾーン",
        "{0} layer" => "{0} レイヤー",
        "Imported {0} zone" => "{0} ゾーンを読み込みました",
        "1 file · {0}" => "1 ファイル · {0}",
        "Finding notes in the samples… {0} / {1}" => "サンプルの音高を調べています… {0} / {1}",
        "There are no audio files here. Use WAV, AIFF, FLAC or MP3 samples." => {
            "ここに音声ファイルがありません。WAV・AIFF・FLAC・MP3 を使ってください。"
        }
        "Velocity layers" => "ベロシティレイヤー",
        "Release samples" => "リリースサンプル",
        "Saving the presets and loading the samples…" => {
            "プリセットを保存してサンプルを読み込んでいます…"
        }
        "The first one opens on a new track." => "最初の 1 つを新しいトラックで開きます。",
        "The first one replaces the program on {0}." => {
            "最初の 1 つで {0} のプログラムを置き換えます。"
        }
        "The preset folder is not available." => "プリセットフォルダーを使えません。",
        "{0} duplicate" => "重複 {0} 件",
        "{0} note from sample analysis" => "解析による音高 {0} 件",
        "Sample folders" => "サンプルフォルダー",
        "Rescan" => "再走査",
        "Add {0} and create it if needed." => "{0} を追加します。なければ作成します。",
        "Existing sample folders overlap. To resolve the overlap, remove a redundant registration. Files stay on disk." => {
            "登録したサンプルフォルダーが重なっています。重複した登録を外してください。ファイルは削除しません。"
        }
        "Folder display name" => "フォルダーの表示名",
        "Expand {0} presets" => "{0} のプリセットを開く",
        "Collapse {0} presets" => "{0} のプリセットを閉じる",
        "Double-click to apply or drag to a track or device chain." => {
            "ダブルクリックで適用、またはトラックか機器の列にドラッグします。"
        }
        "Drag to a compatible track or device chain." => {
            "対応するトラックまたは機器の列にドラッグします。"
        }
        "This factory preset has no self-contained preview." => {
            "このプリセットは単独では試聴できません。"
        }
        "Hardware channels" => "ハードウェア入力",
        "Master output" => "マスター出力",
        "Unavailable track" => "使用できないトラック",
        "Unavailable input" => "使用できない入力",
        "Monitor on record" => "録音中にモニター",
        "All inputs · {0}" => "すべての入力 · {0}",
        "No input" => "入力なし",
        "Ports and channels…" => "ポートとチャンネル…",
        "MIDI from" => "MIDI入力元",
        "Working copy needs review. Recover the bundle manually." => {
            "作業用の写しを確認してください。プロジェクトは手作業で復元します。"
        }
        "Project metadata unavailable" => "プロジェクトの概要を読み込めません",
        "Preparing {0}…" => "{0} を準備中…",
        "Processing… {0}" => "処理中… {0}",
        "Drop one Mosaic instrument at a time." => "Mosaic の楽器は1つずつドロップしてください。",
        "Sample folder scan stopped." => "サンプルフォルダーの走査が止まりました。",
        "Checking WAV content…" => "WAVの内容を確認中…",
        "Already checking a replacement WAV." => "置き換えるWAVを確認中です。",
        "Choose a WAV, AIFF, FLAC or MP3 file." => {
            "WAV、AIFF、FLAC、MP3のいずれかを選択してください。"
        }
        "The project changed before import. Choose the destination again." => {
            "読み込む前にプロジェクトが変わりました。追加先を選び直してください。"
        }
        "Choose an audio track and a valid position." => {
            "オーディオトラックと正しい位置を選択してください。"
        }
        "Cannot open {0}. Choose an existing local folder or a supported file." => {
            "存在するフォルダーか、対応するファイルを指定してください。"
        }
        "This folder is not indexed yet. Refresh and try again." => {
            "このフォルダーはまだ走査していません。更新してから、もう一度お試しください。"
        }
        "This sample folder is unavailable or its location changed." => {
            "このサンプルフォルダーに接続できないか、場所が変わっています。"
        }
        "A System Trash operation is still in progress." => {
            "システムのごみ箱への移動を処理中です。"
        }
        "Import audio" => "オーディオを読み込む",
        "WAV, AIFF, FLAC and MP3" => "WAV、AIFF、FLAC、MP3",
        "Relink missing sample" => "見つからないサンプルを再リンク",
        "Choose a sample folder to add and index" => "追加して走査するサンプルフォルダーを選択",
        "Choose a projects folder" => "プロジェクトのフォルダーを選択",
        "Import custom device" => "自作の機器を読み込む",
        "Export saved device" => "保存した機器を書き出す",
        "Custom device" => "自作の機器",
        "Previewing {0}" => "{0} を試聴中",
        "Custom device imported." => "自作の機器を読み込みました。",
        "Saved device exported." => "保存した機器を書き出しました。",
        "Saved device moved to Library Trash." => {
            "保存した機器をライブラリのごみ箱へ移動しました。"
        }
        "Saved device moved to System Trash. Restore there first, then restore from Library Trash." => {
            "保存した機器をシステムのごみ箱へ移動しました。戻すときは、先にシステムのごみ箱、次にライブラリのごみ箱から戻してください。"
        }
        "Library Trash opened." => "ライブラリのごみ箱を開きました。",
        "Saved device restored." => "保存した機器を元に戻しました。",
        "Device library page loaded." => "機器ライブラリのページを読み込みました。",
        "Device library refreshed." => "機器ライブラリを更新しました。",
        "The source file is not indexed in its Browser folder." => {
            "元のファイルは、ブラウザーのフォルダーの一覧にありません。"
        }
        "The file is no longer in an approved Browser folder." => {
            "ファイルは、承認済みのフォルダーの中にありません。"
        }
        "Saved preset storage is unavailable." => "プリセットの保存先を使用できません。",
        "The project changed during audio import. Choose the destination again." => {
            "読み込み中にプロジェクトが変わりました。追加先を選び直してください。"
        }
        "Audio import worker stopped." => "オーディオの読み込みが止まりました。",
        "Sample relink stopped." => "サンプルの再リンクが止まりました。",
        "The sample is outside its approved folder." => {
            "サンプルが承認済みのフォルダーの外にあります。"
        }
        "Connect an audio output to hear device and preset previews." => {
            "試聴するには音声の出力先を接続してください。"
        }
        "The audio output disconnected." => "音声の出力先が切断されました。",
        "Audition worker stopped." => "試聴の処理が止まりました。",
        "This device or preset produced no preview audio." => {
            "この機器またはプリセットからは試聴の音が出ませんでした。"
        }
        "Preview audio contains invalid samples." => "試聴の音に正しくない値が含まれています。",
        "Sample preview worker stopped." => "サンプルの試聴が止まりました。",
        "The selected sample changed or could not be read." => {
            "選択したサンプルは変更されたか、読み込めません。"
        }
        "The selected sample's location changed." => "選択したサンプルの場所が変わりました。",
        "The selected sample changed while loading." => "読み込み中にサンプルが変わりました。",
        "The selected Files sample is unavailable." => "選択したサンプルを使用できません。",
        "The selected Files sample changed." => "選択したサンプルが変わりました。",
        "The selected Files sample changed while decoding." => {
            "読み込み中にサンプルが変わりました。"
        }
        "Select a sample in an approved Files folder first." => {
            "先に、承認済みのフォルダーのサンプルを選択してください。"
        }
        "Choose an audio directory with a Unicode path." => {
            "Unicode で表せるパスのフォルダーを選択してください。"
        }
        "Choose a projects directory with a Unicode path." => {
            "Unicode で表せるパスのフォルダーを選択してください。"
        }
        "The registered sample folder is unavailable or its location changed." => {
            "登録したサンプルフォルダーに接続できないか、場所が変わっています。"
        }
        "Invalid preset name." => "プリセット名が正しくありません。",
        "The selected device is no longer available." => "選択した機器はなくなっています。",
        "The selected track is no longer available." => "選択したトラックはなくなっています。",
        "The device changed before saving the preset." => {
            "プリセットを保存する前に機器が変わりました。"
        }
        "Replace the saved preset?" => "保存したプリセットを置き換えますか？",
        "A preset with this name exists. It moves to Preset Trash, and you can restore it from there." => {
            "同じ名前のプリセットがあります。プリセットのごみ箱へ移動し、そこから元に戻せます。"
        }
        "Replace preset" => "プリセットを置き換え",
        "Preset replaced. The previous one is in Preset Trash." => {
            "プリセットを置き換えました。前のプリセットはプリセットのごみ箱にあります。"
        }
        "Saved preset restored." => "プリセットを元に戻しました。",
        "Saved preset moved to Preset Trash." => "プリセットをプリセットのごみ箱へ移動しました。",
        "The saved preset changed. Select it again." => {
            "プリセットが変わりました。選び直してください。"
        }
        "Preset file changed before the move." => {
            "移動する前にプリセットのファイルが変わりました。"
        }
        "Trash location changed before the move." => "移動する前にごみ箱の場所が変わりました。",
        "Preset file moved to System Trash. Restore the preset from Preset Trash." => {
            "プリセットのファイルをシステムのごみ箱へ移動しました。プリセットのごみ箱から元に戻せます。"
        }
        "Move unconfirmed. Restore the preset from Preset Trash." => {
            "移動を確認できません。プリセットのごみ箱から元に戻してください。"
        }
        "Restore from System Trash first, then from Project Trash." => {
            "戻すときは、先にシステムのごみ箱、次にプロジェクトのごみ箱から戻してください。"
        }
        "System Trash unavailable. The project is still in Project Trash." => {
            "システムのごみ箱を使用できません。プロジェクトはプロジェクトのごみ箱に残っています。"
        }
        "Move unconfirmed. Check System Trash and Project Trash." => {
            "移動を確認できません。システムのごみ箱とプロジェクトのごみ箱を確認してください。"
        }
        "Move interrupted. Check System Trash and the browser." => {
            "移動が中断しました。システムのごみ箱とブラウザーを確認してください。"
        }
        "Added {0}" => "{0} を追加しました",
        "Placed {0}. Playback output is disconnected." => {
            "{0} を配置しました。音声の出力先が接続されていません。"
        }
        "Placed {0}. Playback graph preparation failed." => {
            "{0} を配置しました。再生の準備に失敗しました。"
        }
        "file manager" => "ファイルマネージャー",
        "All channels" => "すべてのチャンネル",
        "Import preset" => "プリセットを読み込み",
        "Create track" => "トラックを作成",
        "Drive" => "ドライブ",
        "Custom" => "カスタム",
        "Octaves" => "オクターブ",
        "Down one octave" => "1 オクターブ下げる",
        "Up one octave" => "1 オクターブ上げる",
        "{0} notes · {1} oct · cycle {2} steps" => "{0} 音 · {1} オクターブ · 周期 {2} ステップ",
        "{0} · Lock {1}" => "{0} · ロック {1}",
        "Open in its own window" => "別ウィンドウで表示中",
        "The editor is open in its own window. Click to bring it forward; close the window to bring the editor back to the card." => {
            "エディターは別ウィンドウにあります。クリックで前面に出し、ウィンドウを閉じるとカードに戻ります。"
        }
        "This device is no longer in the rack." => "このデバイスはラックにありません。",
        _ => return None,
    })
}
