<!-- SPDX-License-Identifier: AGPL-3.0-only -->
<!-- Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS. -->
# Nota reference excerpts

Excerpts from `FEATURES.md` at Nota revision `ea4778c2d0b1048340542d955fdaec28642636e7`.

## Tempo and time signature
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L138-L139
bpm tempo meter 拍子 テンポ

- **Tempo (BPM)** and **time signature** (edited by dragging; the denominator snaps to a
  power of two), grid and quantization.

## Playback and transport
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L120-L137
playback play stop transport 再生 停止 トランスポート

- **Transport**: play / stop / record, playhead position. Click the position read-out to
  switch it between bars and time; the arrangement and clip editor rulers follow it.
  - **Stop returns to the launch point** (a seek sets the start anchor).
  - **Pause** (⇧Space) — the playhead stays where it stopped and Play carries on from there.
  - **Follow** keeps the playhead in view in Arrangement and in the docked and detached Piano Roll
    for Arrangement MIDI. During recording, the Piano Roll follows beyond the last clip.
    Horizontal navigation during playback pauses Follow until **Show playhead** (P), the Follow
    button or the next Play.
  - **Show playhead** (P, View menu, or the arrow the ruler shows when it is off screen) —
    scrolls the arrangement to the playhead without moving it.
  - **Launch quantize** (Q): None … 1/16 … 4 Bars — applied when launching slots and
    scenes in Session.
  - **Position**: clicking the readout toggles bars ↔ time (mm:ss.ms).
  - **DSP meter**: the share of each audio buffer the engine needs; its tooltip adds the
    CPU used by the whole Nota process, in the system monitor's scale.
    Click it to inspect 10, 30 or 60 seconds of load and dropouts, check memory usage
    or open Audio settings. **Advanced** shows logical CPUs by core and separate
    readings for the audio callback and render workers where available.

## Save, undo, and redo
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L89-L95
undo redo save project 保存 取り消し 元に戻す

- **Project**: create / open / save (`.nota`), autosaves, undo/redo for every editing
  operation — including volume, pan and master-volume moves and the parameters of effects,
  MIDI effects, instruments and plug-ins, from any source (device cards, Mixer, track
  headers, Session mixer, **MST**, Nota Remote, a MIDI controller, MCP), one step per move,
  and every arrangement section edit; a recorded automation pass undoes with its value.
  Mute, solo, sends and devices inside racks are not in the history; automation playback,
  opening a project and freezing add no steps.

## Version history
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L100-L108
history autosave branch save バージョン 履歴

- **Version history**: every save records a version inside the project. The browser's
  **History** tab draws them as a branching tree (the current one has an orange dot), each
  described by what it changed ("Added Bass · Tempo 120.00 → 124.00"); switch
  to any version, open one as a copy, or name, note, star and delete versions (⌘/Ctrl-click and
  Shift-click select several, deleted together from the footer or the context menu); a star button
  in the tab's header lists starred versions only. Saving on top
  of an older version branches. **Save Version with Note…** (⌥⌘S). The tab's menu deletes all
  unnamed versions at once; Settings → Library turns history off (erasing it, after a warning). Versions share their
  audio, so each costs only what it adds; **Save As** carries the history along.

## Add a track
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L366-L371
audio instrument return add track トラック 追加

- **Adding a track**: the `+ Instrument` / `+ Audio` / `+ Return` buttons above the
  arrangement, or the context menu — right-click the empty space below the tracks, or use
  `Add track ▸` in a track's own menu (the new track goes right after that track, or inside
  it when it is a group). `Add track ▸ Recent` (Arrangement and Session) lists the five
  instruments added most recently — built-in or plug-in, however they were added — and
  adds one in a click; the list is per user, and an uninstalled plug-in drops out of it.

## Mixer
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L383-L417
mixer track volume pan mute solo ミキサー 音量 ミュート パン

- **Mixer** (**View → Mixer**, ⌘⇧M / Ctrl+Shift+M, or the toolbar's **Mixer** button after
  Automation, which reads as on while the Mixer is shown, docked or in its window): a strip
  per track in the Arrangement's order — each group, then its tracks — then the returns,
  then the master (I/O, A/B sends,
  pan, fader with a stereo meter and dB read-out, M / S / Arm), the
  **Strips | Stereo map** switch and the pan law footer. It docks as a resizable panel under
  Arrangement, Session or Modular, above the Devices / Clip panel (either, both or neither),
  or pops out into its own window for a second screen — the panel's pop-out button, the
  window's dock button or **View → Mixer in its own window** switch it; the window is as wide
  as its strips and closes with Escape. Whether it is shown, where and how tall come back on
  the next launch. Strips fit the height they get: the devices hide first, then I/O rows, then
  sends, then the fader shortens; the footer's **Sends** / **I/O** / **Devices** toggles show a hidden section anyway (the
  strips then scroll). Faders, pan and M / S / Arm follow changes made anywhere else. The
  selected track's strip is outlined and scrolled into view.
  - **Devices**: between the pan control and the fader, each track and return strip lists
    its MIDI effects, instrument and audio effects in signal-flow order, with a switch per
    bypassable device — bypassing dims the row and follows the Devices panel and MCP.
    Double-click a row to open the device (a plug-in editor, or the Devices panel with the
    built-in selected); the dashed **Add device** slot opens the Devices panel to add one.
    The section scrolls inside the strip, the fader never moves; Compact strips
    show the first audio effect (or a dashed slot when there are none).
  - **Groups**: a bar with the group's name in its colour spans the group's strips, one bar
    row per nesting level. The triangle on a group strip folds it — in the Mixer and the
    Arrangement at once; the bar shows how many strips are hidden (**Drums +3**) and dots on
    the group strip flag a hidden track that is soloed, armed or clipped. Folding never
    changes the sound.
  - **Compact strips** (footer **Compact**, remembered): 72 px strips, about twice as many on
    screen, with the same controls — one-line I/O, A/B send bars, a pan bar, a wide stereo
    meter that is also the fader (drag anywhere on it; a triangle marks the volume on the
    meter's scale), the dB value, and full-width M / S / Arm.
  - **MIDI routes** (footer **MIDI routes**, or **View → MIDI routes**; remembered): a side
    panel beside the strips with a row per instrument track — what it listens to (every input,
    or ports with their channels), the track it takes MIDI from, and its instrument or External
    MIDI's port or role and channel — marking any port, role or track that isn't there. Filter by
    source or destination; click a row to pick its track. Read-only. MCP `get_midi_routes`.

## Pan law
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L427-L432
pan balance stereo パン バランス ステレオ

- **Pan law** (per project, in the Mixer footer: **Pan law** Stereo / Balance): under
  Stereo, panning a stereo track or return moves its whole image — at full pan both
  channels play from one side; under Balance the opposite channel fades out. Mono
  material and centred tracks sound the same either way. New projects use Stereo; projects
  from earlier versions keep Balance and are marked **Older project**. Switching is
  click-free during playback and one undo step. Groups keep their balance (marked **BAL**).

## Audio recording
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L859-L862
record audio input arm 録音 アーム 入力

- **Recording** from an input (microphone, line, interface) onto an audio track, with
  monitoring (in/auto/off). The input is any input of the device alone (**In 3** — mono,
  centred) or a stereo pair (**In 3/4**), named as the device names them; new tracks take
  In 1. MCP `list_audio_inputs`, `set_track_input`, `get_track_input`.

## Import audio
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L903-L903
import wav flac mp3 取り込み 音源 読み込み

- **Import** of audio files by drag and drop: WAV / AIFF / FLAC / MP3.

## Edit audio clips
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L904-L908
clip waveform trim fade split クリップ 波形 トリム 分割

- **Audio clip**: start and end, waveform drawing, trimming, split, fade in/out, clip
  gain. Changing the length shows the material actually being revealed or hidden. The
  waveform (lanes and clip editor) is an anti-aliased peak outline around its RMS body,
  resolved to device pixels at every zoom; the lanes can draw **Solid** or **Bars** instead
  (Settings → Appearance → Waveform).

## Reverse audio
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L909-L914
reverse audio direction 逆再生 反転

- **Reverse** (clip editor ▸ DIRECTION, or the clip's context menu): plays the clip
  backwards without touching the file, so it costs nothing to toggle and composes with
  gain, pitch and warp. The arrangement lane and the clip editor both draw it the way it
  sounds — the editor mirrors the whole view (brackets, warp markers, BPM chips, grid and
  cursor included) so the screen reads left-to-right in playing order — and trims and
  splits mirror, so the audible head and tail follow the edit.

## Warp and time-stretch
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L945-L960
warp stretch complex beats repitch ワープ タイムストレッチ

- **Warp / time-stretch**: **Complex** and **Complex Pro** modes (the latter with formant
  preservation, correct even when the sample rate and the device rate differ), plus
  transient detection. Trim brackets, warp markers and envelope points snap to the clip
  editors' snap grid. Warping runs in the background (the track shows "Processing…" and a
  re-warped clip plays its previous version until the new one is ready), so long files
  don't stall the app. The clip editor redraws the visible waveform at screen resolution.
  In-memory clips show individual samples at high zoom. Streamed clips use the waveform
  overview prepared during decode so drawing does not wait for disk reads. The ruler follows
  the clip's arrangement position in bars or time and shows finer divisions as you zoom.
  Click or drag the ruler, or drag the playhead line, to move the playhead (snapped on a
  warped clip, ⌥ free). The playhead shows while stopped too.
  - **Tempo** next to the Warp switch: the tempo the audio was recorded at — drag it or type
    it; **÷2** / **×2** fix a half- or double-time detection. Warp markers keep their relative
    timing; on an unwarped clip a tempo turns Warp on. One undo step each.
  - Dragging a warp marker (or a segment's BPM chip) stretches the waveform live; the clip is
    re-warped once on release, and Esc during the drag puts it back.

## Separate stems
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L938-L944
stems analysis demucs split ステム 音源分離

- **Separate Stems** (right-click an audio clip): the **htdemucs** AI model (Demucs v4)
  splits the clip into Drums, Bass, Other and Vocals — a group of four audio tracks under the
  clip's track. Each stem clip copies the original's shape exactly (region, warp markers, trim,
  reverse, envelopes, ADSR) over a stem file as long as the source, so it lines up sample for
  sample; the original clip is switched off. One undo step; runs locally (about a third of the
  clip's length on Apple Silicon) behind a progress dialog with Cancel; clips up to 10 minutes.
  The first use offers to download the model.

## Export the mix
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L1852-L1856
export render wav flac mp3 bounce 書き出し ミックス

- **Export the master** to WAV, FLAC or MP3: range (the loop region, the full song, or a
  Custom start and end typed as bar.beat), sample rate and, per format,
  bit depth (**pcm16 / pcm24 / float32** WAV; **16/24-bit** FLAC) or MP3 quality
  (**CBR 128/192/256/320 kbps**, 320 default). MP3 tops out at 48 kHz, so 96 kHz is
  not selectable for it; the footer size estimate follows the format.

## Normalize true peak
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L1860-L1864
peak normalize stems gain dBTP ピーク ノーマライズ

- **Normalize −1 dBTP** — against the true (inter-sample) peak, estimated with 4×
  oversampling: one render to a temporary file, peak measurement, then a rewrite with the
  exact make-up gain, so there is no risk of overshooting the ceiling because a second
  render differed. Stems share a single gain (taken from the full mix peak), so they still
  sum to −1 dBTP and keep their balance.

## Dither
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L1865-L1866
dither quantization pcm16 ディザー 量子化

- **Dither** — TPDF dithering before quantizing to 16 bit (offered only for 16-bit WAV
  and FLAC targets; 24 bit, float and MP3 do not need it).

## Piano Roll
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L495-L610
piano roll midi notes quantize ピアノロール ノート クオンタイズ

- **Piano Roll**: the full MIDI range, C−1 to G9; draw, move, stretch and delete notes on the snap grid; **QUANTIZE** with
  its own step (1/32 … 1/2, triplets; independent of the zoom) and strength; a velocity
  editor; transposing the selection. One toolbar combines the clip picker, dock controls,
  **Notes** and **Envelopes**, the tool palette and its options, snap and scale,
  **Fit**, **Hear** and the side panel toggle. **More** holds track commands and
  overflow. The side panel contains **Clip**, **Notes**, **Scale**, **Display** and
  **Generate**. The status line shows the current tool's gestures and the selection.
  - **Edit tools**: **Select**, **Draw**, **Paint**, **Line**, **Erase**, **Split** and **Mute**
    (keys 1–7), in the notes and the lanes under them. Draw places a note per click (drag
    right for its length; options Length, Velocity and **Chord** — a triad or seventh placed
    with one click); Paint lays a note per step (Repeat / Up / Down / Random); Line draws a
    note at each step along a line; Erase and Mute act on what a click or drag crosses; Split
    cuts at the grid or the pointer (⇧ every note under the cut). Select offers Marquee or
    Lasso. A **secondary tool** sits one key away: ⇧ + its number or a right-click in the
    palette sets it, holding Tab uses it. Outside Select a right-click deletes the note or
    point under the pointer. Options are remembered; each stroke is one undo step.
  - **Keep drawn notes in the scale** (Scale section): with the scale on, notes that Draw,
    Paint and Line place land on the nearest scale note.
  - Double-click empty space to draw a note (Settings → Editing → **Add a note with** can make it
    a single click), drag empty space to select notes, or double-click an existing note to delete it.
  - A note drawn takes the length and velocity of the note last touched (clicked, moved,
    resized or velocity-changed); before any note is touched, one grid step at velocity 0.8.
  - **Shape a note as you place it** (#45): keep the button down after the double-click and
    drag — the new note moves (pitch and time, on the grid, ⌥ free); hold ⇧ to drag its
    end and set the length, ⌘ (Ctrl) to drag up / down for velocity. The modifier can change
    mid-drag.
  - **Note audition** (**Hear** in the header, on by default): a note sounds while
    it is placed, clicked or dragged, re-sounding at each new pitch. Nothing is auditioned
    while a take is recording.
  - **Playable keys**: click a key to hear it, ⇧-drag to glide, ⌘-click to select every note
    of that pitch; a vertical drag on the keys zooms the rows.
  - **Key labels**: only C by default; Settings → Editing → Piano roll labels every note
    (C, C#, D…) instead — an aid for beginners. Folded rows and Drum Rack pads are always
    named either way.
  - Click the roll's ruler to put the playhead there, or drag along it to scrub (snapped to
    the grid, ⌥ free); the playhead line itself drags too, on the ruler or over empty grid.
    The roll shows the playhead while stopped, where playback will start, and its ruler
    reads the clip's arrangement position (a clip at bar 9 starts at 9). A Session slot
    plays on its own loop clock, so its editor counts from the slot's start and doesn't seek.
  - Hold Cmd/Ctrl and drag a note's center to move copies of the selection.
  - Drag either clip boundary in the Piano Roll ruler to resize an Arrangement MIDI clip.
    Hold Alt/Option to bypass snapping, or press Escape to cancel.
    A Session MIDI clip has its end there alone (a slot has no start): dragging it sets the
    slot's loop length. Its editor shows no Notes | Envelopes switch (slots have no clip
    envelopes).
  - Enable **Auto expand** in the side panel's Clip section to grow an Arrangement MIDI clip
    when a note is placed or stretched beyond its boundaries. The view scrolls past both
    clip edges to draw earlier or later notes, and zooming near an edge keeps the beat under
    the pointer in place. The clip and note edit undo together.
  - Drag a note's left edge to move its start (the end stays put); stacked notes keep
    separate velocity stems (grab a stem by its cap, ⇧-click to add it to the selection).
  - Drag the upper part of a note to adjust selected note velocities together.
  - Scroll over the selection velocity readout to adjust the selected notes by one step,
    or hold Shift for ten steps. The notes keep their velocity differences up to the range limit.
  - Right-click selected notes to mute or unmute them. Muted notes remain editable and
    their mute state is saved with the project.
  - Click a value in the selection strip to type a precise edit. Single notes show pitch,
    start, length and velocity. Multiple notes keep the pitch and velocity range readouts,
    which can apply a new value to the selection.
  - Right-click a note to split it at the pointer, or press I to split selected notes at
    the playhead. Press N to join compatible selected notes in the same clip.
  - Middle-button drag pans in time and pitch. The Piano Roll grid offers dotted divisions.
  - **Reset velocity**: double-click a velocity stem, or right-click it → **Reset velocity**, to put
    the note — or the whole selection, when the note is selected — back to the default velocity
    (0.8); one undo step. Notes already at the default and a reference clip's notes are left alone.
  - Notes replace the same-pitch notes they land on instead of stacking: moved, stretched,
    drawn or pasted notes cut or remove what they cover once the selection is let go
    (click elsewhere, Esc, another clip, save); until then the part that will go is drawn
    faint with a dashed edge. ⌘D duplicates notes over whatever they land on, like clips
    in the arrangement.
  - ⌘C / ⌘V pastes the copy selected, on top of the copied notes, ready to move off with
    the arrows or the mouse.
  - Press Q in the Piano Roll to snap selected note starts to the Quantize resolution,
    even when pointer snapping is off.
  - Keyboard: ←/→ move by the grid, ↑/↓ by a semitone (⇧ an octave), ⇧←/⇧→ shorten or
    lengthen by the grid, ⌥↑/⌥↓ change velocity by 10 (⌥⇧ by 1).
  - ⇧ + wheel over a note changes the velocity of the selection (or of that note when it
    isn't selected), one step per notch; elsewhere ⇧ + wheel scrolls. Direction and speed
    (off, 0.25× … 2×) are in **Preferences → Shortcuts**. A run of notches is one undo step.
  - **Scale display**: with the scale on, in-scale rows are lighter, the root's rows the
    brightest, the keys name only scale notes and an out-of-scale note is hatched.
    **Remove out of scale** (Scale section) deletes every note outside the scale in one undo
    step.
  - **Fold** (⌥⇧F) hides the rows you don't use. On a melodic track it keeps the scale's
    notes, or the pitches in use when no scale is set. On a Drum Rack it keeps one row per pad,
    named after it. A pitch that holds a note always keeps its row, and ↑/↓ and drags move
    between the visible rows. Saved per track.
  - Ctrl+wheel (⌘+wheel on macOS) zooms time around the pointer. Horizontal panning can bring either clip boundary to the center of the editor. Space outside the clip is shaded, with a line at each boundary.
  - **Vertical zoom**: rows from 6 to 36 px (all 88 keys fit at the smallest) with
    ⌘⌥ + wheel (Ctrl + Alt on Windows / Linux), a drag on the keys (down taller, up
    shorter) or ⌥ + pinch on a trackpad, keeping the pitch under the pointer in place.
    **Fit to notes** (⇧F, the **Fit** button in the clip editor header, or the command
    palette) sizes and scrolls the rows so every note of the clip is in view.
  - Scroll and both zooms are remembered per clip; a new clip opens at the default row
    height, centred on its own notes.
  - A MIDI clip trimmed in the arrangement mutes note tails at its boundary.
  - Live edits (moving a note, changing its length) reach the engine immediately, and a
    whole drag is a single undo step.
  - **Ghost notes**: selected Arrangement MIDI clips appear as read-only, track-colored
    references in the docked and detached piano roll. Use the eye beside a track in the
    clip strip to hide or show its ghost notes and velocity markers.
  - **Several clips at once**: double-click one of two or more selected MIDI clips, or
    choose **Edit selected clips together** from the context menu or command palette to
    open them together on the arrangement's bars. Selecting, moving,
    transposing, quantizing, deleting and clip tools work across clips, one undo for the
    whole edit; a note moved past the seam into the next open clip of its track moves into
    that clip. A **clip strip** under the ruler shows the open clips: click one to make it
    the active clip (header, inspector and envelopes follow it; new notes go into it), or
    click its lock to keep it as a dimmed, read-only reference. ⌘D copies that run past a clip's end continue
    into the next open clip; past the last one they are left out.
  - **Track mode**: the **Clip | Track** switch at the top of the inspector (also *Toggle
    clip editor track mode* in the command palette) opens every MIDI clip of the track on the
    arrangement's bars from bar 1, each clip marked in the clip strip, with the same editing
    as several clips at once. Selecting a clip of the track makes it active and scrolls to it;
    a clip on another track opens that track; new clips on the track join. The mode is
    remembered.

## Sidechain routing
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L2249-L2251
sidechain compressor sidechains サイドチェイン サイドチェーン

- **Sidechain**: `list_sidechain_sources` (tracks with their pads / chains / voices and the free
  routes), `set_device_sidechain` / `get_device_sidechain` with a `sourcePart`, and Nota
  Flux's React with `set_instrument_sidechain` / `get_instrument_sidechain`.

## AI audio models
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L2262-L2264
ai models speech stem analysis モデル 音声解析 ステム

- **AI models**: `list_ai_models` (installed or not), `separate_stems` (a clip → a group of
  Drums / Bass / Other / Vocals tracks), `convert_audio_to_midi` (melody or harmony with
  basic-pitch → a new MIDI track). Installing models stays with the user.

## Sample library search
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L2267-L2268
sample library browser search サンプル ライブラリ 検索

- **Sample library**: `search_samples` (kind, BPM range, key, words in the path),
  `get_sample_info`, `find_similar_samples`, `get_project_key` / `set_project_key`.

## AI script drafts
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L2331-L2336
ai draft javascript script ai スクリプト 下書き

- **AI drafts**: the AI can list and read your tools and propose a new version
  (`list_user_tools`, `read_user_tool`, `draft_user_tool`); a draft never runs until you
  **Allow** it, and your allowed version keeps working meanwhile; the editor shows the draft
  as a diff (added and removed lines marked). The Assistant knows which
  script is open ("fix this", "add a parameter"); `read_user_tool` without an id reads it, and
  a draft for it shows in the editor at once.

## Script approval
https://github.com/geekjapan/nota/blob/ea4778c2d0b1048340542d955fdaec28642636e7/FEATURES.md#L2352-L2355
javascript approval trust allow confirm スクリプト 承認 信頼

- **Trust**: scripts are saved in the library or embedded in the project (format v38). A
  project's script from outside this Nota opens off until you allow it; changing a script
  outside Nota turns it off again. **Review** lists them, each with its text or its changes
  since you last allowed it here: Allow one, Allow all or Keep off.
