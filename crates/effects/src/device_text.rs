// SPDX-License-Identifier: AGPL-3.0-only
// Device parameter references from Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

pub(crate) fn frequency(hz: f64) -> String {
    if hz >= 1000.0 {
        format!("{:.1} kHz", hz / 1000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

pub(crate) fn scope<const N: usize>(observer: Option<&crate::EffectObserver>) -> Option<[f32; N]> {
    let mut values = [0.0; N];
    (observer?.read_scope(&mut values) == N).then_some(values)
}

pub(crate) fn level(db: f32) -> String {
    if db <= -119.0 {
        "-inf".into()
    } else {
        format!("{db:.1}")
    }
}

pub(crate) fn peak_db(peak: f32) -> f32 {
    20.0 * peak.max(1e-6).log10()
}

pub(crate) const EQ_BAND_TYPES: [&str; 10] = [
    "Low cut",
    "Low shelf",
    "Bell",
    "Notch",
    "High shelf",
    "High cut",
    "Band pass",
    "Tilt shelf",
    "Flat tilt",
    "All pass",
];
pub(crate) const EQ_BAND_CHANNELS: [&str; 5] = ["", " mid", " side", " left", " right"];

pub(crate) fn beat_count(value: f32) -> String {
    let digits = if value.abs() >= 10.0 {
        0
    } else if value.abs() >= 1.0 {
        1
    } else {
        2
    };
    let rounded = format!("{value:.digits$}");
    if digits == 0 {
        rounded
    } else {
        rounded.trim_end_matches('0').trim_end_matches('.').into()
    }
}

pub(crate) fn reference(device: &str, id: i32) -> Option<&'static str> {
    match (device, id) {
        ("amp", 2) => Some(concat!(
            "Model: 0 Clean, 1 Boost, 2 Blues, 3 Rock, 4 Lead, 5 Heavy, 6 Bass. Gain 0..10. Bass / Middle / Treble ",
            "/ Presence 0..10, ",
            "5 = flat (bass +/-12 dB shelf at 110 Hz, middle +/-10 dB peak, treble +/-12 dB shelf at 3 kHz, ",
            "presence +/-8 dB at 4.5 kHz). ",
            "Output 0..10, 5 = 0 dB, +/-12 dB. Mix 0..1. Cab On 0/1. Cabinet: 0 Match (the model's own), 1 1x12 ",
            "Open, 2 2x12 Combo, ",
            "3 4x12 Closed, 4 1x15 Bass. Mic: 0 Dynamic, 1 Condenser, 2 Ribbon. Axis 0..1: 0 on-axis, 1 fully ",
            "off-axis (darker). ",
            "Gate 0..1: 0 off, else threshold -75 + 55*v dBFS. Oversampling: 0 off, 0.333 2x, 0.667 4x, 1 8x. ",
            "The rest are 0..1: Mid Freq 200*10^v Hz (0.512 = 650 Hz). Mic Distance 1*30^v cm (0.473 = 5 cm; closer ",
            "= more ",
            "proximity bass, farther = thinner and darker). Mic Position: 0 cap, 1 edge (darker). Low Cut: 0 off, ",
            "else 20*15^v Hz. ",
            "High Cut: 1 off, else 2000*10^v Hz. Even Only: the preamp adds even harmonics only. Auto Comp: output ",
            "level matched to ",
            "the input. Bright: treble lift before the preamp, strongest at low gain. Deep: low resonance boost. ",
            "Toggles: >= 0.5 = on.",
        )),
        ("auto-filter", 2) => Some(concat!(
            "All params are 0..1. Freq: 30*600^v Hz. Res: Q 0.5+14.5v. Type: 0 LP, 0.333 BP, 0.667 HP, 1 Notch. ",
            "Slope: 0 = 12, 1 = 24 dB/oct. Morph: blend toward the next type. Env Amt: bipolar, 0.5 = 0 (+/-6 oct ",
            "on Freq, ",
            "+/-80 % on Res). Env Attack: 0.1*5000^v ms. Env Release: 2000^v ms. Env Hold: on/off; Env Hold Time: ",
            "400v^2 ms, ",
            ">= 0.995 = infinite. LFO Amt: 0..4 oct on Freq (+/-50 % on Res). LFO Rate: free 0.01*4000^v Hz; with ",
            "LFO Sync on ",
            "round(v*7) picks 2/1,1/1,1/2,1/4,1/8,1/16,1/32,1/64. LFO Wave: 0 Sine, 0.25 Tri, 0.5 Saw, 0.75 Square, ",
            "1 S&H. ",
            "LFO Morph: skew / pulse width. LFO Stereo: right-channel phase 0..180 deg. LFO Offset: start phase ",
            "0..360 deg. ",
            "LFO Retrig: restart on each input onset (-24 dBFS) and at play. Mod Target: 0 Freq, 0.5 Reso, 1 both. ",
            "Mod Smooth: 120v^2 ms slew. Drive: pre-filter saturation. Circuit: 0 Clean, 1 Analog. Gain: 0.5 = 0 ",
            "dB, +/-24 dB. ",
            "Env On / LFO On / toggles: >= 0.5 = on.",
        )),
        ("auto-gain", 2) => Some(concat!(
            "All params are normalized 0..1. Target: -36..0 LUFS (v = (LUFS + 36) / 36: 0.361 = -23, 0.556 = -16, ",
            "0.611 = -14, 0.75 = -9); ignored while a reference track is routed (sidechain) - then the target is ",
            "that ",
            "track's loudness. Scale round(v*2): 0 Momentary (0.4 s), 0.5 Short-term (3 s), 1 Integrated (12 s with ",
            "BS.1770 gating). Auto >= 0.5 rides the gain to the target; below, Manual applies Gain. Trim: -12..+12 ",
            "dB ",
            "after the correction (0.5 = 0). Response: 0 Fast (glide = Window / 4, look-ahead 5 ms), 1 Slow (glide ",
            "= ",
            "Window, look-ahead 20 ms). Window: the glide time 0.4 * 25^v s (0.626 = 3 s, 0.841 = 6 s, 1 = 10 s). ",
            "Max Gain: 0..24 dB (v * 24), limits the correction both ways. Safe >= 0.5: the look-ahead true-peak ",
            "limiter. Ceiling: -6..0 dBTP (v * 6 - 6; 0.833 = -1). Gain: the manual gain -24..+24 dB (0.5 = 0), ",
            "limited to +-Max Gain. The measurement and the gain hold while the input is too quiet to level: more ",
            "than 20 LU ",
            "under its own 12 s level, more than Max Gain + 12 LU under the target, or under -70 LUFS.",
        )),
        ("auto-shift", 2) => Some(concat!(
            "All params 0..1. Key: round(v*11) = C..B. Scale: 0 Chromatic, .25 Major, .5 Minor, .75 Penta Maj, 1 ",
            "Penta Min. ",
            "Custom Scale on: the Note C..Note B toggles (absolute pitch classes) are the scale. Amount 0..100 %. ",
            "Speed 2*150^v ms retune glide (0 = hard tune). Range: 1 + 11v semitones, the largest correction. ",
            "Human: keeps vibrato and drift around the corrected note (0 = flat). Shift: (v-0.5)*24 st. Fine: ",
            "(v-0.5)*200 cents. ",
            "Formant: how much of the formant envelope is preserved while shifting (1 = natural). Formant Shift: ",
            "(v-0.5)*200 %, ",
            "±100 % = one octave. Mix 0..100 %. Key Source: 0 Auto (follows the sung key), 0.5 Manual, 1 MIDI (the ",
            "notes of ",
            "the track routed as the sidechain source are the target). Follow Scale: the card copies a Nota Scale's ",
            "key and scale. ",
            "Det Low / Det High: detection range, MIDI 24 + 72v (C1..C7). Det Sens: voicing sensitivity. Skip ",
            "Sibilants: ",
            "unvoiced noisy frames pass unshifted. MIDI Mode: 0 Note (the last held note), 1 Scale (held notes form ",
            "the scale). ",
            "MIDI Latch: keep the target between notes. MIDI Oct Lock: the note's own octave (off = the octave ",
            "nearest the voice). ",
            "MIDI Glide: 5*160^v ms. MIDI Bend: moves between notes glide when within MIDI Bend Range (6v st); ",
            "wider leaps jump. ",
            "Toggles: >= 0.5 = on.",
        )),
        ("beat-repeat", 2) => Some(concat!(
            "All params 0..1. Interval: round(5v) -> 1/8, 1/4, 1/2 note, 1, 2, 4 bars (0.6 = 1 bar; bars follow the ",
            "time ",
            "signature). Offset: round(16v)/16 of the interval (where it fires). Grid: round(5v) -> 1/4, 1/8, 1/16, ",
            "1/32 ",
            "(0.4 = 1/16; 0.8 / 1.0 = legacy 1/8T / 1/16T), Triplet >= 0.5 makes it triplets. Variation: the grid ",
            "moves ",
            "up to round(6v) doubling / halving steps per trigger. Chance: probability an interval fires. Gate: ",
            "round(16v)/16 of the interval (the burst's length; at least one slice). Pitch: (v-0.5)*24 st on the ",
            "repeats. ",
            "Pitch Decay: 6v st lower per repeat. Volume: (v-0.5)*24 dB on the repeats. Decay: each repeat ",
            "x(1-0.55v). ",
            "Filter On: the repeats go through the filter. Filter Type: 0 LP, 0.5 BP, 1 HP. Filter Freq: 50*360^v ",
            "Hz ",
            "(0.5 = 949 Hz). Filter Width: 0.5+3v octaves (0.5 = 2 oct). Filter Narrow: each repeat narrows the ",
            "band ",
            "x0.75 and moves it with the pitch. Mode: 0 Mix (repeats over the dry), 0.5 Insert (repeats replace the ",
            "dry), 1 Gate (only the burst sounds). Mix: dry/wet. Repeat: >= 0.5 repeats the current slice until ",
            "released. Latch: the card's Repeat button latches. Toggles: >= 0.5 = on.",
        )),
        ("ceiling", 2) => Some(concat!(
            "Params are in their own units (not 0..1). Ceiling: -12..0 dB, the output never passes it (dBTP with ",
            "True Peak). ",
            "Gain: -12..+24 dB into the limiter. Release: 1..1000 ms (times the character: Clean x1, Punch x0.65, ",
            "Glue x2.6). ",
            "AutoRelease: >= 0.5 slows the release as the reduction deepens (x1 at 1 dB .. x5 at 7 dB). Character: ",
            "0 Clean ",
            "(transparent, 0.2 ms attack), 1 Punch (2 ms attack - lets the attack through to the clip), 2 Glue ",
            "(slow, with a ",
            "soft knee under the ceiling). Lookahead: 0..10 ms (the latency). StereoLink: 0..100 % (100 = one gain ",
            "for both ",
            "channels). True Peak: >= 0.5 detects the 4x inter-sample peak. Delta: >= 0.5 plays what the limiter ",
            "removes ",
            "(in - out). SC HP: 20..500 Hz high-pass on the detector (20 = off). Target: -30..-5 LUFS, the loudness ",
            "the ",
            "meters compare against (-14 streaming, -16 podcast, -23 broadcast); it does not change the sound.",
        )),
        ("crush", 2) => Some(concat!(
            "All params are normalized 0..1. Bits: 1 + v*23 bits (0.55 = 13.7 bit, 0.13 = 4 bit, 0.30 = 7.9 bit). ",
            "Rate: the reduced sample rate, exponential 500 Hz (0) .. 0.48 x the sample rate (1); each value is ",
            "held ",
            "sr/rate samples (fractional) (0.35 = ~2 kHz at 44.1 k, 0.6 = ~5.5 kHz, 0.8 = ~11 kHz). Mode: 0 Digital ",
            "(hard truncate), ",
            "0.5 Analog (tanh soft clip, +4 dB), 1 Fold (triangle wavefold - each +6 dB of Drive roughly doubles ",
            "the folds). Dither: 0..1 = 0..+-0.5 LSB ",
            "triangular noise before quantising. Jitter: 0..1 = the hold length wanders up to +-50 %. Noise Floor: ",
            "0..1 ",
            "adds white noise up to -50 dBFS. Post Filter: 1-pole low-pass, exponential 200 Hz (0) .. 20 kHz (1). ",
            "Dry/Wet: 0..1. Anti-Alias: >= 0.5 low-passes the input at the reduced Nyquist (4th order) so less ",
            "folds ",
            "back. Output: -12..+12 dB (0.5 = 0 dB). Drive: -12..+24 dB into the crusher (0.333 = 0 dB). Auto Gain: ",
            ">= 0.5 rides the output back to the input's loudness (300 ms RMS, +-24 dB). DC Filter: >= 0.5 a 10 Hz ",
            "high-pass on the crushed path.",
        )),
        ("dynamic-eq", 2) => Some(concat!(
            "Raw units. Band n (1..8) 0..79: On, Type (0..9), Freq 20..20000, Gain -30..+30, Q 0.025..40, Mode ",
            "(0 Static, 1 Duck, 2 Lift), Thr -60..+6, Rng -30..+30, Atk 0.1..300, Rel 5..2000. 80 Output -18..+18. ",
            "81 Sidechain. 82 Solo 0..8. 83 Dynamics. 84..91 Key. 92 View. 93..100 Slope 0..8. 101..108 Channel ",
            "0..4. 109..116 Auto Thresh. 117..124 Knee 0..18 dB. 125..133 display/analyzer flags. 134 Phase Mode ",
            "(0 Zero, 1 Natural). 135 Lookahead (3 ms PDC). 136 Analyzer Speed (0 Slow, 1 Med, 2 Fast).",
        )),
        ("eq", 2) => Some(concat!(
            "Raw units. Band n (1..8) params \"n <field>\": On (0/1), Type (0 Low cut, 1 Low shelf, 2 Bell, 3 ",
            "Notch, ",
            "4 High shelf, 5 High cut, 6 Band pass, 7 Tilt shelf, 8 Flat tilt, 9 All pass), Freq 20..20000 Hz, Gain ",
            "-30..+30 dB, Q 0.025..40; 40..47 \"n Slope\" (0=12, 1=24, 2=48, 3=6, 4=18, 5=36, 6=72, 7=96, ",
            "8=Brickwall); 48..55 \"n Channel\" (0 Stereo, 1 Mid, 2 Side, 3 Left, 4 Right). 56 Scale 0..200 %. ",
            "57 Output -24..+24 dB. 58 Auto Gain 0/1. 59 Analyzer 0 Pre/1 Post/2 Off. 60 Analyzer Range 60/90/120. ",
            "61 Analyzer Peak 0/1. 62 Labels 0/1. 63 View L/S/XL. 64 Phase Mode 0 Zero/1 Natural/2 Linear. ",
            "65 Linear Quality 0..3. 66..71 display flags. 72 Solo Band 0..8. 73 Adaptive Q 0/1. 74 Character 0/1.",
        )),
        ("eq3", 2) => Some(concat!(
            "All params 0..1. 0 Low, 1 Mid, 2 High: the band gains - with Range = 1 (Isolator, the default) ",
            "dB = -24 + 30 v (0.8 = 0 dB, 0 = -24, 1 = +6); with Range = 0 (Classic) dB = 30 (v - 0.5) (0.5 = 0 dB, ",
            "+-15). 3 Low Kill, 4 Mid Kill, 5 High Kill: >= 0.5 removes the band (5 ms glide). 6 Low Freq: the ",
            "low/mid ",
            "crossover, 50 * 40^v Hz (0.4363 = 250 Hz). 7 High Freq: the mid/high crossover, 500 * 36^v Hz (0.4491 ",
            "= ",
            "2.5 kHz); the low/mid crossover is held below it. 8 Slope: 0 = 24 dB/oct (Linkwitz-Riley 4), 1 = 48 ",
            "dB/oct ",
            "(LR8). 9 Gain: output, (v - 0.5) * 48 dB. 10 Range: the fader law, 0 Classic / 1 Isolator (switching ",
            "it ",
            "does not move the gain params - re-set them to keep the same dB).",
        )),
        ("forge", 2) => Some(concat!(
            "All params are normalized 0..1. Amount: 0..+30 dB into the stages (0.35 = +10.5 dB). Wet: dry/wet. ",
            "Output: -24..+24 dB (0.5 = 0 dB). Routing: 0 Serial (1 -> 2 -> 3), 0.333 Parallel (averaged), 0.667 ",
            "Mid/Side (S1 = Mid, S2 = Side, S3 = the recombined M+S), 1 Multiband (S1 < 180 Hz, S2 mids, S3 > 2.4 ",
            "kHz; ",
            "a stage that is off passes its band clean). Per stage n (1..3): Sn Type round(v*5): 0 Tube, 0.2 Diode, ",
            "0.4 Tape, 0.6 Fuzz, 0.8 Digital, 1 Fold; Sn Drive 0..1 (gain 1 + 20 v^2, auto-makeup); Sn Out -12..+12 ",
            "dB ",
            "(0.5 = 0); Sn FB self-feedback 0..85 %; Sn On >= 0.5; Sn Bias asymmetry -100..+100 % (0.5 = none); Sn ",
            "Tone ",
            "a tilt after the stage, -12..+12 dB (0.5 = flat); Sn Width the stage's stereo image 0..200 % (0.5 = ",
            "100 %; ",
            "in Mid/Side, S2's width scales the side). Master offsets: Bias adds to every stage's bias, Tone is the ",
            "post ",
            "tilt (0.5 = flat) that Env Tone pushes brighter on loud parts, Width the post image 0..200 %. LFO ",
            "Drive: ",
            "LFO -> every stage's drive, up to +-0.3. LFO Rate: free 0.05..20 Hz exponential, or with LFO Sync >= ",
            "0.5 ",
            "a division round(v*7): 2/1, 1/1, 1/2, 1/4, 1/8, 1/16, 1/32, 1/64 (0.43 = 1/4). Oversampling ",
            "round(v*3): ",
            "Off, 2x, 4x, 8x (0 latency, minimum phase).",
        )),
        ("shutter", 2) => Some(concat!(
            "All params 0..1. Threshold: -70 + 70*v dBFS (0.457 = -38 dB). Return: 24*v dB below the threshold, ",
            "where the gate ",
            "closes again (hysteresis). Attack 0.01*10000^v ms (0.175 = 0.05 ms, 0.5 = 1 ms). Hold 0.1*5000^v ms ",
            "(0.588 = 15 ms). ",
            "Release 1*2000^v ms (0.63 = 120 ms). Floor (range): 0 = -inf (mute), else -70 + 70*v dB — the level ",
            "when closed, ",
            "or how deep Duck goes. Lookahead: 0 = 0 ms, 0.5 = 1 ms, 1 = 5 ms (adds latency). Flip: 0 Gate, 1 Duck. ",
            "Det HP 20*100^v Hz (0.301 = 80 Hz). Det LP 200*100^v Hz (0.548 = 2.5 kHz). Listen: hear the filtered ",
            "key. ",
            "Shape: 0 Linear (straight ramps), 0.5 Log (one-pole, the classic), 1 Snap (stays open, then shuts ",
            "hard). ",
            "Retrigger: trigger mode, each hit fires one attack-hold-release. Det Filter: the key band-pass is in. ",
            "Peak Hold: the detector holds peaks (steadier on low notes). External Key: use the routed sidechain ",
            "source. ",
            "Toggles: >= 0.5 = on. Pattern Target: 0 Off, 0.5 Volume (a rhythmic gate replacing the threshold gate, ",
            "or ",
            "riding it when Pattern Gated is on), 1 Map (audio untouched; Pattern Out carries the value as a CV ",
            "source). ",
            "Pattern Rate: 5 steps — Sync 1/4, 1/2, 1 bar, 2 bars, 4 bars (the whole pattern); Free 4, 2, 1, 0.5, ",
            "0.25 Hz. ",
            "Pattern Depth: gain = 1 - depth*(1 - step). Pattern Smooth: ramp into a step, up to half a step. ",
            "Pattern Swing: ",
            "0..75 % (delays every second step by up to 3/8 step). Pattern Steps: 0/0.5/1 = 8/16/32. Pattern ",
            "Levels: ",
            "0/0.5/1 = 4/8/16 (steps snap to them). Pattern Retrig: a MIDI note-on restarts it. Step 1..32: 0..1 ",
            "each.",
        )),
        ("utility", 2) => Some(concat!(
            "Gain -24..24 dB. Balance -1 (left) .. 1 (right). Width 0..400 %, 100 = unchanged. Channel Mode: 0 ",
            "Stereo, 1 Left ",
            "(left on both), 2 Right, 3 Swap. Mono Freq 20..2000 Hz, Mono Below 0/1 (the side below it is removed). ",
            "Mute, ",
            "Invert L, Invert R: 0/1. Width Mode: 0 L/R (the side is scaled by Width, wider gets louder), 1 M/S ",
            "(mid and side ",
            "are traded: below 100 % the side drops, above it the mid drops, 200 % = side only). Mono Slope: 0 = 6, ",
            "1 = 12, ",
            "2 = 24 dB/oct. Auto Match 0/1: the output level rides to the reference. Match To: 0 the input's level, ",
            "1 Target. ",
            "Target -36..0 in the Meter's unit. Meter: 0 LUFS-S (short-term loudness), 1 Peak (sample peak, dBFS), ",
            "2 RMS ",
            "(dBFS). TP Limit 0/1: a true-peak safety limiter at TP Ceiling (-6..0 dBTP). Toggles: >= ",
            "0.5 = on. ",
            "run_device_action id 0 = gain match once (Gain moves so the output matches the reference over the last ",
            "3 s), ",
            "1 = reset the meters.",
        )),
        ("vintage", 2) => Some(concat!(
            "All params are 0..1. Mode: 0 Vinyl, 0.2 Cassette, 0.4 Reel, 0.6 VHS, 0.8 Tube, 1 Analog. Drive: ",
            "saturation amount. ",
            "Tone: tilt, 0.5 = neutral (+/-7 dB at 3.5 kHz). Tone Model: 0 Warm (the era's tilt + head bump), 0.5 ",
            "Flat (the Tone knob ",
            "only), 1 Dark (darker tilt at 2 kHz). Tone Low: shelf at 120 Hz, Tone High: shelf at 6 kHz, both 0.5 = ",
            "0 dB, +/-12 dB. ",
            "Character: 1 = the Mode's voicing (shape, band-limit, bump, hiss/crackle/wow/flutter weights), 0 = ",
            "neutral. ",
            "Wow / Flutter: depth. Wow Rate: free 0.1*40^v Hz (0.462 = 0.55 Hz); with Wow Sync on round(v*5) picks ",
            "4 bars, 2 bars, ",
            "1 bar, 1/2, 1/4, 1/8. Flutter Rate: 2*10^v Hz (0.544 = 7 Hz). Noise: hiss. Hiss HP: 20*100^v Hz. ",
            "Crackle: clicks. ",
            "Wear: age macro (narrows the band, more hiss/crackle, flutter wanders). Wear Follow: hiss + crackle ",
            "follow the input level. ",
            "Stereo Drift: the right channel's wow/flutter a quarter-cycle apart, own crackle. Output Stage: 0 off, ",
            "0.5 Tube, 1 Analog. ",
            "Even Only: the saturation adds even harmonics only. Auto Comp: output level matched to the input. ",
            "Mix: dry/wet. Output: 0.5 = 0 dB, +/-12 dB. Oversampling: 0 off, 0.333 2x, 0.667 4x, 1 8x. Toggles: >= ",
            "0.5 = on.",
        )),
        _ => None,
    }
}
