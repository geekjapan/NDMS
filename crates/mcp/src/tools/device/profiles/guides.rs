// SPDX-License-Identifier: AGPL-3.0-only
// Guides and value lists of the audio device profiles, from Nota ea4778c2 (DeviceTools.cs).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::units::Spec;

pub(super) const COMPRESSOR: &str = "\
    Read what a Nota Compressor (built-in effect kind 1) is doing right now: the gain reduction \
    (dB, positive = reduced), input / output peak and 300 ms RMS levels (dBFS), the detector \
    key's peak level (after the key filters and SC Gain — compare it with the threshold), \
    whether an external sidechain key is driving it, the effective attack / release in ms \
    (after the Character voicing and auto-release), the look-ahead latency, how many times the \
    reduction kicked in (rose through 1 dB) and the deepest reduction over the last 2 s, and \
    the one-line summary. Levels are only live while audio plays through the track.";

pub(super) const UTILITY: &str = "\
    Read what a Nota Utility (built-in effect kind 4 — routing, stereo field and levels) is \
    measuring right now: the input and output level in the Meter's unit (LUFS-S / Peak / RMS) \
    and their delta, short-term loudness (LUFS, 3 s), sample peak (dBFS, 1 s hold) and RMS \
    (dBFS, 300 ms) of both, the output true peak (dBTP, 3 s hold), the output correlation \
    (−1..+1), its width (side against mid, %; 100 = uncorrelated), the configured width above \
    the mono cutoff, the L/R energy balance (dB, + = left louder), the auto-match gain, the \
    true-peak limiter's reduction, the mono cutoff (0 = off) and eight bands of the output's \
    stereo field over the last second (pan −1 L … +1 R, width share 0 mono … 0.71 uncorrelated \
    … 1 anti-phase, correlation, level dB, and the width the settings give that band in %). \
    Levels move only while audio plays through the track (−120 = silence). Use get_device_state \
    text [2] for what each parameter value means, run_device_action id 0 to gain match.";

pub(super) const VALVE: &str = "\
    Read what a Nota Valve (built-in effect kind 6, the guitar amp) is doing right now: the \
    model (Clean / Boost / Blues / Rock / Lead / Heavy / Bass), the input / output peaks, the \
    preamp's THD at the input's level (or −6 dBFS when silent) with the 2nd…7th harmonics in dB \
    relative to the fundamental, the estimated aliasing of a 2.5 kHz tone at the current \
    oversampling, the effective drive, whether the gate is open and its threshold, the \
    auto-comp gain, the middle's frequency, how much the mic placement costs at 4 kHz against \
    on-axis, the mic distance, and the tone stack's and the cabinet's magnitude responses (dB \
    at 60, 120, 250, 500, 1k, 2k, 4k, 8k Hz — the cabinet including the low / high cuts). Peaks \
    and the gate move only while audio plays through the track. Use get_device_state text [2] \
    for what each parameter value means.";

pub(super) const AUTO_FILTER: &str = "\
    Read what a Nota Auto Filter (built-in effect kind 7) is doing right now: the modulated \
    cutoff in Hz (left and right — they differ with LFO Stereo) with its note and cents, the \
    base cutoff the modulation moves from, the live resonance (0..1), the envelope follower \
    level in dBFS and whether Hold has it frozen, the LFO value (−1..1) and phase, the input / \
    output peaks, the onsets counted (input rising through −24 dBFS — what LFO Retrig restarts \
    on) in total and over the last 2 s, the cutoff's range over the last 2 s, and the one-line \
    summary. Values move only while audio plays through the track. Use get_device_state text \
    [2] for what each parameter value means.";

pub(super) const VINTAGE: &str = "\
    Read what a Nota Vintage (built-in effect kind 8) is doing right now: the character (Vinyl \
    / Cassette / Reel / VHS / Tube / Analog), the input / output peaks, the THD of its \
    saturation at the input's level (or −6 dBFS when silent) with the 2nd…7th harmonics in dB \
    relative to the fundamental, the curve's asymmetry (0..1 — even harmonics), the wow and \
    flutter depth in ± cents with their rates, the pitch drift's range over the last ~4 s, the \
    band-limit corner (0 = open), the hiss level in dBFS, the auto-comp gain and the tape delay \
    the wow adds. Peaks and the pitch history move only while audio plays through the track. \
    Use get_device_state text [2] for what each parameter value means.";

pub(super) const ORBIT: &str = "\
    Read what a Nota Orbit (built-in effect kind 9 — auto-pan / tremolo) is doing right now: \
    the waveform, whether the rate is free (Hz) or synced (the division), the LFO rate and \
    period, shape (glide on S&H), the phase between the channels (degrees) and the mode it \
    makes (tremolo near 0°, auto-pan near 180°, offset pan between), amount, mix and the floor \
    the gain dips to (dB); live — each channel's gain now (dB), the stereo position (−1 left … \
    +1 right) and the swing it covers over two cycles, the LFO's place in its two-cycle window \
    (0..2), whether it is locked to the song position (Sync + transport playing), tempo and \
    beats per bar, input and L / R output peaks (dBFS, −120 = silence). The gains and levels \
    move only while audio runs through the track. Params: 0 Rate, 1 Amount, 2 Waveform, 3 \
    Shape, 4 Phase, 5 Mix, 6 Sync, 7 Division — get_device_state text [2] explains each value; \
    run_device_action id 0 restarts the LFO, 1 resets the meters.";

pub(super) const AUTO_SHIFT: &str = "\
    Read what a Nota Auto Shift (built-in effect kind 10 — vocal pitch correction) is doing \
    right now: the key source (Auto / Manual / MIDI), whether the input is voiced or a \
    sibilant, the detected pitch (fractional MIDI, note name, cents, Hz, clarity 0..1), the \
    target note, the correction being applied (cents) and the pitch ratio incl. Shift / Fine, \
    the input level, the active scale and its notes (absolute), the share of what was sung that \
    lies in it, the sung pitch-class histogram (C..B, max 1, the last ~16 bars) with the \
    seconds it holds, the best and runner-up key (Krumhansl profile match 0..1), whether Learn \
    is running, the MIDI source track and the note it holds (Key Source MIDI), the latency, and \
    the last ~2 s of pitch in 16 steps (ms before now, detected, output and MIDI-target MIDI \
    note numbers; 0 = none). Pitch moves only while audio plays through the track. Use \
    get_device_state text [2] for what each parameter value means, run_device_action id 1 to \
    Learn the key, set_device_sidechain to pick the MIDI source.";

pub(super) const BEAT_REPEAT: &str = "\
    Read what a Nota Beat Repeat (built-in effect kind 11 — tempo-synced repeater / stutter) is \
    doing right now: the mode (Mix / Insert / Gate), its state (idle / capturing / repeating), \
    which pass of the burst it is on (1 = the capture, 2.. = repeats) out of how many (0 = held \
    by Repeat until released), the interval and the slice (beats, slice also in ms; the slice \
    includes Variation's random step), the current repeat's gain, pitch (semitones) and filter \
    (Hz, octaves), the input, repeat and output levels (dBFS, −120 = silence), tempo, bar and \
    beat, the interval phase (0..1), bursts and skipped intervals since the last reset, and the \
    timeline — the last two intervals in 32 steps (beat, input peak dB, dry / capture / repeat, \
    repeat gain). Levels and the timeline move only while the transport plays through the \
    track. Use get_device_state text id 2 for what each parameter value means, \
    run_device_action id 0 to reset, 1 to fire a repeat now; set the Repeat param to 1 to hold \
    one.";

pub(super) const CRUSH: &str = "\
    Read what a Nota Crush (built-in effect kind 12 — bit crusher) is doing right now: the mode \
    (Digital / Analog / Fold), the bit depth with its level count and the theoretical \
    quantisation noise, the reduced sample rate with the samples each value is held and its \
    Nyquist, drive, wet, the post filter, anti-alias / auto gain / DC filter; the meters — \
    input and output peak and RMS (dBFS), the output crest factor, the peak holds since the \
    reset; what the crush does to the sound, from an FFT of the driven input against the \
    crushed output — THD+N (the content it added, % of the level-matched input), the images \
    above the reduced Nyquist (dB against the whole output, −120 = none), the driven peak \
    (linear) and how many times Fold folds it, the auto-gain correction; plus the spectrum in \
    20 log bands (input level-matched to the output, dB). Levels read −120 while silent; the \
    meters move only while audio runs through the track. run_device_action id 0 resets the \
    meters; get_device_state text [2] explains each parameter value.";

pub(super) const DYNAMIC_EQ: &str = "\
    Read what a Nota Dynamic EQ-8 (built-in effect kind 13 — eight-band EQ where each band can \
    react to level) is doing right now: the Dynamic master switch, the soloed band (0 = none), \
    output, the key track routed (−1 none) and whether its signal arrives, in / out peaks, \
    phase mode, lookahead PDC; per band: on, type, frequency, static gain, Q, mode (Static / \
    Duck — acts above the threshold / Lift — acts below it), threshold, signed range (negative \
    cuts, positive boosts), attack / release, key (Self / Ext), auto-threshold, knee, slope, \
    label/note, whether it is dynamic now, its detector level (dBFS), the gain it adds now (dB) \
    and the band's static response at its own frequency; plus the output spectrum in 24 log \
    bands (dB). Levels read −120 while silent; they move only while audio runs through the \
    track. get_device_state text [2] explains the parameter layout.";
pub(super) const DYNAMIC_EQ_SET: &str = "\
    Set the global controls of a Nota Dynamic EQ-8 (built-in effect kind 13): dynamics master \
    switch, soloBand (0=off, 1..8), outputDb (±18), phaseMode (\"Zero\" | \"Natural\"), \
    lookahead (3 ms PDC), analyzer (\"Pre\" | \"Post\" | \"Off\"), analyzerRangeDb (60/90/120), \
    analyzerPeak, analyzerSpeed (\"Slow\" | \"Medium\" | \"Fast\"), analyzerTiltDb \
    (0/1.5/3/4.5/6), analyzerFreeze, collision, pianoRuler, labels.";
pub(super) const DYNAMIC_EQ_SET_VALUES: &[Spec] = &[
    ("dynamics", "boolean", None),
    ("soloBand", "integer", Some("0 = off, 1..8 = solo band")),
    ("outputDb", "number", Some("−18..+18 dB")),
    ("phaseMode", "string", None),
    ("lookahead", "boolean", None),
    ("analyzer", "string", None),
    ("analyzerRangeDb", "integer", Some("60, 90 or 120")),
    ("analyzerPeak", "boolean", None),
    ("analyzerSpeed", "string", None),
    ("analyzerTiltDb", "number", None),
    ("analyzerFreeze", "boolean", None),
    ("collision", "boolean", None),
    ("pianoRuler", "boolean", None),
    ("labels", "boolean", None),
];
pub(super) const DYNAMIC_EQ_PART: &str = "\
    Edit one band of a Nota Dynamic EQ-8 (built-in effect kind 13) in one call — only the \
    fields you pass change. type: \"Low cut\" | \"Low shelf\" | \"Bell\" | \"Notch\" | \"High \
    shelf\" | \"High cut\" | \"Band pass\" | \"Tilt shelf\" | \"Flat tilt\" | \"All pass\". \
    mode: \"Static\" | \"Duck\" (acts as the band's level rises above the threshold) | \"Lift\" \
    (acts as it falls below it). rangeDb is signed: negative cuts, positive boosts; kneeDb \
    0..18; slope 6..96 (or brickwall true). key: \"Self\" or \"Ext\" (route track with \
    set_device_sidechain). label/note attach text to the band. Returns the band as read back.";
pub(super) const DYNAMIC_EQ_PART_VALUES: &[Spec] = &[
    ("on", "boolean", None),
    ("type", "string", None),
    ("freqHz", "number", Some("20..20000 Hz")),
    ("gainDb", "number", Some("−30..+30 dB")),
    ("q", "number", Some("0.025..40")),
    ("mode", "string", None),
    ("thresholdDb", "number", Some("−60..+6 dBFS")),
    ("rangeDb", "number", Some("−30..+30 dB")),
    ("attackMs", "number", Some("0.1..300 ms")),
    ("releaseMs", "number", Some("5..2000 ms")),
    ("key", "string", None),
    ("slope", "integer", Some("6, 12, 18, 24, 36, 48, 72 or 96")),
    ("channel", "string", None),
    ("autoThresh", "boolean", None),
    ("kneeDb", "number", Some("0..18 dB")),
    ("brickwall", "boolean", None),
    ("label", "string", Some("Band label ≤ 24 chars")),
    ("note", "string", Some("Band note ≤ 2000 chars")),
];

pub(super) const CEILING: &str = "\
    Read what a Nota Ceiling (built-in effect kind 14 — look-ahead brick-wall limiter with a \
    loudness meter) is doing right now: the character, the ceiling (dBTP when TruePeakMode), \
    Delta (playing what it removes), the gain reduction now, its mean (while there is signal) \
    and deepest over the last 4 s and since the peak reset, the input / output peaks now and \
    held since the reset, the output true-peak hold, the share of the last 4 s the input was \
    over the ceiling (0..1), the release in use and its range, transients that reached the clip \
    stage, LUFS momentary / short-term / integrated, the target and the distance to it (LU, + = \
    louder), loudness range (LRA, LU), PLR (true-peak hold − integrated), seconds measured, \
    latency; plus the level window (the last 4 s in 16 steps: input, output, reduction, \
    clipped) and the loudness window (the last 60 s in 20 steps). Levels are dBFS / LUFS, −120 \
    = silence or not measured yet. The meters move only while audio runs through the track. Use \
    run_device_action id 0 to reset the peaks, 1 the loudness; get_device_state text [2] for \
    what each parameter value means.";

pub(super) const FORGE: &str = "\
    Read a Nota Forge (built-in effect kind 17 — multi-stage saturator): the routing (Serial \
    1→2→3 / Parallel averaged / Mid/Side — stage 1 the Mid, 2 the Side, 3 the recombined M+S / \
    Multiband — stage 1 < 180 Hz, 2 the mids, 3 > 2.4 kHz), Amount (dB into the stages), wet, \
    output; each stage — on, type (Tube / Diode / Tape / Fuzz / Digital / Fold), its role, \
    drive %, out dB, feedback %, bias %, tone dB, width % and the THD and harmonics 2..9 (dB \
    against the fundamental) of a −6 dB sine through it alone; the same for the whole device \
    (Flavor: clean / odd-heavy / even-heavy / mixed) with its transfer curve (output at 17 \
    inputs from −1 to +1); the modulation (LFO → drive with its rate, env → tone) and its live \
    values; the master Tone / Bias / Width offsets older projects carry; oversampling with the \
    aliasing warning (Digital / Fold without it); in / out peak and RMS (dBFS, −120 while \
    silent), latency and CPU. set_device_params / set_device_params part 'stage' change it in \
    units; get_device_state text [2] explains each parameter value.";
pub(super) const FORGE_SET: &str = "\
    Play a Nota Forge's globals (built-in effect kind 17) in units — only the fields you pass \
    change; each change is recorded like a hand edit (so it lands in automation while \
    recording). routing \"Serial\" | \"Parallel\" | \"MidSide\" | \"Multiband\"; amountDb 0..30 \
    into the stages; wetPercent 0..100; outputDb ±24; lfoDrivePercent 0..100 (the LFO sweeps \
    every stage's drive by up to ±30 %); envTonePercent 0..100 (loud parts push the tone \
    brighter); lfoSync with lfoDivision \"2/1\" \"1/1\" \"1/2\" \"1/4\" \"1/8\" \"1/16\" \
    \"1/32\" \"1/64\", or lfoHz 0.05..20 (sets free run); oversampling 1, 2, 4 or 8; \
    masterTonePercent / masterBiasPercent ±100 and masterWidthPercent 0..200 are the master \
    offsets (0 / 0 / 100 = neutral; the per-stage ones are in set_device_params part 'stage'). \
    Returns the device as read back.";
pub(super) const FORGE_SET_VALUES: &[Spec] = &[
    ("routing", "string", None),
    ("amountDb", "number", None),
    ("wetPercent", "number", None),
    ("outputDb", "number", None),
    ("lfoDrivePercent", "number", None),
    ("envTonePercent", "number", None),
    ("lfoSync", "boolean", None),
    ("lfoDivision", "string", None),
    ("lfoHz", "number", None),
    ("oversampling", "integer", None),
    ("masterTonePercent", "number", None),
    ("masterBiasPercent", "number", None),
    ("masterWidthPercent", "number", None),
];
pub(super) const FORGE_PART: &str = "\
    Edit one Nota Forge stage (built-in effect kind 17) in units — only the fields you pass \
    change; each change is recorded like a hand edit. stage 1..3; on; type \"Tube\" | \"Diode\" \
    | \"Tape\" | \"Fuzz\" | \"Digital\" | \"Fold\"; drivePercent 0..100 (gain 1 … ×21, level \
    made up); outDb ±12; feedbackPercent 0..100 (0..85 % of the output back in); biasPercent \
    ±100 (asymmetry → even harmonics); toneDb ±12 (a tilt after the stage around 800 Hz); \
    widthPercent 0..200 (the stage's stereo image; in Mid/Side stage 2's width scales the \
    side). Returns the device as read back.";
pub(super) const FORGE_PART_VALUES: &[Spec] = &[
    ("on", "boolean", None),
    ("type", "string", None),
    ("drivePercent", "number", None),
    ("outDb", "number", None),
    ("feedbackPercent", "number", None),
    ("biasPercent", "number", None),
    ("toneDb", "number", None),
    ("widthPercent", "number", None),
];

pub(super) const LEVEL: &str = "\
    Read a Nota Level (built-in effect kind 18 — loudness leveler): the mode (Auto rides the \
    gain to the target over the glide; Manual holds ManualGainDb), its state (waiting for \
    signal / silent, holding / on target within ±1 LU / tracking / manual / held at ±max gain), \
    the target (LUFS, or the reference track's loudness when one is routed as its sidechain), \
    the scale the correction reads (Momentary 400 ms / ShortTerm 3 s / Integrated 12 s with \
    BS.1770 gating), Response, Window and the glide it gives, Max Gain, Trim, True-peak safe \
    with its ceiling, and the live numbers: input and output loudness on the scale plus \
    momentary and short-term, the distance to the target, the correction, the gain applied \
    (correction + trim − limiter), the limiter's reduction, true peak, correlation, what holds \
    the gain (max gain, max cut, true-peak), look-ahead latency. LUFS read −120 until measured; \
    they move only while audio plays through the track.";
pub(super) const LEVEL_SET: &str = "\
    Play a Nota Level (built-in effect kind 18) in units — only the fields you pass change; \
    each change is recorded like a hand edit (so it lands in automation while recording). mode \
    \"Auto\" | \"Manual\" (switching to Manual keeps the gain Auto was riding); targetLufs \
    −36..0 (−14 streaming, −16 podcast, −23 EBU R128, −24 ATSC); scale \"Momentary\" | \
    \"ShortTerm\" | \"Integrated\"; response \"Fast\" | \"Slow\" (Fast glides over a quarter of \
    Window with a 5 ms look-ahead, Slow over all of it with 20 ms); windowSeconds 0.4..10; \
    maxGainDb 0..24; trimDb ±12; manualGainDb ±24 (limited to ±max gain; implies nothing about \
    mode); truePeakSafe; ceilingDbtp −6..0; referenceTrackId — a track whose loudness becomes \
    the target (−1 = none, the fixed target). Returns the device as read back.";
pub(super) const LEVEL_SET_VALUES: &[Spec] = &[
    ("mode", "string", None),
    ("targetLufs", "number", None),
    ("scale", "string", None),
    ("response", "string", None),
    ("windowSeconds", "number", None),
    ("maxGainDb", "number", None),
    ("trimDb", "number", None),
    ("manualGainDb", "number", None),
    ("truePeakSafe", "boolean", None),
    ("ceilingDbtp", "number", None),
    ("referenceTrackId", "integer", None),
];

pub(super) const SHUTTER: &str = "\
    Read what a Nota Shutter (built-in effect kind 19 — noise gate / ducker) is doing right \
    now: Gate or Duck, its state (closed / attack / open / hold / release), the gain it applies \
    (0..1) and the reduction now and at its deepest since the last reset (dB, positive), the \
    input, output, detector (filtered key) and key levels (dBFS, −120 = silence), whether an \
    external sidechain drives it and the source track, the threshold, the level it closes at \
    (threshold − return) and the floor (−120 = −∞), the share of the window it was open \
    (ducking, for Duck), the openings in the last bar and since the reset, the look-ahead \
    latency, and the window's history in 16 steps (ms before now, input peak dB, lowest gain). \
    Levels move only while audio plays through the track. Use get_device_state text [2] for \
    what each parameter value means, set_device_sidechain to route a key (External Key must be \
    on, its default), run_device_action id 0 to reset the meters. Pattern (the rhythmic gate): \
    Off / Volume / Map, the step playing now (1-based) of how many, the phase through the \
    pattern 0..1 and its value now (the gain it applies in Volume, Pattern Out in Map). Its \
    steps are the params Step 1..Step 32; Pattern Target 0 / 0.5 / 1 = Off / Volume / Map.";

pub(super) const LENS: &str = "\
    Read what a Nota Lens (built-in effect kind 22) is measuring on a track right now: a \
    summary line (loudest spectral peak, RMS, crest factor, momentary LUFS, L/R correlation), \
    the scope measurements (trigger state, window, period and frequency, Vpp, Vrms), the A/B \
    cursor measurements, the 31 third-octave band levels in dB, and the strongest spectral \
    peaks with their note names. The reading reflects the Lens's own parameters — FFT size, \
    window, averaging, tilt, source (L+R / L / R, or Mid/Side) and Freeze — so set those with \
    set_device_params raw first. Add a Lens with add_device (kind 22) on the track you want to \
    measure; the analyzer passes audio through untouched.";

pub(super) const FLANGER: &str = "\
    Read what a Nota Flanger (built-in effect kind 23 — a comb filter on a short LFO-swept \
    delay) is doing: the LFO waveform, free rate (Hz) or Sync division, the period, Stereo (the \
    right LFO's offset, 0..180°), Delay (the centre of the sweep, ms), Depth, Feedback \
    (−95..+95 %) and the mode it makes (positive = jet, negative = hollow, resonant past 85 %, \
    through near 0), Mix; the sweep's delay range (ms), live τ per channel, the first notch now \
    and the range it sweeps (Hz), the notch depth and the comb's peak level (dB), the LFO's \
    place in its two-cycle window, whether it is locked to the song (Sync + playing), tempo and \
    input / L / R output peaks (dBFS, −120 = silence). Live values move only while audio runs \
    through the track. Params: 0 Rate, 1 Delay, 2 Depth, 3 Feedback, 4 Mix, 5 Waveform, 6 Sync, \
    7 Division, 8 Stereo — set them in units with set_device_params; run_device_action id 0 \
    restarts the LFO, 1 clears the delay line, 2 resets the meters.";
pub(super) const FLANGER_SET: &str = "\
    Play a Nota Flanger (built-in effect kind 23) in units — only the fields you pass change; \
    each change is recorded like a hand edit (so it lands in automation while recording). \
    waveform \"Sine\" | \"Triangle\" | \"Saw\"; rateHz 0.02..8 (sets free run); division \
    \"2/1\" \"1/1\" \"1/2\" \"1/4D\" \"1/4\" \"1/4T\" \"1/8\" \"1/8T\" \"1/16\" (sets Sync); \
    sync true / false; stereoDeg 0..180 (0 = both channels sweep together, 180 = opposite); \
    delayMs 0.1..8 (the centre of the sweep — shorter = higher notches); depthPercent 0..100; \
    feedbackPercent −95..+95 (positive = jet, negative = hollow, past ±85 the comb rings); \
    mixPercent 0..100 (50 = the deepest notches, 100 = wet only, a vibrato). Returns the device \
    as read back.";
pub(super) const FLANGER_SET_VALUES: &[Spec] = &[
    ("waveform", "string", None),
    ("rateHz", "number", None),
    ("division", "string", None),
    ("sync", "boolean", None),
    ("stereoDeg", "number", None),
    ("delayMs", "number", None),
    ("depthPercent", "number", None),
    ("feedbackPercent", "number", None),
    ("mixPercent", "number", None),
];

pub(super) const PHASER: &str = "\
    Read what a Nota Phaser (built-in effect kind 24 — a chain of 2 / 4 / 6 / 8 / 12 all-pass \
    stages an LFO sweeps; notches = stages / 2, one fewer with negative feedback) is doing: the \
    stages and notches, the LFO waveform, free rate (Hz) or Sync division, the period, Stereo \
    (the right LFO's offset, 0..180°), Center (the middle of the sweep, Hz), Depth (± octaves), \
    Feedback (−95..+95 %) and the mode it makes (positive, negative, resonant past 85 %, clean \
    near 0), Mix; the corner's sweep range and live fc per channel (Hz), the first notch now \
    and the range it sweeps, the notch depth and the peak level (dB), the LFO's place in its \
    two-cycle window, whether it is locked to the song (Sync + playing), tempo and input / L / \
    R output peaks (dBFS, −120 = silence). Live values move only while audio runs through the \
    track. Params: 0 Rate, 1 Center, 2 Depth, 3 Feedback, 4 Mix, 5 Waveform, 6 Sync, 7 \
    Division, 8 Stereo, 9 Stages — set them in units with set_device_params; run_device_action \
    id 0 restarts the LFO, 1 clears the stages, 2 resets the meters.";
pub(super) const PHASER_SET: &str = "\
    Play a Nota Phaser (built-in effect kind 24) in units — only the fields you pass change; \
    each change is recorded like a hand edit (so it lands in automation while recording). \
    stages 2 | 4 | 6 | 8 | 12 (notches = stages / 2); waveform \"Sine\" | \"Triangle\" | \
    \"Saw\"; rateHz 0.02..8 (sets free run); division \"4/1\" \"2/1\" \"1/1\" \"1/2\" \"1/4D\" \
    \"1/4\" \"1/4T\" \"1/8\" \"1/16\" (sets Sync); sync true / false; stereoDeg 0..180 (0 = \
    both channels sweep together, 180 = opposite); centerHz 50..5000 (the middle of the sweep); \
    depthOctaves 0..3 (± around Center); feedbackPercent −95..+95 (positive sharpens the peaks, \
    negative moves and widens the notches, past ±85 it whistles); mixPercent 0..100 (50 = the \
    deepest notches). Returns the device as read back.";
pub(super) const PHASER_SET_VALUES: &[Spec] = &[
    ("stages", "integer", None),
    ("waveform", "string", None),
    ("rateHz", "number", None),
    ("division", "string", None),
    ("sync", "boolean", None),
    ("stereoDeg", "number", None),
    ("centerHz", "number", None),
    ("depthOctaves", "number", None),
    ("feedbackPercent", "number", None),
    ("mixPercent", "number", None),
];

pub(super) const CHORUS: &str = "\
    Read what a Nota Chorus (built-in effect kind 25 — modulated delay voices: Classic = 2 \
    voices L / R on 8 ± 5 ms, Ensemble = 3 voices 120° apart on 12 ± 6 ms, Vibrato = the L / R \
    pair on 3 ± 2.5 ms, wet only) is doing: the mode and voice count, the sine LFO's free rate \
    (Hz) or Sync division and period, Offset (the right voice's LFO behind the left, 0..180°; \
    fixed in Ensemble), the wet HPF (Hz, 0 = off), Amount (share of the mode's swing), Feedback \
    (−90..+90 %), Width (0..200 %), Warmth, Mix (Vibrato: always 100), the state (2 voices, 3 \
    voices, wet only, resonant past ±60 % feedback, bypass); the delay range each voice sweeps, \
    the largest detune (± cents), each voice's delay and detune now, the LFO's place in its \
    two-cycle window, whether it is locked to the song (Sync + playing), tempo and input / L / \
    R output peaks (dBFS, −120 = silence). Live values move only while audio runs through the \
    track. Params: 0 Rate, 1 Mode, 2 Sync, 3 Division, 4 Offset, 5 HPF, 6 Amount, 7 Feedback, 8 \
    Width, 9 Warmth, 10 Mix — set them in units with set_device_params; run_device_action id 0 \
    restarts the LFO, 1 clears the delay lines, 2 resets the meters.";
pub(super) const CHORUS_SET: &str = "\
    Play a Nota Chorus (built-in effect kind 25) in units — only the fields you pass change; \
    each change is recorded like a hand edit (so it lands in automation while recording). mode \
    \"Classic\" | \"Ensemble\" | \"Vibrato\" (Vibrato is wet only); rateHz 0.02..8 (sets free \
    run); division \"4/1\" \"2/1\" \"1/1\" \"1/2\" \"1/4\" \"1/4T\" \"1/8\" \"1/8T\" \"1/16\" \
    (sets Sync); sync true / false; offsetDeg 0..180 (Classic / Vibrato: 0 = both voices move \
    together, 180 = opposite); hpfHz 0 = off or 20..2000 (keeps the lows out of the wet); \
    amountPercent 0..100 (how far the delay swings); feedbackPercent −90..+90 (past ±60 it \
    rings metallic); widthPercent 0..200 (0 = mono, 100 = as is, 200 = side +6 dB); \
    warmthPercent 0..100 (a dark, saturated bucket-brigade line); mixPercent 0..100 (50 = dry \
    and wet equal). Returns the device as read back.";
pub(super) const CHORUS_SET_VALUES: &[Spec] = &[
    ("mode", "string", None),
    ("rateHz", "number", None),
    ("division", "string", None),
    ("sync", "boolean", None),
    ("offsetDeg", "number", None),
    ("hpfHz", "number", None),
    ("amountPercent", "number", None),
    ("feedbackPercent", "number", None),
    ("widthPercent", "number", None),
    ("warmthPercent", "number", None),
    ("mixPercent", "number", None),
];
