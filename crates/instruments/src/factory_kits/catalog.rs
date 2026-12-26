// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Ported from Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use super::{DrumModel::*, Kit, Pad};

macro_rules! pad {
    ($name:literal, $model:ident, $note:literal; $($key:ident: $value:expr),* $(,)?) => {
        Pad {
            $($key: $value,)*
            ..Pad::new($name, $model, $note)
        }
    };
}

pub(super) fn build() -> Vec<Kit> {
    vec![
        volta(),
        kompakt(),
        micron(),
        linnwood(),
        atelier(),
        cellar(),
        neon(),
        foundry(),
        terra(),
        aether(),
        brass_room(),
        breakline(),
        bunker(),
        pixel(),
        velvet(),
        circuit(),
        yard(),
        byte(),
        lagoon(),
        titan(),
        shuffle(),
        mirrorball(),
        pit(),
        hyper(),
        crate_kit(),
    ]
}

fn volta() -> Kit {
    Kit {
        id: "volta".into(),
        name: "Volta".into(),
        blurb: "warm analog boom · long sub kick, metal hats, cowbell".into(),
        swing: 0.0,
        humanize: 0.05,
        fx_space: 1.0,
        fx_drive: 1.0,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickAnalog, 36;
                freq: 47.0, decay: 1.55, pitch_amt: 1.3, pitch_decay: 0.04,
                tone: 0.16, body: 0.85, click: 0.20, drive: 0.22,
                warmth: 0.6, drift: 0.3, length: 2.6, peak_db: -1.5,
            ),
            pad!("Rim", Rim, 37;
                freq: 372.0, decay: 0.05, tone: 0.55, body: 0.4,
                drive: 0.25, warmth: 0.5, hp_hz: 200.0, drift: 0.4,
                length: 0.3, peak_db: -9.0,
            ),
            pad!("Snare", SnareAnalog, 38;
                freq: 184.0, decay: 0.36, tone: 0.60, body: 0.55,
                noise: 0.9, noise_decay: 0.18, click: 0.40, drive: 0.25,
                warmth: 0.55, drift: 0.3, length: 0.8, peak_db: -2.5,
            ),
            pad!("Clap", Clap, 39;
                freq: 1040.0, decay: 0.24, tone: 0.5, body: 0.55,
                drive: 0.2, warmth: 0.5, drift: 0.5, length: 0.7,
                peak_db: -4.0,
            ),
            pad!("Snare Tight", SnareAnalog, 40;
                freq: 246.0, decay: 0.20, tone: 0.74, body: 0.4,
                noise: 1.0, noise_decay: 0.10, click: 0.52, drive: 0.28,
                warmth: 0.5, drift: 0.3, length: 0.5, peak_db: -4.0,
            ),
            pad!("Tom Low", Tom, 41;
                freq: 78.0, decay: 0.62, pitch_amt: 0.32, pitch_decay: 0.05,
                tone: 0.35, body: 0.30, noise: 0.10, noise_decay: 0.04,
                drive: 0.18, warmth: 0.55, drift: 0.3, length: 1.1,
                peak_db: -5.0,
            ),
            pad!("Closed Hat", HatMetal, 42;
                choke: 1, freq: 205.0, decay: 0.055, tone: 0.22,
                body: 0.55, noise: 0.15, drive: 0.15, warmth: 0.4,
                drift: 0.4, length: 0.3, peak_db: -10.0,
            ),
            pad!("Tom Mid", Tom, 43;
                freq: 104.0, decay: 0.52, pitch_amt: 0.32, pitch_decay: 0.045,
                tone: 0.35, body: 0.30, noise: 0.10, noise_decay: 0.04,
                drive: 0.18, warmth: 0.55, drift: 0.3, length: 0.95,
                peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatMetal, 44;
                choke: 1, freq: 205.0, decay: 0.035, tone: 0.20,
                body: 0.5, noise: 0.12, drive: 0.12, warmth: 0.4,
                drift: 0.4, length: 0.2, peak_db: -13.0,
            ),
            pad!("Tom Hi", Tom, 45;
                freq: 142.0, decay: 0.44, pitch_amt: 0.32, pitch_decay: 0.04,
                tone: 0.35, body: 0.30, noise: 0.10, noise_decay: 0.04,
                drive: 0.18, warmth: 0.55, drift: 0.3, length: 0.85,
                peak_db: -5.0,
            ),
            pad!("Open Hat", HatMetal, 46;
                choke: 1, freq: 205.0, decay: 0.55, tone: 0.24,
                body: 0.55, noise: 0.18, drive: 0.15, warmth: 0.4,
                drift: 0.4, length: 1.2, peak_db: -9.0,
            ),
            pad!("Conga Low", Conga, 47;
                freq: 180.0, decay: 0.34, tone: 0.35, body: 0.35,
                click: 0.30, drive: 0.2, warmth: 0.55, drift: 0.3,
                length: 0.7, peak_db: -6.0,
            ),
            pad!("Conga Mid", Conga, 48;
                freq: 245.0, decay: 0.30, tone: 0.38, body: 0.35,
                click: 0.30, drive: 0.2, warmth: 0.55, drift: 0.3,
                length: 0.6, peak_db: -6.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 296.0, decay: 2.6, tone: 0.42, body: 0.6,
                noise: 0.35, drive: 0.12, warmth: 0.35, drift: 0.4,
                length: 3.2, peak_db: -7.0,
            ),
            pad!("Conga Hi", Conga, 50;
                freq: 330.0, decay: 0.26, tone: 0.42, body: 0.35,
                click: 0.30, drive: 0.2, warmth: 0.55, drift: 0.3,
                length: 0.55, peak_db: -6.0,
            ),
            pad!("Cowbell", Cowbell, 51;
                freq: 540.0, decay: 0.30, tone: 0.45, body: 0.5,
                click: 0.35, drive: 0.25, warmth: 0.5, drift: 0.3,
                length: 0.7, peak_db: -8.0,
            ),
        ],
    }
}

fn kompakt() -> Kit {
    Kit {
        id: "kompakt".into(),
        name: "Kompakt".into(),
        blurb: "punchy analog house · clicky kick, noisy snare, bright hats".into(),
        swing: 0.0,
        humanize: 0.04,
        fx_space: 0.9,
        fx_drive: 1.0,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickPunch, 36;
                freq: 51.0, decay: 0.48, pitch_amt: 3.0, pitch_decay: 0.013,
                tone: 0.55, body: 0.55, click: 0.55, drive: 0.35,
                warmth: 0.5, drift: 0.2, length: 1.1, peak_db: -1.5,
            ),
            pad!("Rim", Rim, 37;
                freq: 448.0, decay: 0.04, tone: 0.62, body: 0.5,
                drive: 0.3, warmth: 0.45, hp_hz: 240.0, drift: 0.3,
                length: 0.25, peak_db: -9.0,
            ),
            pad!("Snare", SnarePunch, 38;
                freq: 192.0, decay: 0.26, tone: 0.55, body: 0.45,
                noise: 0.9, noise_decay: 0.13, drive: 0.32, warmth: 0.45,
                drift: 0.2, length: 0.6, peak_db: -2.5,
            ),
            pad!("Clap", Clap, 39;
                freq: 1180.0, decay: 0.26, tone: 0.6, body: 0.6,
                drive: 0.25, warmth: 0.45, drift: 0.5, length: 0.7,
                peak_db: -4.0,
            ),
            pad!("Snare Tight", SnarePunch, 40;
                freq: 238.0, decay: 0.16, tone: 0.7, body: 0.35,
                noise: 1.0, noise_decay: 0.07, drive: 0.35, warmth: 0.4,
                drift: 0.2, length: 0.4, peak_db: -4.0,
            ),
            pad!("Tom Low", Tom, 41;
                freq: 90.0, decay: 0.40, pitch_amt: 0.55, pitch_decay: 0.035,
                tone: 0.45, body: 0.4, noise: 0.22, noise_decay: 0.05,
                drive: 0.25, warmth: 0.45, drift: 0.2, length: 0.8,
                peak_db: -5.0,
            ),
            pad!("Closed Hat", HatMetal, 42;
                choke: 1, freq: 318.0, decay: 0.045, tone: 0.45,
                body: 0.6, noise: 0.35, drive: 0.2, warmth: 0.3,
                drift: 0.3, length: 0.25, peak_db: -10.0,
            ),
            pad!("Tom Mid", Tom, 43;
                freq: 124.0, decay: 0.34, pitch_amt: 0.55, pitch_decay: 0.032,
                tone: 0.45, body: 0.4, noise: 0.22, noise_decay: 0.05,
                drive: 0.25, warmth: 0.45, drift: 0.2, length: 0.7,
                peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatMetal, 44;
                choke: 1, freq: 318.0, decay: 0.028, tone: 0.42,
                body: 0.55, noise: 0.3, drive: 0.18, warmth: 0.3,
                drift: 0.3, length: 0.2, peak_db: -13.0,
            ),
            pad!("Tom Hi", Tom, 45;
                freq: 168.0, decay: 0.28, pitch_amt: 0.55, pitch_decay: 0.03,
                tone: 0.45, body: 0.4, noise: 0.22, noise_decay: 0.05,
                drive: 0.25, warmth: 0.45, drift: 0.2, length: 0.6,
                peak_db: -5.0,
            ),
            pad!("Open Hat", HatMetal, 46;
                choke: 1, freq: 318.0, decay: 0.40, tone: 0.48,
                body: 0.6, noise: 0.4, drive: 0.2, warmth: 0.3,
                drift: 0.3, length: 1.0, peak_db: -9.0,
            ),
            pad!("Clap Tight", Clap, 47;
                freq: 1500.0, decay: 0.10, tone: 0.7, body: 0.3,
                drive: 0.3, warmth: 0.35, drift: 0.4, length: 0.35,
                peak_db: -6.0,
            ),
            pad!("Rim Hard", Rim, 48;
                freq: 690.0, decay: 0.03, tone: 0.75, body: 0.6,
                drive: 0.4, warmth: 0.35, hp_hz: 400.0, drift: 0.3,
                length: 0.2, peak_db: -8.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 336.0, decay: 2.2, tone: 0.55, body: 0.55,
                noise: 0.5, drive: 0.15, warmth: 0.3, drift: 0.3,
                length: 2.8, peak_db: -7.0,
            ),
            pad!("Zap", Zap, 50;
                freq: 120.0, decay: 0.12, pitch_amt: 9.0, pitch_decay: 0.02,
                tone: 0.3, body: 0.5, drive: 0.3, warmth: 0.4,
                length: 0.35, peak_db: -7.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 420.0, decay: 1.1, tone: 0.75, body: 0.4,
                noise: 0.25, drive: 0.12, warmth: 0.3, drift: 0.3,
                length: 1.6, peak_db: -10.0,
            ),
        ],
    }
}

fn micron() -> Kit {
    Kit {
        id: "micron".into(),
        name: "Micron".into(),
        blurb: "small vintage rhythm box · thin, hissy, band-limited".into(),
        swing: 0.0,
        humanize: 0.08,
        fx_space: 0.7,
        fx_drive: 0.8,
        fx_tape: true,
        pads: vec![
            pad!("Kick", KickAnalog, 36;
                freq: 54.0, decay: 0.42, pitch_amt: 1.5, pitch_decay: 0.02,
                tone: 0.35, body: 0.5, click: 0.35, drive: 0.28,
                warmth: 0.7, lp_hz: 6500.0, hiss: 0.35, drift: 0.6,
                length: 0.9, peak_db: -2.0,
            ),
            pad!("Rim", Rim, 37;
                freq: 530.0, decay: 0.03, tone: 0.6, body: 0.35,
                drive: 0.3, warmth: 0.6, hp_hz: 300.0, lp_hz: 9000.0,
                hiss: 0.3, drift: 0.7, length: 0.2, peak_db: -10.0,
            ),
            pad!("Snare", SnareAnalog, 38;
                freq: 238.0, decay: 0.19, tone: 0.72, body: 0.35,
                noise: 0.85, noise_decay: 0.09, click: 0.35, drive: 0.3,
                warmth: 0.65, lp_hz: 8500.0, hiss: 0.4, drift: 0.5,
                length: 0.5, peak_db: -3.0,
            ),
            pad!("Clap", Clap, 39;
                freq: 1250.0, decay: 0.14, tone: 0.45, body: 0.4,
                drive: 0.25, warmth: 0.6, lp_hz: 8000.0, hiss: 0.35,
                drift: 0.6, length: 0.45, peak_db: -5.0,
            ),
            pad!("Snare Alt", SnareAnalog, 40;
                freq: 300.0, decay: 0.13, tone: 0.8, body: 0.28,
                noise: 0.95, noise_decay: 0.06, click: 0.45, drive: 0.3,
                warmth: 0.6, lp_hz: 9000.0, hiss: 0.4, drift: 0.5,
                length: 0.4, peak_db: -5.0,
            ),
            pad!("Tom Low", Tom, 41;
                freq: 96.0, decay: 0.30, pitch_amt: 0.4, pitch_decay: 0.03,
                tone: 0.4, body: 0.25, noise: 0.18, noise_decay: 0.035,
                drive: 0.25, warmth: 0.65, lp_hz: 6000.0, hiss: 0.3,
                drift: 0.5, length: 0.6, peak_db: -6.0,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 900.0, decay: 0.035, tone: 0.5,
                body: 0.45, click: 0.3, drive: 0.2, warmth: 0.5,
                lp_hz: 11000.0, hiss: 0.3, drift: 0.6, length: 0.2,
                peak_db: -11.0,
            ),
            pad!("Tom Mid", Tom, 43;
                freq: 132.0, decay: 0.26, pitch_amt: 0.4, pitch_decay: 0.028,
                tone: 0.4, body: 0.25, noise: 0.18, noise_decay: 0.035,
                drive: 0.25, warmth: 0.65, lp_hz: 6500.0, hiss: 0.3,
                drift: 0.5, length: 0.55, peak_db: -6.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 900.0, decay: 0.022, tone: 0.45,
                body: 0.4, click: 0.25, drive: 0.18, warmth: 0.5,
                lp_hz: 10000.0, hiss: 0.25, drift: 0.6, length: 0.15,
                peak_db: -14.0,
            ),
            pad!("Tom Hi", Tom, 45;
                freq: 178.0, decay: 0.22, pitch_amt: 0.4, pitch_decay: 0.026,
                tone: 0.4, body: 0.25, noise: 0.18, noise_decay: 0.035,
                drive: 0.25, warmth: 0.65, lp_hz: 7000.0, hiss: 0.3,
                drift: 0.5, length: 0.5, peak_db: -6.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 900.0, decay: 0.26, tone: 0.55,
                body: 0.45, click: 0.25, drive: 0.2, warmth: 0.5,
                lp_hz: 11000.0, hiss: 0.35, drift: 0.6, length: 0.7,
                peak_db: -10.0,
            ),
            pad!("Maraca", Shaker, 47;
                freq: 5200.0, decay: 0.075, tone: 0.5, body: 0.7,
                click: 0.7, drive: 0.15, warmth: 0.45, lp_hz: 12000.0,
                hiss: 0.25, drift: 0.6, length: 0.3, peak_db: -11.0,
            ),
            pad!("Claves", Block, 48;
                freq: 2350.0, decay: 0.05, tone: 0.35, body: 0.4,
                drive: 0.2, warmth: 0.5, lp_hz: 12000.0, hiss: 0.2,
                drift: 0.5, length: 0.25, peak_db: -9.0,
            ),
            pad!("Cymbal", Cymbal, 49;
                freq: 340.0, decay: 0.9, tone: 0.55, body: 0.4,
                noise: 0.45, drive: 0.18, warmth: 0.5, lp_hz: 11000.0,
                hiss: 0.4, drift: 0.5, length: 1.4, peak_db: -9.0,
            ),
            pad!("Cowbell", Cowbell, 50;
                freq: 600.0, decay: 0.22, tone: 0.5, body: 0.45,
                click: 0.3, drive: 0.28, warmth: 0.55, lp_hz: 9000.0,
                hiss: 0.3, drift: 0.5, length: 0.5, peak_db: -9.0,
            ),
            pad!("Hi Conga", Conga, 51;
                freq: 340.0, decay: 0.2, tone: 0.4, body: 0.3,
                click: 0.3, drive: 0.25, warmth: 0.6, lp_hz: 8000.0,
                hiss: 0.3, drift: 0.5, length: 0.45, peak_db: -8.0,
            ),
        ],
    }
}

fn linnwood() -> Kit {
    Kit {
        id: "linnwood".into(),
        name: "Linnwood".into(),
        blurb: "80s PCM drum machine · 8-bit sampled kit, gated snare".into(),
        swing: 0.0,
        humanize: 0.03,
        fx_space: 1.1,
        fx_drive: 0.9,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickAcoustic, 36;
                freq: 52.0, decay: 0.42, pitch_amt: 0.7, pitch_decay: 0.02,
                tone: 0.5, body: 0.55, click: 0.45, drive: 0.25,
                warmth: 0.6, bits: 9.0, crush_hz: 30000.0, lp_hz: 11000.0,
                drift: 0.15, length: 0.9, peak_db: -1.5,
            ),
            pad!("Side Stick", Rim, 37;
                freq: 520.0, decay: 0.045, tone: 0.5, body: 0.45,
                drive: 0.25, warmth: 0.5, bits: 9.0, crush_hz: 30000.0,
                hp_hz: 260.0, length: 0.25, peak_db: -9.0,
            ),
            pad!("Snare", SnareAcoustic, 38;
                freq: 196.0, decay: 0.38, tone: 0.5, body: 0.6,
                noise: 0.85, noise_decay: 0.2, click: 0.45, drive: 0.28,
                warmth: 0.55, bits: 9.0, crush_hz: 30000.0, lp_hz: 12000.0,
                room: 0.34, room_size: 0.55, room_decay: 0.20, room_damp: 0.4,
                width: 0.6, length: 1.0, peak_db: -2.5,
            ),
            pad!("Clap", Clap, 39;
                freq: 1150.0, decay: 0.24, tone: 0.5, body: 0.55,
                drive: 0.22, warmth: 0.5, bits: 9.0, crush_hz: 30000.0,
                room: 0.22, room_size: 0.45, width: 0.7, length: 0.8,
                peak_db: -4.0,
            ),
            pad!("Snare Gate", SnareAcoustic, 40;
                freq: 210.0, decay: 0.30, tone: 0.55, body: 0.6,
                noise: 0.95, noise_decay: 0.16, click: 0.5, drive: 0.35,
                warmth: 0.5, bits: 9.0, crush_hz: 30000.0, room: 0.55,
                room_size: 0.7, room_decay: 0.55, room_damp: 0.3, room_gate: 0.22,
                width: 0.8, length: 0.85, peak_db: -3.0,
            ),
            pad!("Tom Low", Tom, 41;
                freq: 84.0, decay: 0.55, pitch_amt: 0.3, pitch_decay: 0.05,
                tone: 0.45, body: 0.5, noise: 0.3, noise_decay: 0.06,
                drive: 0.22, warmth: 0.55, bits: 9.0, crush_hz: 30000.0,
                room: 0.25, room_size: 0.5, width: 0.6, length: 1.2,
                peak_db: -5.0,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 1100.0, decay: 0.05, tone: 0.6,
                body: 0.5, click: 0.35, drive: 0.15, warmth: 0.4,
                bits: 8.0, crush_hz: 26000.0, length: 0.25, peak_db: -10.0,
            ),
            pad!("Tom Mid", Tom, 43;
                freq: 112.0, decay: 0.48, pitch_amt: 0.3, pitch_decay: 0.045,
                tone: 0.45, body: 0.5, noise: 0.3, noise_decay: 0.06,
                drive: 0.22, warmth: 0.55, bits: 9.0, crush_hz: 30000.0,
                room: 0.25, room_size: 0.5, width: 0.6, length: 1.1,
                peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 1100.0, decay: 0.03, tone: 0.55,
                body: 0.45, click: 0.3, drive: 0.15, warmth: 0.4,
                bits: 8.0, crush_hz: 26000.0, length: 0.2, peak_db: -13.0,
            ),
            pad!("Tom Hi", Tom, 45;
                freq: 152.0, decay: 0.42, pitch_amt: 0.3, pitch_decay: 0.04,
                tone: 0.45, body: 0.5, noise: 0.3, noise_decay: 0.06,
                drive: 0.22, warmth: 0.55, bits: 9.0, crush_hz: 30000.0,
                room: 0.25, room_size: 0.5, width: 0.6, length: 1.0,
                peak_db: -5.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 1100.0, decay: 0.32, tone: 0.62,
                body: 0.5, click: 0.3, drive: 0.15, warmth: 0.4,
                bits: 8.0, crush_hz: 26000.0, length: 0.85, peak_db: -9.0,
            ),
            pad!("Tambourine", Shaker, 47;
                freq: 7000.0, decay: 0.16, tone: 0.65, body: 0.85,
                click: 0.8, drive: 0.15, warmth: 0.35, bits: 8.0,
                crush_hz: 26000.0, length: 0.45, peak_db: -10.0,
            ),
            pad!("Cabasa", Shaker, 48;
                freq: 5600.0, decay: 0.08, tone: 0.5, body: 0.9,
                click: 0.5, drive: 0.12, warmth: 0.35, bits: 8.0,
                crush_hz: 26000.0, length: 0.3, peak_db: -11.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 310.0, decay: 2.0, tone: 0.5, body: 0.55,
                noise: 0.5, drive: 0.12, warmth: 0.35, bits: 9.0,
                crush_hz: 30000.0, length: 2.6, peak_db: -7.0,
            ),
            pad!("Cowbell", Cowbell, 50;
                freq: 560.0, decay: 0.26, tone: 0.5, body: 0.5,
                click: 0.35, drive: 0.25, warmth: 0.45, bits: 9.0,
                crush_hz: 30000.0, length: 0.6, peak_db: -9.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 430.0, decay: 1.0, tone: 0.78, body: 0.4,
                noise: 0.25, drive: 0.12, warmth: 0.35, bits: 9.0,
                crush_hz: 30000.0, length: 1.5, peak_db: -10.0,
            ),
        ],
    }
}

fn atelier() -> Kit {
    Kit {
        id: "atelier".into(),
        name: "Atelier".into(),
        blurb: "acoustic studio kit · close-miked, small warm room".into(),
        swing: 0.0,
        humanize: 0.14,
        fx_space: 0.7,
        fx_drive: 0.7,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickAcoustic, 36;
                freq: 50.0, decay: 0.5, pitch_amt: 0.75, pitch_decay: 0.022,
                tone: 0.45, body: 0.65, click: 0.5, drive: 0.18,
                warmth: 0.6, room: 0.18, room_size: 0.35, room_decay: 0.12,
                room_damp: 0.65, width: 0.5, drift: 0.2, length: 1.1,
                peak_db: -1.5,
            ),
            pad!("Side Stick", Rim, 37;
                freq: 495.0, decay: 0.05, tone: 0.45, body: 0.5,
                drive: 0.15, warmth: 0.55, hp_hz: 240.0, room: 0.2,
                room_size: 0.35, width: 0.6, drift: 0.3, length: 0.35,
                peak_db: -9.0,
            ),
            pad!("Snare", SnareAcoustic, 38;
                freq: 188.0, decay: 0.4, tone: 0.5, body: 0.6,
                noise: 0.8, noise_decay: 0.19, click: 0.42, drive: 0.2,
                warmth: 0.55, room: 0.26, room_size: 0.38, room_decay: 0.14,
                room_damp: 0.55, width: 0.65, drift: 0.25, length: 1.1,
                peak_db: -2.5,
            ),
            pad!("Clap", Clap, 39;
                freq: 1080.0, decay: 0.2, tone: 0.45, body: 0.5,
                drive: 0.15, warmth: 0.5, room: 0.25, room_size: 0.4,
                width: 0.8, drift: 0.5, length: 0.8, peak_db: -4.5,
            ),
            pad!("Snare Rim", SnareAcoustic, 40;
                freq: 236.0, decay: 0.26, tone: 0.62, body: 0.5,
                noise: 0.9, noise_decay: 0.12, click: 0.6, drive: 0.25,
                warmth: 0.5, room: 0.22, room_size: 0.38, width: 0.65,
                drift: 0.25, length: 0.8, peak_db: -4.0,
            ),
            pad!("Floor Tom", Tom, 41;
                freq: 72.0, decay: 0.75, pitch_amt: 0.22, pitch_decay: 0.06,
                tone: 0.4, body: 0.6, noise: 0.35, noise_decay: 0.07,
                drive: 0.15, warmth: 0.55, room: 0.24, room_size: 0.42,
                width: 0.7, drift: 0.25, length: 1.5, peak_db: -5.0,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 1250.0, decay: 0.055, tone: 0.6,
                body: 0.55, click: 0.4, drive: 0.1, warmth: 0.4,
                room: 0.12, room_size: 0.3, width: 0.5, drift: 0.4,
                length: 0.3, peak_db: -10.0,
            ),
            pad!("Low Tom", Tom, 43;
                freq: 96.0, decay: 0.65, pitch_amt: 0.22, pitch_decay: 0.055,
                tone: 0.42, body: 0.6, noise: 0.35, noise_decay: 0.07,
                drive: 0.15, warmth: 0.55, room: 0.24, room_size: 0.42,
                width: 0.7, drift: 0.25, length: 1.4, peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 1150.0, decay: 0.035, tone: 0.5,
                body: 0.5, click: 0.35, drive: 0.1, warmth: 0.4,
                room: 0.1, width: 0.5, drift: 0.4, length: 0.25,
                peak_db: -13.0,
            ),
            pad!("Hi Tom", Tom, 45;
                freq: 134.0, decay: 0.55, pitch_amt: 0.22, pitch_decay: 0.05,
                tone: 0.44, body: 0.6, noise: 0.35, noise_decay: 0.07,
                drive: 0.15, warmth: 0.55, room: 0.24, room_size: 0.42,
                width: 0.7, drift: 0.25, length: 1.25, peak_db: -5.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 1250.0, decay: 0.38, tone: 0.65,
                body: 0.55, click: 0.35, drive: 0.1, warmth: 0.4,
                room: 0.16, room_size: 0.35, width: 0.6, drift: 0.4,
                length: 1.0, peak_db: -9.0,
            ),
            pad!("Tambourine", Shaker, 47;
                freq: 7400.0, decay: 0.18, tone: 0.7, body: 0.85,
                click: 0.85, drive: 0.1, warmth: 0.35, room: 0.16,
                width: 0.8, drift: 0.5, length: 0.5, peak_db: -10.0,
            ),
            pad!("Sticks", Block, 48;
                freq: 2700.0, decay: 0.035, tone: 0.4, body: 0.35,
                drive: 0.12, warmth: 0.45, room: 0.14, width: 0.6,
                drift: 0.5, length: 0.25, peak_db: -11.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 288.0, decay: 2.8, tone: 0.45, body: 0.6,
                noise: 0.55, drive: 0.08, warmth: 0.35, room: 0.18,
                room_size: 0.5, room_decay: 0.22, width: 0.85, drift: 0.4,
                length: 3.6, peak_db: -7.0,
            ),
            pad!("Splash", Cymbal, 50;
                freq: 520.0, decay: 0.9, tone: 0.6, body: 0.45,
                noise: 0.5, drive: 0.08, warmth: 0.35, room: 0.16,
                width: 0.8, drift: 0.4, length: 1.4, peak_db: -9.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 396.0, decay: 1.5, tone: 0.8, body: 0.45,
                noise: 0.3, drive: 0.08, warmth: 0.35, room: 0.14,
                room_size: 0.45, width: 0.7, drift: 0.4, length: 2.2,
                peak_db: -10.0,
            ),
        ],
    }
}

fn cellar() -> Kit {
    Kit {
        id: "cellar".into(),
        name: "Cellar".into(),
        blurb: "dusty vinyl break · filtered, crushed, tape-saturated".into(),
        swing: 0.16,
        humanize: 0.12,
        fx_space: 0.8,
        fx_drive: 1.1,
        fx_tape: true,
        pads: vec![
            pad!("Kick", KickAcoustic, 36;
                freq: 52.0, decay: 0.42, pitch_amt: 0.6, pitch_decay: 0.025,
                tone: 0.35, body: 0.6, click: 0.35, drive: 0.45,
                warmth: 0.85, lofi: 0.35, crush_hz: 22050.0, hp_hz: 38.0,
                lp_hz: 6200.0, hiss: 0.45, room: 0.12, room_size: 0.3,
                room_damp: 0.8, width: 0.4, drift: 0.5, length: 0.9,
                peak_db: -2.0,
            ),
            pad!("Side Stick", Rim, 37;
                freq: 460.0, decay: 0.05, tone: 0.4, body: 0.45,
                drive: 0.4, warmth: 0.8, lofi: 0.3, crush_hz: 22050.0,
                hp_hz: 200.0, lp_hz: 7000.0, hiss: 0.4, drift: 0.6,
                length: 0.3, peak_db: -9.0,
            ),
            pad!("Snare", SnareAcoustic, 38;
                freq: 180.0, decay: 0.34, tone: 0.38, body: 0.65,
                noise: 0.75, noise_decay: 0.16, click: 0.35, drive: 0.45,
                warmth: 0.85, lofi: 0.35, crush_hz: 22050.0, hp_hz: 90.0,
                lp_hz: 6800.0, hiss: 0.5, room: 0.2, room_size: 0.35,
                room_damp: 0.8, width: 0.55, drift: 0.5, length: 0.9,
                peak_db: -3.0,
            ),
            pad!("Clap", Clap, 39;
                freq: 950.0, decay: 0.2, tone: 0.35, body: 0.5,
                drive: 0.4, warmth: 0.8, lofi: 0.35, crush_hz: 22050.0,
                lp_hz: 6500.0, hiss: 0.45, room: 0.18, width: 0.6,
                drift: 0.6, length: 0.7, peak_db: -5.0,
            ),
            pad!("Snare Ghost", SnareAcoustic, 40;
                freq: 215.0, decay: 0.16, tone: 0.45, body: 0.45,
                noise: 0.8, noise_decay: 0.07, click: 0.3, drive: 0.4,
                warmth: 0.8, lofi: 0.35, crush_hz: 22050.0, hp_hz: 110.0,
                lp_hz: 6500.0, hiss: 0.45, drift: 0.5, length: 0.45,
                peak_db: -8.0,
            ),
            pad!("Tom Low", Tom, 41;
                freq: 76.0, decay: 0.6, pitch_amt: 0.25, pitch_decay: 0.055,
                tone: 0.3, body: 0.55, noise: 0.3, noise_decay: 0.06,
                drive: 0.4, warmth: 0.85, lofi: 0.3, crush_hz: 22050.0,
                lp_hz: 5500.0, hiss: 0.4, room: 0.16, width: 0.5,
                drift: 0.5, length: 1.2, peak_db: -5.0,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 1000.0, decay: 0.045, tone: 0.4,
                body: 0.5, click: 0.35, drive: 0.35, warmth: 0.7,
                lofi: 0.35, crush_hz: 22050.0, lp_hz: 8000.0, hiss: 0.4,
                drift: 0.6, length: 0.25, peak_db: -11.0,
            ),
            pad!("Tom Mid", Tom, 43;
                freq: 102.0, decay: 0.52, pitch_amt: 0.25, pitch_decay: 0.05,
                tone: 0.32, body: 0.55, noise: 0.3, noise_decay: 0.06,
                drive: 0.4, warmth: 0.85, lofi: 0.3, crush_hz: 22050.0,
                lp_hz: 5800.0, hiss: 0.4, room: 0.16, width: 0.5,
                drift: 0.5, length: 1.1, peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 950.0, decay: 0.028, tone: 0.35,
                body: 0.45, click: 0.3, drive: 0.35, warmth: 0.7,
                lofi: 0.35, crush_hz: 22050.0, lp_hz: 7500.0, hiss: 0.35,
                drift: 0.6, length: 0.2, peak_db: -14.0,
            ),
            pad!("Tom Hi", Tom, 45;
                freq: 140.0, decay: 0.45, pitch_amt: 0.25, pitch_decay: 0.045,
                tone: 0.34, body: 0.55, noise: 0.3, noise_decay: 0.06,
                drive: 0.4, warmth: 0.85, lofi: 0.3, crush_hz: 22050.0,
                lp_hz: 6000.0, hiss: 0.4, room: 0.16, width: 0.5,
                drift: 0.5, length: 1.0, peak_db: -5.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 1000.0, decay: 0.3, tone: 0.45,
                body: 0.5, click: 0.3, drive: 0.35, warmth: 0.7,
                lofi: 0.35, crush_hz: 22050.0, lp_hz: 8000.0, hiss: 0.45,
                drift: 0.6, length: 0.8, peak_db: -10.0,
            ),
            pad!("Shaker", Shaker, 47;
                freq: 4600.0, decay: 0.09, tone: 0.4, body: 0.8,
                click: 0.5, drive: 0.3, warmth: 0.6, lofi: 0.35,
                crush_hz: 22050.0, lp_hz: 8500.0, hiss: 0.4, drift: 0.6,
                length: 0.3, peak_db: -12.0,
            ),
            pad!("Rim Click", Block, 48;
                freq: 1900.0, decay: 0.04, tone: 0.35, body: 0.35,
                drive: 0.35, warmth: 0.7, lofi: 0.35, crush_hz: 22050.0,
                lp_hz: 7000.0, hiss: 0.35, drift: 0.6, length: 0.25,
                peak_db: -10.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 270.0, decay: 1.8, tone: 0.4, body: 0.55,
                noise: 0.5, drive: 0.3, warmth: 0.7, lofi: 0.3,
                crush_hz: 22050.0, lp_hz: 7500.0, hiss: 0.45, drift: 0.5,
                length: 2.4, peak_db: -8.0,
            ),
            pad!("Conga", Conga, 50;
                freq: 260.0, decay: 0.28, tone: 0.35, body: 0.4,
                click: 0.3, drive: 0.35, warmth: 0.8, lofi: 0.3,
                crush_hz: 22050.0, lp_hz: 6000.0, hiss: 0.4, drift: 0.5,
                length: 0.6, peak_db: -7.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 380.0, decay: 0.95, tone: 0.72, body: 0.4,
                noise: 0.3, drive: 0.28, warmth: 0.7, lofi: 0.3,
                crush_hz: 22050.0, lp_hz: 8000.0, hiss: 0.4, drift: 0.5,
                length: 1.4, peak_db: -10.0,
            ),
        ],
    }
}

fn neon() -> Kit {
    Kit {
        id: "neon".into(),
        name: "Neon".into(),
        blurb: "modern sub-forward kit · tuned 808 bass, tight snares, roll hats".into(),
        swing: 0.0,
        humanize: 0.0,
        fx_space: 1.1,
        fx_drive: 0.9,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickPunch, 36;
                freq: 51.0, decay: 0.26, pitch_amt: 3.2, pitch_decay: 0.009,
                tone: 0.65, body: 0.4, click: 0.7, drive: 0.4,
                warmth: 0.45, hp_hz: 30.0, length: 0.6, peak_db: -1.5,
            ),
            pad!("808 Bass", SubHit, 37;
                freq: 46.0, decay: 1.9, pitch_amt: 0.45, pitch_decay: 0.022,
                tone: 0.42, drive: 0.4, warmth: 0.55, length: 3.0,
                peak_db: -1.5,
            ),
            pad!("Snare", SnarePunch, 38;
                freq: 210.0, decay: 0.2, tone: 0.62, body: 0.4,
                noise: 0.95, noise_decay: 0.1, drive: 0.3, warmth: 0.4,
                hp_hz: 140.0, length: 0.5, peak_db: -2.5,
            ),
            pad!("Clap", Clap, 39;
                freq: 1320.0, decay: 0.18, tone: 0.7, body: 0.45,
                drive: 0.3, warmth: 0.4, hp_hz: 300.0, length: 0.55,
                peak_db: -3.5,
            ),
            pad!("Rim Snare", Rim, 40;
                freq: 780.0, decay: 0.035, tone: 0.8, body: 0.6,
                drive: 0.4, warmth: 0.35, hp_hz: 420.0, length: 0.2,
                peak_db: -7.0,
            ),
            pad!("808 Low", SubHit, 41;
                freq: 36.0, decay: 2.4, pitch_amt: 0.4, pitch_decay: 0.025,
                tone: 0.34, drive: 0.45, warmth: 0.6, length: 3.4,
                peak_db: -2.0,
            ),
            pad!("Closed Hat", HatMetal, 42;
                choke: 1, freq: 420.0, decay: 0.03, tone: 0.5,
                body: 0.7, noise: 0.4, drive: 0.25, warmth: 0.25,
                hp_hz: 3000.0, length: 0.2, peak_db: -10.0,
            ),
            pad!("Hat Roll", HatMetal, 43;
                choke: 1, freq: 480.0, decay: 0.018, tone: 0.55,
                body: 0.7, noise: 0.45, drive: 0.25, warmth: 0.25,
                hp_hz: 4000.0, length: 0.15, peak_db: -12.0,
            ),
            pad!("Pedal Hat", HatMetal, 44;
                choke: 1, freq: 420.0, decay: 0.022, tone: 0.45,
                body: 0.65, noise: 0.35, drive: 0.22, warmth: 0.25,
                hp_hz: 3000.0, length: 0.18, peak_db: -13.0,
            ),
            pad!("808 Hi", SubHit, 45;
                freq: 62.0, decay: 1.3, pitch_amt: 0.5, pitch_decay: 0.018,
                tone: 0.5, drive: 0.4, warmth: 0.5, length: 2.2,
                peak_db: -2.5,
            ),
            pad!("Open Hat", HatMetal, 46;
                choke: 1, freq: 420.0, decay: 0.3, tone: 0.55,
                body: 0.7, noise: 0.45, drive: 0.25, warmth: 0.25,
                hp_hz: 3000.0, length: 0.8, peak_db: -10.0,
            ),
            pad!("Perc Zap", Zap, 47;
                freq: 180.0, decay: 0.1, pitch_amt: 7.0, pitch_decay: 0.015,
                tone: 0.45, body: 0.6, drive: 0.35, warmth: 0.35,
                length: 0.3, peak_db: -7.0,
            ),
            pad!("Bell", PercMetal, 48;
                freq: 640.0, decay: 0.55, tone: 0.62, body: 0.55,
                drive: 0.2, warmth: 0.35, hp_hz: 300.0, length: 1.0,
                peak_db: -9.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 350.0, decay: 1.9, tone: 0.6, body: 0.5,
                noise: 0.55, drive: 0.15, warmth: 0.25, length: 2.4,
                peak_db: -8.0,
            ),
            pad!("Snare Alt", SnarePunch, 50;
                freq: 260.0, decay: 0.14, tone: 0.75, body: 0.3,
                noise: 1.0, noise_decay: 0.06, drive: 0.35, warmth: 0.35,
                hp_hz: 200.0, length: 0.4, peak_db: -5.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 450.0, decay: 0.85, tone: 0.8, body: 0.4,
                noise: 0.25, drive: 0.12, warmth: 0.25, length: 1.3,
                peak_db: -11.0,
            ),
        ],
    }
}

fn foundry() -> Kit {
    Kit {
        id: "foundry".into(),
        name: "Foundry".into(),
        blurb: "industrial metal · struck plate, pipe and hard-clipped kicks".into(),
        swing: 0.0,
        humanize: 0.06,
        fx_space: 1.2,
        fx_drive: 1.4,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickPunch, 36;
                freq: 50.0, decay: 0.4, pitch_amt: 3.0, pitch_decay: 0.016,
                tone: 0.6, body: 0.6, click: 0.6, drive: 0.75,
                warmth: 0.5, length: 0.9, peak_db: -1.5,
            ),
            pad!("Anvil", PercMetal, 37;
                freq: 520.0, decay: 0.35, tone: 0.72, body: 0.75,
                drive: 0.5, warmth: 0.4, hp_hz: 280.0, length: 0.7,
                peak_db: -7.0,
            ),
            pad!("Snare", SnarePunch, 38;
                freq: 200.0, decay: 0.24, tone: 0.6, body: 0.55,
                noise: 0.9, noise_decay: 0.12, drive: 0.65, warmth: 0.45,
                length: 0.6, peak_db: -2.5,
            ),
            pad!("Clap Metal", Clap, 39;
                freq: 1450.0, decay: 0.22, tone: 0.75, body: 0.6,
                drive: 0.55, warmth: 0.4, length: 0.7, peak_db: -5.0,
            ),
            pad!("Snare Trash", SnarePunch, 40;
                freq: 275.0, decay: 0.18, tone: 0.78, body: 0.4,
                noise: 1.0, noise_decay: 0.09, drive: 0.8, warmth: 0.4,
                length: 0.5, peak_db: -4.0,
            ),
            pad!("Pipe Low", PercMetal, 41;
                freq: 148.0, decay: 0.8, tone: 0.45, body: 0.8,
                drive: 0.45, warmth: 0.5, length: 1.4, peak_db: -6.0,
            ),
            pad!("Closed Hat", HatMetal, 42;
                choke: 1, freq: 350.0, decay: 0.04, tone: 0.3,
                body: 0.8, noise: 0.2, drive: 0.45, warmth: 0.3,
                length: 0.25, peak_db: -10.0,
            ),
            pad!("Pipe Mid", PercMetal, 43;
                freq: 224.0, decay: 0.65, tone: 0.5, body: 0.8,
                drive: 0.45, warmth: 0.5, length: 1.2, peak_db: -6.0,
            ),
            pad!("Pedal Hat", HatMetal, 44;
                choke: 1, freq: 350.0, decay: 0.025, tone: 0.28,
                body: 0.75, noise: 0.18, drive: 0.4, warmth: 0.3,
                length: 0.2, peak_db: -13.0,
            ),
            pad!("Pipe Hi", PercMetal, 45;
                freq: 336.0, decay: 0.5, tone: 0.58, body: 0.8,
                drive: 0.45, warmth: 0.5, length: 1.0, peak_db: -6.0,
            ),
            pad!("Open Hat", HatMetal, 46;
                choke: 1, freq: 350.0, decay: 0.42, tone: 0.32,
                body: 0.8, noise: 0.25, drive: 0.45, warmth: 0.3,
                length: 1.0, peak_db: -9.0,
            ),
            pad!("Scrap", Block, 47;
                freq: 1650.0, decay: 0.07, tone: 0.85, body: 0.8,
                drive: 0.6, warmth: 0.35, hp_hz: 500.0, length: 0.3,
                peak_db: -9.0,
            ),
            pad!("Plate", Cymbal, 48;
                freq: 240.0, decay: 1.4, tone: 0.3, body: 0.7,
                noise: 0.2, drive: 0.4, warmth: 0.4, length: 2.0,
                peak_db: -8.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 320.0, decay: 2.4, tone: 0.5, body: 0.6,
                noise: 0.45, drive: 0.35, warmth: 0.35, length: 3.0,
                peak_db: -7.0,
            ),
            pad!("Impact", Zap, 50;
                freq: 60.0, decay: 0.5, pitch_amt: 5.0, pitch_decay: 0.06,
                tone: 0.6, body: 0.8, drive: 0.7, warmth: 0.5,
                length: 1.0, peak_db: -4.0,
            ),
            pad!("Ride Bell", PercMetal, 51;
                freq: 760.0, decay: 0.7, tone: 0.66, body: 0.6,
                drive: 0.3, warmth: 0.35, hp_hz: 350.0, length: 1.2,
                peak_db: -10.0,
            ),
        ],
    }
}

fn terra() -> Kit {
    Kit {
        id: "terra".into(),
        name: "Terra".into(),
        blurb: "hand percussion · congas, bongos, wood and shakers".into(),
        swing: 0.1,
        humanize: 0.2,
        fx_space: 0.9,
        fx_drive: 0.6,
        fx_tape: false,
        pads: vec![
            pad!("Cajon Bass", KickAcoustic, 36;
                freq: 68.0, decay: 0.32, pitch_amt: 0.5, pitch_decay: 0.02,
                tone: 0.4, body: 0.7, click: 0.45, drive: 0.2,
                warmth: 0.6, room: 0.2, room_size: 0.35, width: 0.5,
                drift: 0.3, length: 0.8, peak_db: -2.0,
            ),
            pad!("Clave", Block, 37;
                freq: 2400.0, decay: 0.05, tone: 0.3, body: 0.45,
                drive: 0.15, warmth: 0.5, room: 0.16, width: 0.6,
                pan: -0.25, drift: 0.4, length: 0.3, peak_db: -8.0,
            ),
            pad!("Cajon Slap", SnareAcoustic, 38;
                freq: 230.0, decay: 0.2, tone: 0.55, body: 0.5,
                noise: 0.55, noise_decay: 0.09, click: 0.6, drive: 0.22,
                warmth: 0.55, room: 0.22, room_size: 0.35, width: 0.6,
                drift: 0.3, length: 0.6, peak_db: -3.0,
            ),
            pad!("Clap", Clap, 39;
                freq: 980.0, decay: 0.18, tone: 0.4, body: 0.5,
                drive: 0.15, warmth: 0.5, room: 0.26, room_size: 0.45,
                width: 0.85, drift: 0.6, length: 0.7, peak_db: -5.0,
            ),
            pad!("Tabla", Conga, 40;
                freq: 290.0, decay: 0.4, tone: 0.55, body: 0.75,
                click: 0.45, drive: 0.18, warmth: 0.5, room: 0.18,
                width: 0.6, pan: 0.2, drift: 0.35, length: 0.9,
                peak_db: -4.0,
            ),
            pad!("Conga Low", Conga, 41;
                freq: 148.0, decay: 0.44, tone: 0.32, body: 0.5,
                click: 0.3, drive: 0.2, warmth: 0.6, room: 0.2,
                room_size: 0.4, width: 0.7, pan: -0.3, drift: 0.3,
                length: 1.0, peak_db: -4.0,
            ),
            pad!("Shaker", Shaker, 42;
                freq: 5400.0, decay: 0.085, tone: 0.5, body: 0.85,
                click: 0.55, drive: 0.1, warmth: 0.4, room: 0.12,
                width: 0.7, pan: 0.3, drift: 0.6, length: 0.3,
                peak_db: -10.0,
            ),
            pad!("Conga Mid", Conga, 43;
                freq: 208.0, decay: 0.38, tone: 0.38, body: 0.5,
                click: 0.32, drive: 0.2, warmth: 0.6, room: 0.2,
                room_size: 0.4, width: 0.7, pan: -0.1, drift: 0.3,
                length: 0.9, peak_db: -4.0,
            ),
            pad!("Cabasa", Shaker, 44;
                freq: 6600.0, decay: 0.055, tone: 0.6, body: 0.95,
                click: 0.7, drive: 0.1, warmth: 0.35, room: 0.1,
                width: 0.7, pan: 0.4, drift: 0.6, length: 0.25,
                peak_db: -11.0,
            ),
            pad!("Bongo Low", Conga, 45;
                freq: 330.0, decay: 0.22, tone: 0.5, body: 0.45,
                click: 0.5, drive: 0.2, warmth: 0.55, room: 0.18,
                width: 0.7, pan: 0.15, drift: 0.35, length: 0.55,
                peak_db: -5.0,
            ),
            pad!("Tambourine", Shaker, 46;
                freq: 7600.0, decay: 0.22, tone: 0.72, body: 0.9,
                click: 0.85, drive: 0.1, warmth: 0.35, room: 0.18,
                width: 0.85, drift: 0.6, length: 0.6, peak_db: -9.0,
            ),
            pad!("Bongo Hi", Conga, 47;
                freq: 452.0, decay: 0.18, tone: 0.56, body: 0.45,
                click: 0.55, drive: 0.2, warmth: 0.55, room: 0.18,
                width: 0.7, pan: 0.35, drift: 0.35, length: 0.5,
                peak_db: -5.0,
            ),
            pad!("Woodblock", Block, 48;
                freq: 1750.0, decay: 0.06, tone: 0.45, body: 0.5,
                drive: 0.15, warmth: 0.5, room: 0.16, width: 0.6,
                pan: -0.35, drift: 0.4, length: 0.3, peak_db: -8.0,
            ),
            pad!("Triangle", PercMetal, 49;
                freq: 2100.0, decay: 1.6, tone: 0.8, body: 0.55,
                drive: 0.08, warmth: 0.3, room: 0.16, width: 0.8,
                pan: 0.45, drift: 0.5, length: 2.2, peak_db: -11.0,
            ),
            pad!("Conga Hi", Conga, 50;
                freq: 268.0, decay: 0.32, tone: 0.45, body: 0.5,
                click: 0.35, drive: 0.2, warmth: 0.6, room: 0.2,
                room_size: 0.4, width: 0.7, pan: 0.1, drift: 0.3,
                length: 0.8, peak_db: -4.0,
            ),
            pad!("Agogo", Cowbell, 51;
                freq: 720.0, decay: 0.3, tone: 0.55, body: 0.5,
                click: 0.3, drive: 0.2, warmth: 0.45, room: 0.16,
                width: 0.6, pan: -0.2, drift: 0.35, length: 0.7,
                peak_db: -9.0,
            ),
        ],
    }
}

fn aether() -> Kit {
    Kit {
        id: "aether".into(),
        name: "Aether".into(),
        blurb: "ambient & cinematic · soft, spacious, long tails".into(),
        swing: 0.0,
        humanize: 0.18,
        fx_space: 1.6,
        fx_drive: 0.6,
        fx_tape: false,
        pads: vec![
            pad!("Deep Kick", KickAnalog, 36;
                freq: 42.0, decay: 1.3, pitch_amt: 1.0, pitch_decay: 0.06,
                tone: 0.12, body: 0.9, click: 0.1, drive: 0.15,
                warmth: 0.7, lp_hz: 3200.0, room: 0.3, room_size: 0.7,
                room_decay: 0.6, room_damp: 0.7, width: 0.8, drift: 0.3,
                length: 3.0, peak_db: -2.0,
            ),
            pad!("Wood Tap", Block, 37;
                freq: 1450.0, decay: 0.09, tone: 0.4, body: 0.4,
                drive: 0.1, warmth: 0.55, room: 0.5, room_size: 0.65,
                room_decay: 0.6, width: 0.9, drift: 0.5, length: 1.4,
                peak_db: -9.0,
            ),
            pad!("Soft Snare", SnareAcoustic, 38;
                freq: 172.0, decay: 0.42, tone: 0.4, body: 0.6,
                noise: 0.6, noise_decay: 0.22, click: 0.2, drive: 0.12,
                warmth: 0.6, lp_hz: 9000.0, room: 0.55, room_size: 0.75,
                room_decay: 0.65, room_damp: 0.5, width: 0.9, drift: 0.3,
                length: 2.4, peak_db: -3.0,
            ),
            pad!("Air Clap", Clap, 39;
                freq: 900.0, decay: 0.3, tone: 0.4, body: 0.6,
                drive: 0.1, warmth: 0.55, lp_hz: 8000.0, room: 0.6,
                room_size: 0.8, room_decay: 0.7, width: 1.0, drift: 0.6,
                length: 2.6, peak_db: -5.0,
            ),
            pad!("Rim Bloom", Rim, 40;
                freq: 420.0, decay: 0.09, tone: 0.5, body: 0.5,
                drive: 0.1, warmth: 0.5, room: 0.62, room_size: 0.8,
                room_decay: 0.7, width: 0.95, drift: 0.5, length: 2.4,
                peak_db: -7.0,
            ),
            pad!("Low Drum", Tom, 41;
                freq: 66.0, decay: 0.9, pitch_amt: 0.2, pitch_decay: 0.07,
                tone: 0.3, body: 0.7, noise: 0.25, noise_decay: 0.09,
                drive: 0.12, warmth: 0.6, lp_hz: 5000.0, room: 0.42,
                room_size: 0.7, room_decay: 0.6, width: 0.85, drift: 0.3,
                length: 2.6, peak_db: -4.0,
            ),
            pad!("Tick", HatNoise, 42;
                choke: 1, freq: 1600.0, decay: 0.045, tone: 0.6,
                body: 0.5, click: 0.3, drive: 0.08, warmth: 0.4,
                room: 0.4, room_size: 0.6, width: 0.9, drift: 0.5,
                length: 1.0, peak_db: -11.0,
            ),
            pad!("Mid Drum", Tom, 43;
                freq: 98.0, decay: 0.75, pitch_amt: 0.2, pitch_decay: 0.06,
                tone: 0.32, body: 0.7, noise: 0.25, noise_decay: 0.09,
                drive: 0.12, warmth: 0.6, lp_hz: 5500.0, room: 0.42,
                room_size: 0.7, room_decay: 0.6, width: 0.85, drift: 0.3,
                length: 2.4, peak_db: -4.0,
            ),
            pad!("Breath", Shaker, 44;
                choke: 1, freq: 3200.0, decay: 0.2, tone: 0.4,
                body: 0.5, click: 0.15, drive: 0.08, warmth: 0.45,
                lp_hz: 9000.0, room: 0.5, room_size: 0.7, width: 1.0,
                drift: 0.6, length: 1.6, peak_db: -12.0,
            ),
            pad!("Hi Drum", Tom, 45;
                freq: 142.0, decay: 0.62, pitch_amt: 0.2, pitch_decay: 0.055,
                tone: 0.34, body: 0.7, noise: 0.25, noise_decay: 0.09,
                drive: 0.12, warmth: 0.6, lp_hz: 6000.0, room: 0.42,
                room_size: 0.7, room_decay: 0.6, width: 0.85, drift: 0.3,
                length: 2.2, peak_db: -4.0,
            ),
            pad!("Wash", HatNoise, 46;
                choke: 1, freq: 1400.0, decay: 0.5, tone: 0.6,
                body: 0.5, click: 0.15, drive: 0.08, warmth: 0.4,
                room: 0.55, room_size: 0.75, room_decay: 0.7, width: 1.0,
                drift: 0.5, length: 2.4, peak_db: -10.0,
            ),
            pad!("Glass", PercMetal, 47;
                freq: 1180.0, decay: 1.5, tone: 0.72, body: 0.6,
                drive: 0.08, warmth: 0.35, room: 0.5, room_size: 0.75,
                room_decay: 0.7, width: 0.95, pan: 0.3, drift: 0.5,
                length: 3.4, peak_db: -9.0,
            ),
            pad!("Bell", PercMetal, 48;
                freq: 580.0, decay: 2.0, tone: 0.55, body: 0.7,
                drive: 0.1, warmth: 0.4, room: 0.45, room_size: 0.75,
                room_decay: 0.7, width: 0.9, pan: -0.3, drift: 0.5,
                length: 4.0, peak_db: -8.0,
            ),
            pad!("Swell", Cymbal, 49;
                freq: 260.0, decay: 3.2, tone: 0.4, body: 0.6,
                noise: 0.6, drive: 0.08, warmth: 0.4, lp_hz: 12000.0,
                room: 0.55, room_size: 0.85, room_decay: 0.8, width: 1.0,
                drift: 0.4, length: 4.5, peak_db: -8.0,
            ),
            pad!("Sub Drop", SubHit, 50;
                freq: 38.0, decay: 2.2, pitch_amt: 0.6, pitch_decay: 0.1,
                tone: 0.3, drive: 0.25, warmth: 0.6, length: 3.4,
                peak_db: -3.0,
            ),
            pad!("Shimmer", Cymbal, 51;
                freq: 520.0, decay: 2.2, tone: 0.78, body: 0.45,
                noise: 0.35, drive: 0.06, warmth: 0.3, room: 0.5,
                room_size: 0.8, room_decay: 0.75, width: 1.0, drift: 0.4,
                length: 3.4, peak_db: -11.0,
            ),
        ],
    }
}

fn brass_room() -> Kit {
    Kit {
        id: "brass-room".into(),
        name: "Brass Room".into(),
        blurb: "live rock kit · big bright room, panned toms, china".into(),
        swing: 0.0,
        humanize: 0.1,
        fx_space: 0.7,
        fx_drive: 0.8,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickAcoustic, 36;
                freq: 52.0, decay: 0.55, pitch_amt: 0.8, pitch_decay: 0.022,
                tone: 0.55, body: 0.7, click: 0.55, drive: 0.3,
                warmth: 0.55, room: 0.3, room_size: 0.7, room_decay: 0.35,
                room_damp: 0.35, width: 0.8, drift: 0.2, length: 1.4,
                peak_db: -1.5,
            ),
            pad!("Side Stick", Rim, 37;
                freq: 510.0, decay: 0.05, tone: 0.55, body: 0.5,
                drive: 0.2, warmth: 0.5, hp_hz: 240.0, room: 0.35,
                room_size: 0.7, room_decay: 0.35, width: 0.8, drift: 0.3,
                length: 0.9, peak_db: -9.0,
            ),
            pad!("Snare", SnareAcoustic, 38;
                freq: 194.0, decay: 0.42, tone: 0.62, body: 0.62,
                noise: 0.9, noise_decay: 0.22, click: 0.55, drive: 0.3,
                warmth: 0.5, room: 0.42, room_size: 0.75, room_decay: 0.4,
                room_damp: 0.3, width: 0.85, drift: 0.25, length: 1.6,
                peak_db: -2.5,
            ),
            pad!("Clap", Clap, 39;
                freq: 1100.0, decay: 0.22, tone: 0.55, body: 0.6,
                drive: 0.2, warmth: 0.5, room: 0.4, room_size: 0.7,
                room_decay: 0.35, width: 0.9, drift: 0.5, length: 1.2,
                peak_db: -4.5,
            ),
            pad!("Snare Rim", SnareAcoustic, 40;
                freq: 228.0, decay: 0.3, tone: 0.7, body: 0.55,
                noise: 0.95, noise_decay: 0.15, click: 0.7, drive: 0.35,
                warmth: 0.45, room: 0.4, room_size: 0.75, room_decay: 0.4,
                width: 0.85, drift: 0.25, length: 1.3, peak_db: -3.5,
            ),
            pad!("Floor Tom", Tom, 41;
                freq: 70.0, decay: 0.85, pitch_amt: 0.25, pitch_decay: 0.06,
                tone: 0.45, body: 0.7, noise: 0.35, noise_decay: 0.08,
                drive: 0.22, warmth: 0.55, room: 0.35, room_size: 0.75,
                room_decay: 0.4, width: 0.85, pan: -0.3, drift: 0.25,
                length: 2.0, peak_db: -4.5,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 1300.0, decay: 0.05, tone: 0.68,
                body: 0.55, click: 0.45, drive: 0.15, warmth: 0.35,
                room: 0.2, room_size: 0.6, width: 0.7, pan: 0.2,
                drift: 0.4, length: 0.5, peak_db: -10.0,
            ),
            pad!("Rack Tom Low", Tom, 43;
                freq: 98.0, decay: 0.7, pitch_amt: 0.25, pitch_decay: 0.055,
                tone: 0.47, body: 0.7, noise: 0.35, noise_decay: 0.08,
                drive: 0.22, warmth: 0.55, room: 0.35, room_size: 0.75,
                room_decay: 0.4, width: 0.85, pan: -0.1, drift: 0.25,
                length: 1.8, peak_db: -4.5,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 1250.0, decay: 0.035, tone: 0.6,
                body: 0.5, click: 0.4, drive: 0.12, warmth: 0.35,
                room: 0.18, room_size: 0.6, width: 0.7, pan: 0.2,
                drift: 0.4, length: 0.4, peak_db: -13.0,
            ),
            pad!("Rack Tom Hi", Tom, 45;
                freq: 136.0, decay: 0.6, pitch_amt: 0.25, pitch_decay: 0.05,
                tone: 0.5, body: 0.7, noise: 0.35, noise_decay: 0.08,
                drive: 0.22, warmth: 0.55, room: 0.35, room_size: 0.75,
                room_decay: 0.4, width: 0.85, pan: 0.15, drift: 0.25,
                length: 1.6, peak_db: -4.5,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 1300.0, decay: 0.45, tone: 0.72,
                body: 0.55, click: 0.4, drive: 0.15, warmth: 0.35,
                room: 0.25, room_size: 0.6, width: 0.7, pan: 0.2,
                drift: 0.4, length: 1.3, peak_db: -9.0,
            ),
            pad!("Cowbell", Cowbell, 47;
                freq: 560.0, decay: 0.28, tone: 0.5, body: 0.5,
                click: 0.35, drive: 0.2, warmth: 0.45, room: 0.3,
                room_size: 0.7, width: 0.8, drift: 0.3, length: 0.9,
                peak_db: -9.0,
            ),
            pad!("Tambourine", Shaker, 48;
                freq: 7400.0, decay: 0.2, tone: 0.72, body: 0.9,
                click: 0.85, drive: 0.1, warmth: 0.35, room: 0.3,
                room_size: 0.7, width: 0.85, pan: -0.25, drift: 0.6,
                length: 0.8, peak_db: -10.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 300.0, decay: 3.0, tone: 0.5, body: 0.62,
                noise: 0.55, drive: 0.1, warmth: 0.3, room: 0.3,
                room_size: 0.75, room_decay: 0.4, width: 0.9, pan: -0.35,
                drift: 0.4, length: 4.0, peak_db: -7.0,
            ),
            pad!("China", Cymbal, 50;
                freq: 380.0, decay: 1.8, tone: 0.35, body: 0.75,
                noise: 0.6, drive: 0.3, warmth: 0.3, room: 0.28,
                room_size: 0.7, width: 0.9, pan: 0.4, drift: 0.4,
                length: 2.6, peak_db: -8.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 410.0, decay: 1.7, tone: 0.82, body: 0.45,
                noise: 0.3, drive: 0.08, warmth: 0.3, room: 0.22,
                room_size: 0.7, width: 0.8, pan: 0.35, drift: 0.4,
                length: 2.4, peak_db: -10.0,
            ),
        ],
    }
}

fn breakline() -> Kit {
    Kit {
        id: "breakline".into(),
        name: "Breakline".into(),
        blurb: "jungle & breakbeat · tuned-up 12-bit break, ghosts and flams".into(),
        swing: 0.0,
        humanize: 0.08,
        fx_space: 0.8,
        fx_drive: 1.1,
        fx_tape: true,
        pads: vec![
            pad!("Kick", KickAcoustic, 36;
                freq: 54.0, decay: 0.32, pitch_amt: 0.9, pitch_decay: 0.018,
                tone: 0.6, body: 0.5, click: 0.6, drive: 0.4,
                warmth: 0.55, bits: 12.0, crush_hz: 32000.0, hp_hz: 35.0,
                room: 0.15, room_size: 0.35, room_decay: 0.12, width: 0.6,
                drift: 0.2, length: 0.7, peak_db: -1.5,
            ),
            pad!("Ghost Snare", SnareAcoustic, 37;
                freq: 250.0, decay: 0.12, tone: 0.6, body: 0.4,
                noise: 0.8, noise_decay: 0.06, click: 0.3, drive: 0.35,
                warmth: 0.5, bits: 12.0, crush_hz: 32000.0, hp_hz: 120.0,
                drift: 0.4, length: 0.35, peak_db: -9.0,
            ),
            pad!("Snare", SnareAcoustic, 38;
                freq: 238.0, decay: 0.26, tone: 0.72, body: 0.55,
                noise: 0.95, noise_decay: 0.13, click: 0.7, drive: 0.45,
                warmth: 0.5, bits: 12.0, crush_hz: 32000.0, room: 0.22,
                room_size: 0.4, room_decay: 0.15, width: 0.7, drift: 0.25,
                length: 0.7, peak_db: -2.0,
            ),
            pad!("Clap", Clap, 39;
                freq: 1250.0, decay: 0.16, tone: 0.62, body: 0.45,
                drive: 0.3, warmth: 0.45, bits: 12.0, crush_hz: 32000.0,
                room: 0.18, width: 0.7, drift: 0.5, length: 0.5,
                peak_db: -5.0,
            ),
            pad!("Snare Crack", SnarePunch, 40;
                freq: 290.0, decay: 0.14, tone: 0.8, body: 0.35,
                noise: 1.0, noise_decay: 0.07, drive: 0.5, warmth: 0.4,
                bits: 12.0, crush_hz: 32000.0, hp_hz: 160.0, drift: 0.3,
                length: 0.4, peak_db: -4.0,
            ),
            pad!("Tom Low", Tom, 41;
                freq: 104.0, decay: 0.36, pitch_amt: 0.35, pitch_decay: 0.035,
                tone: 0.5, body: 0.5, noise: 0.3, noise_decay: 0.05,
                drive: 0.3, warmth: 0.5, bits: 12.0, crush_hz: 32000.0,
                room: 0.18, width: 0.6, drift: 0.3, length: 0.8,
                peak_db: -5.0,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 1500.0, decay: 0.035, tone: 0.7,
                body: 0.5, click: 0.5, drive: 0.25, warmth: 0.35,
                bits: 12.0, crush_hz: 32000.0, drift: 0.5, length: 0.2,
                peak_db: -10.0,
            ),
            pad!("Tom Mid", Tom, 43;
                freq: 140.0, decay: 0.3, pitch_amt: 0.35, pitch_decay: 0.032,
                tone: 0.5, body: 0.5, noise: 0.3, noise_decay: 0.05,
                drive: 0.3, warmth: 0.5, bits: 12.0, crush_hz: 32000.0,
                room: 0.18, width: 0.6, drift: 0.3, length: 0.7,
                peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 1450.0, decay: 0.025, tone: 0.65,
                body: 0.45, click: 0.45, drive: 0.22, warmth: 0.35,
                bits: 12.0, crush_hz: 32000.0, drift: 0.5, length: 0.15,
                peak_db: -13.0,
            ),
            pad!("Tom Hi", Tom, 45;
                freq: 186.0, decay: 0.26, pitch_amt: 0.35, pitch_decay: 0.03,
                tone: 0.5, body: 0.5, noise: 0.3, noise_decay: 0.05,
                drive: 0.3, warmth: 0.5, bits: 12.0, crush_hz: 32000.0,
                room: 0.18, width: 0.6, drift: 0.3, length: 0.6,
                peak_db: -5.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 1500.0, decay: 0.28, tone: 0.72,
                body: 0.5, click: 0.45, drive: 0.25, warmth: 0.35,
                bits: 12.0, crush_hz: 32000.0, drift: 0.5, length: 0.7,
                peak_db: -9.0,
            ),
            pad!("Rim", Rim, 47;
                freq: 560.0, decay: 0.035, tone: 0.65, body: 0.5,
                drive: 0.35, warmth: 0.45, bits: 12.0, crush_hz: 32000.0,
                hp_hz: 300.0, drift: 0.3, length: 0.2, peak_db: -9.0,
            ),
            pad!("Shaker", Shaker, 48;
                freq: 5800.0, decay: 0.07, tone: 0.55, body: 0.85,
                click: 0.6, drive: 0.15, warmth: 0.4, bits: 12.0,
                crush_hz: 32000.0, drift: 0.6, length: 0.25, peak_db: -12.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 330.0, decay: 1.6, tone: 0.55, body: 0.55,
                noise: 0.5, drive: 0.25, warmth: 0.35, bits: 12.0,
                crush_hz: 32000.0, drift: 0.4, length: 2.2, peak_db: -8.0,
            ),
            pad!("Snare Flam", SnareAcoustic, 50;
                freq: 262.0, decay: 0.2, tone: 0.7, body: 0.5,
                noise: 0.9, noise_decay: 0.1, click: 0.8, drive: 0.4,
                warmth: 0.45, bits: 12.0, crush_hz: 32000.0, room: 0.18,
                width: 0.7, drift: 0.4, length: 0.5, peak_db: -5.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 440.0, decay: 0.9, tone: 0.8, body: 0.4,
                noise: 0.25, drive: 0.15, warmth: 0.3, bits: 12.0,
                crush_hz: 32000.0, drift: 0.4, length: 1.3, peak_db: -11.0,
            ),
        ],
    }
}

fn bunker() -> Kit {
    Kit {
        id: "bunker".into(),
        name: "Bunker".into(),
        blurb: "warehouse techno · driven kick, rumble, concrete clap".into(),
        swing: 0.0,
        humanize: 0.02,
        fx_space: 1.2,
        fx_drive: 1.3,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickAnalog, 36;
                freq: 48.0, decay: 0.75, pitch_amt: 2.0, pitch_decay: 0.025,
                tone: 0.3, body: 0.8, click: 0.4, drive: 0.55,
                warmth: 0.55, hp_hz: 28.0, drift: 0.15, length: 1.2,
                peak_db: -1.5,
            ),
            pad!("Rumble", KickAnalog, 37;
                freq: 44.0, decay: 1.6, pitch_amt: 0.6, pitch_decay: 0.05,
                tone: 0.1, body: 0.95, click: 0.05, drive: 0.5,
                warmth: 0.7, lp_hz: 900.0, room: 0.45, room_size: 0.8,
                room_decay: 0.6, room_damp: 0.85, width: 0.6, drift: 0.2,
                length: 2.6, peak_db: -4.0,
            ),
            pad!("Snare", SnarePunch, 38;
                freq: 185.0, decay: 0.22, tone: 0.5, body: 0.5,
                noise: 0.9, noise_decay: 0.12, drive: 0.55, warmth: 0.45,
                room: 0.25, room_size: 0.6, room_decay: 0.3, room_damp: 0.6,
                width: 0.7, drift: 0.2, length: 0.9, peak_db: -3.0,
            ),
            pad!("Clap", Clap, 39;
                freq: 1050.0, decay: 0.3, tone: 0.55, body: 0.7,
                drive: 0.6, warmth: 0.45, room: 0.35, room_size: 0.7,
                room_decay: 0.45, room_damp: 0.5, width: 0.85, drift: 0.5,
                length: 1.3, peak_db: -4.0,
            ),
            pad!("Snare Noise", SnarePunch, 40;
                freq: 240.0, decay: 0.12, tone: 0.85, body: 0.2,
                noise: 1.0, noise_decay: 0.08, drive: 0.5, warmth: 0.35,
                hp_hz: 400.0, drift: 0.2, length: 0.4, peak_db: -6.0,
            ),
            pad!("Tom Low", Tom, 41;
                freq: 82.0, decay: 0.45, pitch_amt: 0.9, pitch_decay: 0.03,
                tone: 0.3, body: 0.35, noise: 0.08, noise_decay: 0.03,
                drive: 0.45, warmth: 0.5, drift: 0.2, length: 0.9,
                peak_db: -5.0,
            ),
            pad!("Closed Hat", HatMetal, 42;
                choke: 1, freq: 360.0, decay: 0.04, tone: 0.55,
                body: 0.7, noise: 0.45, drive: 0.35, warmth: 0.25,
                hp_hz: 5000.0, drift: 0.3, length: 0.25, peak_db: -10.0,
            ),
            pad!("Tom Mid", Tom, 43;
                freq: 116.0, decay: 0.38, pitch_amt: 0.9, pitch_decay: 0.028,
                tone: 0.3, body: 0.35, noise: 0.08, noise_decay: 0.03,
                drive: 0.45, warmth: 0.5, drift: 0.2, length: 0.8,
                peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatMetal, 44;
                choke: 1, freq: 360.0, decay: 0.025, tone: 0.5,
                body: 0.65, noise: 0.4, drive: 0.3, warmth: 0.25,
                hp_hz: 5000.0, drift: 0.3, length: 0.18, peak_db: -13.0,
            ),
            pad!("Tom Hi", Tom, 45;
                freq: 158.0, decay: 0.32, pitch_amt: 0.9, pitch_decay: 0.025,
                tone: 0.3, body: 0.35, noise: 0.08, noise_decay: 0.03,
                drive: 0.45, warmth: 0.5, drift: 0.2, length: 0.7,
                peak_db: -5.0,
            ),
            pad!("Open Hat", HatMetal, 46;
                choke: 1, freq: 360.0, decay: 0.36, tone: 0.6,
                body: 0.75, noise: 0.5, drive: 0.35, warmth: 0.25,
                hp_hz: 4000.0, drift: 0.3, length: 0.9, peak_db: -9.0,
            ),
            pad!("Rim Echo", Rim, 47;
                freq: 620.0, decay: 0.035, tone: 0.7, body: 0.55,
                drive: 0.5, warmth: 0.35, hp_hz: 350.0, room: 0.3,
                room_size: 0.7, room_decay: 0.4, width: 0.8, drift: 0.3,
                length: 0.8, peak_db: -8.0,
            ),
            pad!("Metal Hit", PercMetal, 48;
                freq: 410.0, decay: 0.4, tone: 0.62, body: 0.7,
                drive: 0.45, warmth: 0.35, hp_hz: 300.0, room: 0.2,
                width: 0.7, drift: 0.3, length: 0.9, peak_db: -9.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 330.0, decay: 2.0, tone: 0.45, body: 0.65,
                noise: 0.6, drive: 0.4, warmth: 0.3, hp_hz: 600.0,
                drift: 0.3, length: 2.6, peak_db: -8.0,
            ),
            pad!("Blip Low", Zap, 50;
                freq: 95.0, decay: 0.18, pitch_amt: 6.0, pitch_decay: 0.03,
                tone: 0.5, body: 0.6, drive: 0.55, warmth: 0.4,
                length: 0.45, peak_db: -6.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 470.0, decay: 0.8, tone: 0.85, body: 0.45,
                noise: 0.3, drive: 0.25, warmth: 0.25, hp_hz: 800.0,
                drift: 0.3, length: 1.2, peak_db: -11.0,
            ),
        ],
    }
}

fn pixel() -> Kit {
    Kit {
        id: "pixel".into(),
        name: "Pixel".into(),
        blurb: "minimal & micro-house · short clicks, blips and ticks".into(),
        swing: 0.08,
        humanize: 0.03,
        fx_space: 0.8,
        fx_drive: 0.7,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickPunch, 36;
                freq: 52.0, decay: 0.22, pitch_amt: 2.2, pitch_decay: 0.008,
                tone: 0.7, body: 0.3, click: 0.75, drive: 0.2,
                warmth: 0.4, hp_hz: 32.0, length: 0.45, peak_db: -1.5,
            ),
            pad!("Click", Block, 37;
                freq: 3200.0, decay: 0.012, tone: 0.6, body: 0.3,
                drive: 0.1, warmth: 0.3, hp_hz: 800.0, length: 0.08,
                peak_db: -10.0,
            ),
            pad!("Snare", SnarePunch, 38;
                freq: 230.0, decay: 0.12, tone: 0.72, body: 0.3,
                noise: 0.9, noise_decay: 0.06, drive: 0.2, warmth: 0.35,
                hp_hz: 180.0, length: 0.3, peak_db: -3.0,
            ),
            pad!("Clap", Clap, 39;
                freq: 1400.0, decay: 0.12, tone: 0.72, body: 0.3,
                drive: 0.15, warmth: 0.35, hp_hz: 400.0, room: 0.2,
                room_size: 0.3, room_decay: 0.1, width: 0.9, drift: 0.4,
                length: 0.4, peak_db: -5.0,
            ),
            pad!("Tick Snare", Rim, 40;
                freq: 820.0, decay: 0.025, tone: 0.8, body: 0.6,
                drive: 0.2, warmth: 0.3, hp_hz: 500.0, length: 0.15,
                peak_db: -7.0,
            ),
            pad!("Blip Low", Zap, 41;
                freq: 160.0, decay: 0.06, pitch_amt: 3.0, pitch_decay: 0.01,
                tone: 0.3, body: 0.4, drive: 0.1, warmth: 0.35,
                length: 0.2, peak_db: -6.0,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 2000.0, decay: 0.02, tone: 0.75,
                body: 0.4, click: 0.5, drive: 0.1, warmth: 0.25,
                hp_hz: 6000.0, length: 0.12, peak_db: -11.0,
            ),
            pad!("Blip Mid", Zap, 43;
                freq: 260.0, decay: 0.05, pitch_amt: 3.0, pitch_decay: 0.008,
                tone: 0.3, body: 0.4, drive: 0.1, warmth: 0.35,
                length: 0.18, peak_db: -7.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 1900.0, decay: 0.014, tone: 0.7,
                body: 0.4, click: 0.45, drive: 0.1, warmth: 0.25,
                hp_hz: 6000.0, length: 0.1, peak_db: -14.0,
            ),
            pad!("Blip Hi", Zap, 45;
                freq: 420.0, decay: 0.04, pitch_amt: 3.0, pitch_decay: 0.006,
                tone: 0.3, body: 0.4, drive: 0.1, warmth: 0.35,
                length: 0.15, peak_db: -8.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 2000.0, decay: 0.16, tone: 0.78,
                body: 0.45, click: 0.4, drive: 0.1, warmth: 0.25,
                hp_hz: 5000.0, length: 0.4, peak_db: -10.0,
            ),
            pad!("Wood", Block, 47;
                freq: 1900.0, decay: 0.03, tone: 0.5, body: 0.4,
                drive: 0.1, warmth: 0.4, room: 0.2, room_size: 0.3,
                width: 0.9, pan: -0.4, drift: 0.4, length: 0.3,
                peak_db: -9.0,
            ),
            pad!("Glass Tick", PercMetal, 48;
                freq: 1850.0, decay: 0.12, tone: 0.75, body: 0.5,
                drive: 0.08, warmth: 0.3, hp_hz: 600.0, pan: 0.4,
                drift: 0.4, length: 0.35, peak_db: -11.0,
            ),
            pad!("Noise Burst", Cymbal, 49;
                freq: 400.0, decay: 0.6, tone: 0.6, body: 0.4,
                noise: 0.7, drive: 0.1, warmth: 0.25, hp_hz: 2000.0,
                length: 0.9, peak_db: -10.0,
            ),
            pad!("Dot Bell", PercMetal, 50;
                freq: 880.0, decay: 0.35, tone: 0.6, body: 0.55,
                drive: 0.08, warmth: 0.3, hp_hz: 400.0, room: 0.25,
                room_size: 0.4, width: 0.9, drift: 0.3, length: 0.9,
                peak_db: -10.0,
            ),
            pad!("Ping", Cymbal, 51;
                freq: 560.0, decay: 0.5, tone: 0.9, body: 0.35,
                noise: 0.15, drive: 0.05, warmth: 0.25, hp_hz: 1200.0,
                length: 0.8, peak_db: -12.0,
            ),
        ],
    }
}

fn velvet() -> Kit {
    Kit {
        id: "velvet".into(),
        name: "Velvet".into(),
        blurb: "jazz brushes · sweeps and taps, soft kick, singing ride".into(),
        swing: 0.33,
        humanize: 0.18,
        fx_space: 0.8,
        fx_drive: 0.6,
        fx_tape: true,
        pads: vec![
            pad!("Kick", KickAcoustic, 36;
                freq: 52.0, decay: 0.4, pitch_amt: 0.4, pitch_decay: 0.03,
                tone: 0.3, body: 0.7, click: 0.2, drive: 0.1,
                warmth: 0.65, lp_hz: 7000.0, room: 0.25, room_size: 0.45,
                room_decay: 0.25, room_damp: 0.6, width: 0.6, drift: 0.25,
                length: 1.2, peak_db: -3.0,
            ),
            pad!("Cross Stick", Rim, 37;
                freq: 480.0, decay: 0.06, tone: 0.45, body: 0.55,
                drive: 0.1, warmth: 0.55, hp_hz: 220.0, room: 0.25,
                room_size: 0.45, width: 0.7, drift: 0.3, length: 0.6,
                peak_db: -8.0,
            ),
            pad!("Brush Snare", SnareAcoustic, 38;
                freq: 200.0, decay: 0.3, tone: 0.3, body: 0.35,
                noise: 0.95, noise_decay: 0.28, click: 0.1, drive: 0.08,
                warmth: 0.6, lp_hz: 9000.0, room: 0.3, room_size: 0.45,
                room_decay: 0.25, width: 0.7, drift: 0.4, length: 1.0,
                peak_db: -4.0,
            ),
            pad!("Brush Sweep", Shaker, 39;
                freq: 3800.0, decay: 0.22, tone: 0.35, body: 0.6,
                click: 0.1, drive: 0.05, warmth: 0.5, lp_hz: 8000.0,
                room: 0.3, room_size: 0.45, width: 0.8, drift: 0.6,
                length: 0.9, peak_db: -9.0,
            ),
            pad!("Brush Slap", SnareAcoustic, 40;
                freq: 220.0, decay: 0.2, tone: 0.4, body: 0.45,
                noise: 0.9, noise_decay: 0.12, click: 0.35, drive: 0.1,
                warmth: 0.55, lp_hz: 10000.0, room: 0.3, room_size: 0.45,
                width: 0.7, drift: 0.35, length: 0.8, peak_db: -5.0,
            ),
            pad!("Floor Tom", Tom, 41;
                freq: 82.0, decay: 0.8, pitch_amt: 0.15, pitch_decay: 0.06,
                tone: 0.3, body: 0.65, noise: 0.4, noise_decay: 0.1,
                drive: 0.08, warmth: 0.6, lp_hz: 6000.0, room: 0.3,
                room_size: 0.45, width: 0.7, pan: -0.25, drift: 0.3,
                length: 1.8, peak_db: -6.0,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 1150.0, decay: 0.06, tone: 0.5,
                body: 0.55, click: 0.25, drive: 0.05, warmth: 0.45,
                room: 0.2, room_size: 0.45, width: 0.6, pan: 0.25,
                drift: 0.5, length: 0.5, peak_db: -11.0,
            ),
            pad!("Rack Tom", Tom, 43;
                freq: 124.0, decay: 0.6, pitch_amt: 0.15, pitch_decay: 0.05,
                tone: 0.32, body: 0.65, noise: 0.4, noise_decay: 0.1,
                drive: 0.08, warmth: 0.6, lp_hz: 6500.0, room: 0.3,
                room_size: 0.45, width: 0.7, pan: 0.1, drift: 0.3,
                length: 1.5, peak_db: -6.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 1100.0, decay: 0.04, tone: 0.45,
                body: 0.5, click: 0.2, drive: 0.05, warmth: 0.45,
                room: 0.18, room_size: 0.45, width: 0.6, pan: 0.25,
                drift: 0.5, length: 0.4, peak_db: -13.0,
            ),
            pad!("Tom Hi", Tom, 45;
                freq: 168.0, decay: 0.5, pitch_amt: 0.15, pitch_decay: 0.045,
                tone: 0.34, body: 0.65, noise: 0.4, noise_decay: 0.1,
                drive: 0.08, warmth: 0.6, lp_hz: 7000.0, room: 0.3,
                room_size: 0.45, width: 0.7, pan: 0.2, drift: 0.3,
                length: 1.3, peak_db: -6.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 1150.0, decay: 0.4, tone: 0.55,
                body: 0.55, click: 0.2, drive: 0.05, warmth: 0.45,
                room: 0.22, room_size: 0.45, width: 0.6, pan: 0.25,
                drift: 0.5, length: 1.1, peak_db: -10.0,
            ),
            pad!("Brush Tap", SnareAcoustic, 47;
                freq: 205.0, decay: 0.1, tone: 0.3, body: 0.3,
                noise: 0.9, noise_decay: 0.06, click: 0.15, drive: 0.05,
                warmth: 0.6, lp_hz: 9000.0, room: 0.25, room_size: 0.45,
                width: 0.7, drift: 0.5, length: 0.5, peak_db: -10.0,
            ),
            pad!("Ride Bell", PercMetal, 48;
                freq: 700.0, decay: 0.9, tone: 0.62, body: 0.55,
                drive: 0.05, warmth: 0.35, hp_hz: 300.0, room: 0.25,
                room_size: 0.45, width: 0.7, pan: 0.35, drift: 0.3,
                length: 1.6, peak_db: -11.0,
            ),
            pad!("Sizzle", Cymbal, 49;
                freq: 300.0, decay: 3.2, tone: 0.62, body: 0.5,
                noise: 0.6, drive: 0.05, warmth: 0.35, room: 0.28,
                room_size: 0.5, width: 0.85, pan: -0.35, drift: 0.4,
                length: 4.0, peak_db: -9.0,
            ),
            pad!("Splash", Cymbal, 50;
                freq: 520.0, decay: 0.8, tone: 0.6, body: 0.45,
                noise: 0.5, drive: 0.05, warmth: 0.35, room: 0.25,
                room_size: 0.45, width: 0.8, pan: -0.2, drift: 0.4,
                length: 1.3, peak_db: -10.0,
            ),
            pad!("Jazz Ride", Cymbal, 51;
                freq: 380.0, decay: 2.4, tone: 0.85, body: 0.45,
                noise: 0.3, drive: 0.05, warmth: 0.35, room: 0.25,
                room_size: 0.5, width: 0.8, pan: 0.35, drift: 0.4,
                length: 3.2, peak_db: -9.0,
            ),
        ],
    }
}

fn circuit() -> Kit {
    Kit {
        id: "circuit".into(),
        name: "Circuit".into(),
        blurb: "electro box · snappy snare, sine toms, laser and clave".into(),
        swing: 0.0,
        humanize: 0.03,
        fx_space: 1.0,
        fx_drive: 1.0,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickAnalog, 36;
                freq: 51.0, decay: 0.4, pitch_amt: 1.4, pitch_decay: 0.018,
                tone: 0.3, body: 0.5, click: 0.35, drive: 0.3,
                warmth: 0.5, drift: 0.35, length: 0.8, peak_db: -1.5,
            ),
            pad!("Rim", Rim, 37;
                freq: 610.0, decay: 0.035, tone: 0.65, body: 0.5,
                drive: 0.3, warmth: 0.45, hp_hz: 300.0, drift: 0.35,
                length: 0.2, peak_db: -9.0,
            ),
            pad!("Snare", SnareAnalog, 38;
                freq: 260.0, decay: 0.16, tone: 0.72, body: 0.35,
                noise: 0.95, noise_decay: 0.08, click: 0.45, drive: 0.3,
                warmth: 0.45, hp_hz: 150.0, drift: 0.35, length: 0.4,
                peak_db: -2.5,
            ),
            pad!("Clap", Clap, 39;
                freq: 1300.0, decay: 0.16, tone: 0.65, body: 0.45,
                drive: 0.25, warmth: 0.45, drift: 0.5, length: 0.5,
                peak_db: -4.0,
            ),
            pad!("Snare Snap", SnareAnalog, 40;
                freq: 330.0, decay: 0.1, tone: 0.85, body: 0.25,
                noise: 1.0, noise_decay: 0.05, click: 0.55, drive: 0.3,
                warmth: 0.4, hp_hz: 200.0, drift: 0.35, length: 0.3,
                peak_db: -4.0,
            ),
            pad!("Tom Low", Tom, 41;
                freq: 110.0, decay: 0.3, pitch_amt: 0.7, pitch_decay: 0.025,
                tone: 0.3, body: 0.2, noise: 0.05, noise_decay: 0.02,
                drive: 0.3, warmth: 0.5, drift: 0.35, length: 0.6,
                peak_db: -5.0,
            ),
            pad!("Closed Hat", HatMetal, 42;
                choke: 1, freq: 470.0, decay: 0.025, tone: 0.3,
                body: 0.8, noise: 0.15, drive: 0.25, warmth: 0.3,
                hp_hz: 6000.0, drift: 0.35, length: 0.15, peak_db: -10.0,
            ),
            pad!("Tom Mid", Tom, 43;
                freq: 150.0, decay: 0.26, pitch_amt: 0.7, pitch_decay: 0.022,
                tone: 0.3, body: 0.2, noise: 0.05, noise_decay: 0.02,
                drive: 0.3, warmth: 0.5, drift: 0.35, length: 0.55,
                peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatMetal, 44;
                choke: 1, freq: 470.0, decay: 0.018, tone: 0.28,
                body: 0.75, noise: 0.12, drive: 0.22, warmth: 0.3,
                hp_hz: 6000.0, drift: 0.35, length: 0.12, peak_db: -13.0,
            ),
            pad!("Tom Hi", Tom, 45;
                freq: 205.0, decay: 0.22, pitch_amt: 0.7, pitch_decay: 0.02,
                tone: 0.3, body: 0.2, noise: 0.05, noise_decay: 0.02,
                drive: 0.3, warmth: 0.5, drift: 0.35, length: 0.5,
                peak_db: -5.0,
            ),
            pad!("Open Hat", HatMetal, 46;
                choke: 1, freq: 470.0, decay: 0.22, tone: 0.35,
                body: 0.8, noise: 0.2, drive: 0.25, warmth: 0.3,
                hp_hz: 5000.0, drift: 0.35, length: 0.6, peak_db: -9.0,
            ),
            pad!("Laser", Zap, 47;
                freq: 140.0, decay: 0.09, pitch_amt: 8.0, pitch_decay: 0.012,
                tone: 0.2, body: 0.5, drive: 0.3, warmth: 0.4,
                length: 0.3, peak_db: -7.0,
            ),
            pad!("Cowbell", Cowbell, 48;
                freq: 590.0, decay: 0.24, tone: 0.5, body: 0.45,
                click: 0.3, drive: 0.28, warmth: 0.45, drift: 0.35,
                length: 0.5, peak_db: -9.0,
            ),
            pad!("Cymbal", Cymbal, 49;
                freq: 360.0, decay: 1.2, tone: 0.5, body: 0.6,
                noise: 0.5, drive: 0.2, warmth: 0.3, hp_hz: 1500.0,
                drift: 0.35, length: 1.8, peak_db: -9.0,
            ),
            pad!("Clave", Block, 50;
                freq: 2500.0, decay: 0.045, tone: 0.35, body: 0.4,
                drive: 0.2, warmth: 0.45, drift: 0.35, length: 0.25,
                peak_db: -9.0,
            ),
            pad!("Metal Ride", Cymbal, 51;
                freq: 520.0, decay: 0.7, tone: 0.3, body: 0.85,
                noise: 0.1, drive: 0.2, warmth: 0.3, hp_hz: 1500.0,
                drift: 0.35, length: 1.1, peak_db: -11.0,
            ),
        ],
    }
}

fn yard() -> Kit {
    Kit {
        id: "yard".into(),
        name: "Yard".into(),
        blurb: "dub & reggae · rimshot in a long room, dropping toms, siren".into(),
        swing: 0.1,
        humanize: 0.12,
        fx_space: 1.3,
        fx_drive: 0.9,
        fx_tape: true,
        pads: vec![
            pad!("Kick", KickAcoustic, 36;
                freq: 50.0, decay: 0.6, pitch_amt: 0.5, pitch_decay: 0.03,
                tone: 0.25, body: 0.8, click: 0.3, drive: 0.3,
                warmth: 0.75, lp_hz: 4500.0, room: 0.18, room_size: 0.4,
                room_damp: 0.8, width: 0.5, drift: 0.25, length: 1.4,
                peak_db: -1.5,
            ),
            pad!("Rimshot", Rim, 37;
                freq: 540.0, decay: 0.06, tone: 0.6, body: 0.6,
                drive: 0.3, warmth: 0.6, hp_hz: 250.0, room: 0.45,
                room_size: 0.75, room_decay: 0.6, room_damp: 0.45, width: 0.9,
                drift: 0.3, length: 1.8, peak_db: -5.0,
            ),
            pad!("Snare", SnareAcoustic, 38;
                freq: 225.0, decay: 0.26, tone: 0.6, body: 0.65,
                noise: 0.7, noise_decay: 0.12, click: 0.6, drive: 0.35,
                warmth: 0.65, room: 0.4, room_size: 0.75, room_decay: 0.55,
                room_damp: 0.45, width: 0.9, drift: 0.3, length: 1.8,
                peak_db: -2.5,
            ),
            pad!("Clap", Clap, 39;
                freq: 1000.0, decay: 0.2, tone: 0.45, body: 0.55,
                drive: 0.25, warmth: 0.6, room: 0.4, room_size: 0.75,
                room_decay: 0.55, width: 0.9, drift: 0.5, length: 1.5,
                peak_db: -5.0,
            ),
            pad!("Snare Dub", SnareAcoustic, 40;
                freq: 250.0, decay: 0.2, tone: 0.65, body: 0.6,
                noise: 0.8, noise_decay: 0.1, click: 0.7, drive: 0.4,
                warmth: 0.6, hp_hz: 200.0, room: 0.6, room_size: 0.85,
                room_decay: 0.8, room_damp: 0.35, width: 1.0, drift: 0.3,
                length: 3.0, peak_db: -4.0,
            ),
            pad!("Tom Low", Tom, 41;
                freq: 90.0, decay: 0.5, pitch_amt: 1.0, pitch_decay: 0.05,
                tone: 0.35, body: 0.6, noise: 0.2, noise_decay: 0.05,
                drive: 0.3, warmth: 0.65, room: 0.35, room_size: 0.7,
                room_decay: 0.5, width: 0.85, pan: -0.3, drift: 0.3,
                length: 1.6, peak_db: -5.0,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 950.0, decay: 0.05, tone: 0.45,
                body: 0.55, click: 0.35, drive: 0.2, warmth: 0.55,
                lp_hz: 9000.0, drift: 0.5, length: 0.3, peak_db: -11.0,
            ),
            pad!("Tom Mid", Tom, 43;
                freq: 128.0, decay: 0.44, pitch_amt: 1.0, pitch_decay: 0.045,
                tone: 0.35, body: 0.6, noise: 0.2, noise_decay: 0.05,
                drive: 0.3, warmth: 0.65, room: 0.35, room_size: 0.7,
                room_decay: 0.5, width: 0.85, drift: 0.3, length: 1.5,
                peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 900.0, decay: 0.03, tone: 0.4,
                body: 0.5, click: 0.3, drive: 0.2, warmth: 0.55,
                lp_hz: 8500.0, drift: 0.5, length: 0.2, peak_db: -14.0,
            ),
            pad!("Tom Hi", Tom, 45;
                freq: 172.0, decay: 0.38, pitch_amt: 1.0, pitch_decay: 0.04,
                tone: 0.35, body: 0.6, noise: 0.2, noise_decay: 0.05,
                drive: 0.3, warmth: 0.65, room: 0.35, room_size: 0.7,
                room_decay: 0.5, width: 0.85, pan: 0.3, drift: 0.3,
                length: 1.4, peak_db: -5.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 950.0, decay: 0.34, tone: 0.5,
                body: 0.55, click: 0.3, drive: 0.2, warmth: 0.55,
                lp_hz: 9000.0, drift: 0.5, length: 0.9, peak_db: -10.0,
            ),
            pad!("Conga Open", Conga, 47;
                choke: 2, freq: 250.0, decay: 0.34, tone: 0.4,
                body: 0.5, click: 0.35, drive: 0.2, warmth: 0.6,
                room: 0.25, room_size: 0.6, width: 0.8, pan: -0.25,
                drift: 0.3, length: 0.9, peak_db: -5.0,
            ),
            pad!("Conga Mute", Conga, 48;
                choke: 2, freq: 260.0, decay: 0.08, tone: 0.55,
                body: 0.25, click: 0.55, drive: 0.2, warmth: 0.6,
                room: 0.2, room_size: 0.6, width: 0.8, pan: -0.25,
                drift: 0.3, length: 0.3, peak_db: -7.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 290.0, decay: 2.4, tone: 0.45, body: 0.6,
                noise: 0.5, drive: 0.15, warmth: 0.5, lp_hz: 11000.0,
                room: 0.3, room_size: 0.75, width: 0.9, drift: 0.4,
                length: 3.2, peak_db: -8.0,
            ),
            pad!("Dub Siren", Zap, 50;
                freq: 220.0, decay: 0.45, pitch_amt: 4.0, pitch_decay: 0.12,
                tone: 0.6, body: 0.7, drive: 0.3, warmth: 0.5,
                room: 0.5, room_size: 0.85, room_decay: 0.8, width: 1.0,
                length: 2.4, peak_db: -7.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 400.0, decay: 1.2, tone: 0.75, body: 0.45,
                noise: 0.3, drive: 0.12, warmth: 0.5, lp_hz: 11000.0,
                room: 0.2, room_size: 0.6, width: 0.8, drift: 0.4,
                length: 1.8, peak_db: -11.0,
            ),
        ],
    }
}

fn byte() -> Kit {
    Kit {
        id: "byte".into(),
        name: "Byte".into(),
        blurb: "8-bit chip · crushed noise hats, pitch drops, coin, square bass".into(),
        swing: 0.0,
        humanize: 0.0,
        fx_space: 0.7,
        fx_drive: 0.8,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickPunch, 36;
                freq: 58.0, decay: 0.18, pitch_amt: 3.6, pitch_decay: 0.012,
                tone: 0.6, body: 0.3, click: 0.5, drive: 0.6,
                warmth: 0.2, bits: 5.0, crush_hz: 11025.0, hp_hz: 30.0,
                length: 0.35, peak_db: -2.0,
            ),
            pad!("Blip", Zap, 37;
                freq: 520.0, decay: 0.05, pitch_amt: 1.0, pitch_decay: 0.01,
                tone: 0.2, body: 0.4, drive: 0.5, warmth: 0.2,
                bits: 5.0, crush_hz: 11025.0, length: 0.12, peak_db: -8.0,
            ),
            pad!("Snare", SnarePunch, 38;
                freq: 240.0, decay: 0.14, tone: 0.6, body: 0.3,
                noise: 1.0, noise_decay: 0.1, drive: 0.5, warmth: 0.2,
                bits: 5.0, crush_hz: 11025.0, length: 0.3, peak_db: -3.0,
            ),
            pad!("Noise Clap", Clap, 39;
                freq: 1200.0, decay: 0.12, tone: 0.6, body: 0.35,
                drive: 0.4, warmth: 0.2, bits: 5.0, crush_hz: 11025.0,
                length: 0.3, peak_db: -5.0,
            ),
            pad!("Snare Hi", SnarePunch, 40;
                freq: 360.0, decay: 0.08, tone: 0.8, body: 0.2,
                noise: 1.0, noise_decay: 0.05, drive: 0.5, warmth: 0.2,
                bits: 5.0, crush_hz: 11025.0, length: 0.2, peak_db: -5.0,
            ),
            pad!("Drop Low", Tom, 41;
                freq: 110.0, decay: 0.25, pitch_amt: 1.5, pitch_decay: 0.05,
                tone: 0.2, body: 0.2, drive: 0.5, warmth: 0.2,
                bits: 5.0, crush_hz: 11025.0, length: 0.4, peak_db: -5.0,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 3000.0, decay: 0.02, tone: 0.8,
                body: 0.3, click: 0.5, drive: 0.3, warmth: 0.1,
                bits: 5.0, crush_hz: 11025.0, length: 0.1, peak_db: -11.0,
            ),
            pad!("Drop Mid", Tom, 43;
                freq: 160.0, decay: 0.2, pitch_amt: 1.5, pitch_decay: 0.045,
                tone: 0.2, body: 0.2, drive: 0.5, warmth: 0.2,
                bits: 5.0, crush_hz: 11025.0, length: 0.35, peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 2800.0, decay: 0.012, tone: 0.75,
                body: 0.3, click: 0.45, drive: 0.3, warmth: 0.1,
                bits: 5.0, crush_hz: 11025.0, length: 0.08, peak_db: -14.0,
            ),
            pad!("Drop Hi", Tom, 45;
                freq: 230.0, decay: 0.16, pitch_amt: 1.5, pitch_decay: 0.04,
                tone: 0.2, body: 0.2, drive: 0.5, warmth: 0.2,
                bits: 5.0, crush_hz: 11025.0, length: 0.3, peak_db: -5.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 3000.0, decay: 0.14, tone: 0.8,
                body: 0.3, click: 0.4, drive: 0.3, warmth: 0.1,
                bits: 5.0, crush_hz: 11025.0, length: 0.35, peak_db: -10.0,
            ),
            pad!("Coin", PercMetal, 47;
                freq: 1320.0, decay: 0.25, tone: 0.5, body: 0.3,
                drive: 0.4, warmth: 0.15, bits: 5.0, crush_hz: 11025.0,
                hp_hz: 500.0, length: 0.4, peak_db: -9.0,
            ),
            pad!("Laser", Zap, 48;
                freq: 110.0, decay: 0.25, pitch_amt: 9.0, pitch_decay: 0.06,
                tone: 0.4, body: 0.5, drive: 0.5, warmth: 0.2,
                bits: 5.0, crush_hz: 11025.0, length: 0.5, peak_db: -7.0,
            ),
            pad!("Noise Crash", Cymbal, 49;
                freq: 400.0, decay: 0.9, tone: 0.3, body: 0.5,
                noise: 0.8, drive: 0.4, warmth: 0.1, bits: 5.0,
                crush_hz: 11025.0, length: 1.2, peak_db: -9.0,
            ),
            pad!("Square Bass", SubHit, 50;
                freq: 55.0, decay: 0.6, pitch_amt: 0.3, pitch_decay: 0.02,
                tone: 0.7, drive: 0.6, warmth: 0.3, bits: 5.0,
                crush_hz: 11025.0, length: 0.9, peak_db: -3.0,
            ),
            pad!("Chip Bell", Cowbell, 51;
                freq: 880.0, decay: 0.25, tone: 0.5, body: 0.4,
                click: 0.2, drive: 0.3, warmth: 0.15, bits: 5.0,
                crush_hz: 11025.0, length: 0.5, peak_db: -10.0,
            ),
        ],
    }
}

fn lagoon() -> Kit {
    Kit {
        id: "lagoon".into(),
        name: "Lagoon".into(),
        blurb: "amapiano & afro-house · log drums, shakers, wood and bongo".into(),
        swing: 0.12,
        humanize: 0.1,
        fx_space: 1.2,
        fx_drive: 0.8,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickPunch, 36;
                freq: 52.0, decay: 0.4, pitch_amt: 2.2, pitch_decay: 0.016,
                tone: 0.45, body: 0.6, click: 0.45, drive: 0.25,
                warmth: 0.55, drift: 0.2, length: 0.9, peak_db: -1.5,
            ),
            pad!("Log Drum", Tom, 37;
                freq: 62.0, decay: 0.55, pitch_amt: 1.2, pitch_decay: 0.03,
                tone: 0.2, body: 0.35, noise: 0.05, noise_decay: 0.02,
                drive: 0.45, warmth: 0.65, lp_hz: 3500.0, drift: 0.2,
                length: 1.2, peak_db: -1.5,
            ),
            pad!("Snare", SnareAcoustic, 38;
                freq: 240.0, decay: 0.18, tone: 0.6, body: 0.45,
                noise: 0.8, noise_decay: 0.09, click: 0.5, drive: 0.25,
                warmth: 0.5, room: 0.2, room_size: 0.5, width: 0.8,
                drift: 0.3, length: 0.7, peak_db: -3.0,
            ),
            pad!("Clap", Clap, 39;
                freq: 1150.0, decay: 0.22, tone: 0.5, body: 0.6,
                drive: 0.2, warmth: 0.5, room: 0.3, room_size: 0.6,
                room_decay: 0.35, width: 0.9, drift: 0.5, length: 1.1,
                peak_db: -4.0,
            ),
            pad!("Log Drum Hi", Tom, 40;
                freq: 94.0, decay: 0.45, pitch_amt: 1.0, pitch_decay: 0.028,
                tone: 0.22, body: 0.35, noise: 0.05, noise_decay: 0.02,
                drive: 0.45, warmth: 0.65, lp_hz: 4000.0, drift: 0.2,
                length: 1.0, peak_db: -2.0,
            ),
            pad!("Log Drum Low", Tom, 41;
                freq: 47.0, decay: 0.7, pitch_amt: 1.4, pitch_decay: 0.035,
                tone: 0.18, body: 0.35, noise: 0.05, noise_decay: 0.02,
                drive: 0.45, warmth: 0.65, lp_hz: 3000.0, drift: 0.2,
                length: 1.4, peak_db: -1.5,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 1400.0, decay: 0.04, tone: 0.62,
                body: 0.5, click: 0.4, drive: 0.1, warmth: 0.4,
                drift: 0.5, length: 0.25, peak_db: -11.0,
            ),
            pad!("Shaker", Shaker, 43;
                choke: 2, freq: 5600.0, decay: 0.07, tone: 0.55,
                body: 0.85, click: 0.55, drive: 0.1, warmth: 0.4,
                pan: 0.3, drift: 0.6, length: 0.25, peak_db: -11.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 1350.0, decay: 0.025, tone: 0.58,
                body: 0.45, click: 0.35, drive: 0.1, warmth: 0.4,
                drift: 0.5, length: 0.18, peak_db: -14.0,
            ),
            pad!("Shaker Long", Shaker, 45;
                choke: 2, freq: 5200.0, decay: 0.2, tone: 0.5,
                body: 0.8, click: 0.3, drive: 0.1, warmth: 0.4,
                pan: 0.3, drift: 0.6, length: 0.5, peak_db: -11.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 1400.0, decay: 0.3, tone: 0.65,
                body: 0.5, click: 0.35, drive: 0.1, warmth: 0.4,
                drift: 0.5, length: 0.8, peak_db: -10.0,
            ),
            pad!("Woodblock", Block, 47;
                freq: 1650.0, decay: 0.05, tone: 0.45, body: 0.5,
                drive: 0.15, warmth: 0.5, room: 0.2, room_size: 0.5,
                width: 0.8, pan: -0.3, drift: 0.4, length: 0.4,
                peak_db: -8.0,
            ),
            pad!("Bongo", Conga, 48;
                freq: 420.0, decay: 0.18, tone: 0.55, body: 0.45,
                click: 0.5, drive: 0.2, warmth: 0.55, room: 0.18,
                width: 0.7, pan: 0.25, drift: 0.35, length: 0.5,
                peak_db: -6.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 320.0, decay: 1.8, tone: 0.5, body: 0.55,
                noise: 0.5, drive: 0.1, warmth: 0.35, room: 0.2,
                room_size: 0.6, width: 0.85, drift: 0.4, length: 2.4,
                peak_db: -9.0,
            ),
            pad!("Thumb Bell", PercMetal, 50;
                freq: 740.0, decay: 0.6, tone: 0.45, body: 0.6,
                drive: 0.1, warmth: 0.4, hp_hz: 250.0, room: 0.25,
                room_size: 0.6, width: 0.85, pan: -0.2, drift: 0.35,
                length: 1.2, peak_db: -9.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 430.0, decay: 0.9, tone: 0.78, body: 0.45,
                noise: 0.25, drive: 0.08, warmth: 0.35, room: 0.15,
                width: 0.8, drift: 0.4, length: 1.4, peak_db: -11.0,
            ),
        ],
    }
}

fn titan() -> Kit {
    Kit {
        id: "titan".into(),
        name: "Titan".into(),
        blurb: "cinematic trailer · boom, taiko, war snare, braam, gong".into(),
        swing: 0.0,
        humanize: 0.08,
        fx_space: 1.5,
        fx_drive: 1.2,
        fx_tape: false,
        pads: vec![
            pad!("Boom", KickAnalog, 36;
                freq: 38.0, decay: 2.2, pitch_amt: 1.5, pitch_decay: 0.08,
                tone: 0.2, body: 0.95, click: 0.3, drive: 0.45,
                warmth: 0.7, room: 0.4, room_size: 0.9, room_decay: 0.8,
                room_damp: 0.6, width: 1.0, drift: 0.2, length: 4.5,
                peak_db: -1.0,
            ),
            pad!("Impact", Zap, 37;
                freq: 58.0, decay: 0.8, pitch_amt: 4.0, pitch_decay: 0.08,
                tone: 0.7, body: 0.8, drive: 0.7, warmth: 0.55,
                room: 0.45, room_size: 0.9, room_decay: 0.8, width: 1.0,
                length: 3.5, peak_db: -2.0,
            ),
            pad!("War Snare", SnareAcoustic, 38;
                freq: 180.0, decay: 0.5, tone: 0.55, body: 0.7,
                noise: 0.9, noise_decay: 0.25, click: 0.65, drive: 0.4,
                warmth: 0.55, room: 0.55, room_size: 0.9, room_decay: 0.75,
                room_damp: 0.4, width: 1.0, drift: 0.25, length: 3.0,
                peak_db: -2.5,
            ),
            pad!("Stomp Clap", Clap, 39;
                freq: 700.0, decay: 0.35, tone: 0.3, body: 0.8,
                drive: 0.3, warmth: 0.6, room: 0.5, room_size: 0.85,
                room_decay: 0.7, width: 1.0, drift: 0.5, length: 2.5,
                peak_db: -4.0,
            ),
            pad!("Snare Crack", SnareAcoustic, 40;
                freq: 220.0, decay: 0.35, tone: 0.7, body: 0.6,
                noise: 0.95, noise_decay: 0.18, click: 0.85, drive: 0.5,
                warmth: 0.5, room: 0.55, room_size: 0.9, room_decay: 0.75,
                width: 1.0, drift: 0.25, length: 2.6, peak_db: -3.0,
            ),
            pad!("Taiko Low", Tom, 41;
                freq: 58.0, decay: 1.2, pitch_amt: 0.35, pitch_decay: 0.06,
                tone: 0.35, body: 0.85, noise: 0.4, noise_decay: 0.08,
                drive: 0.35, warmth: 0.65, room: 0.5, room_size: 0.9,
                room_decay: 0.8, width: 1.0, pan: -0.3, drift: 0.25,
                length: 4.0, peak_db: -2.0,
            ),
            pad!("Ticker", HatNoise, 42;
                choke: 1, freq: 1600.0, decay: 0.05, tone: 0.6,
                body: 0.5, click: 0.5, drive: 0.15, warmth: 0.4,
                room: 0.4, room_size: 0.8, room_decay: 0.6, width: 1.0,
                drift: 0.4, length: 1.4, peak_db: -10.0,
            ),
            pad!("Taiko Mid", Tom, 43;
                freq: 82.0, decay: 1.0, pitch_amt: 0.35, pitch_decay: 0.055,
                tone: 0.38, body: 0.85, noise: 0.4, noise_decay: 0.08,
                drive: 0.35, warmth: 0.65, room: 0.5, room_size: 0.9,
                room_decay: 0.8, width: 1.0, drift: 0.25, length: 3.6,
                peak_db: -2.0,
            ),
            pad!("Ticker Soft", HatNoise, 44;
                choke: 1, freq: 1500.0, decay: 0.035, tone: 0.55,
                body: 0.45, click: 0.4, drive: 0.12, warmth: 0.4,
                room: 0.35, room_size: 0.8, room_decay: 0.6, width: 1.0,
                drift: 0.4, length: 1.2, peak_db: -13.0,
            ),
            pad!("Taiko Hi", Tom, 45;
                freq: 118.0, decay: 0.8, pitch_amt: 0.35, pitch_decay: 0.05,
                tone: 0.4, body: 0.85, noise: 0.4, noise_decay: 0.08,
                drive: 0.35, warmth: 0.65, room: 0.5, room_size: 0.9,
                room_decay: 0.8, width: 1.0, pan: 0.3, drift: 0.25,
                length: 3.2, peak_db: -2.0,
            ),
            pad!("Hiss", HatNoise, 46;
                choke: 1, freq: 1400.0, decay: 0.6, tone: 0.6,
                body: 0.5, click: 0.2, drive: 0.12, warmth: 0.4,
                room: 0.45, room_size: 0.85, room_decay: 0.7, width: 1.0,
                drift: 0.4, length: 2.4, peak_db: -9.0,
            ),
            pad!("Steel Hit", PercMetal, 47;
                freq: 470.0, decay: 1.2, tone: 0.7, body: 0.8,
                drive: 0.4, warmth: 0.45, hp_hz: 150.0, room: 0.45,
                room_size: 0.9, room_decay: 0.8, width: 1.0, drift: 0.3,
                length: 3.0, peak_db: -5.0,
            ),
            pad!("Low Braam", Zap, 48;
                freq: 45.0, decay: 1.8, pitch_amt: 0.5, pitch_decay: 0.3,
                tone: 0.8, body: 0.9, drive: 0.8, warmth: 0.6,
                room: 0.4, room_size: 0.9, room_decay: 0.8, width: 1.0,
                length: 3.6, peak_db: -3.0,
            ),
            pad!("Cymbal Swell", Cymbal, 49;
                freq: 270.0, decay: 4.0, tone: 0.4, body: 0.7,
                noise: 0.6, drive: 0.15, warmth: 0.4, room: 0.5,
                room_size: 0.9, room_decay: 0.8, width: 1.0, drift: 0.4,
                length: 5.0, peak_db: -6.0,
            ),
            pad!("Sub Boom", SubHit, 50;
                freq: 34.0, decay: 3.0, pitch_amt: 1.0, pitch_decay: 0.25,
                tone: 0.3, drive: 0.3, warmth: 0.6, length: 4.0,
                peak_db: -2.0,
            ),
            pad!("Gong", Cymbal, 51;
                freq: 180.0, decay: 4.5, tone: 0.25, body: 0.9,
                noise: 0.2, drive: 0.15, warmth: 0.5, room: 0.45,
                room_size: 0.9, room_decay: 0.8, width: 1.0, drift: 0.3,
                length: 5.5, peak_db: -5.0,
            ),
        ],
    }
}

fn shuffle() -> Kit {
    Kit {
        id: "shuffle".into(),
        name: "Shuffle".into(),
        blurb: "UK garage & 2-step · crisp snare, bright hats, sub, heavy swing".into(),
        swing: 0.28,
        humanize: 0.05,
        fx_space: 1.0,
        fx_drive: 1.0,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickPunch, 36;
                freq: 50.0, decay: 0.3, pitch_amt: 2.8, pitch_decay: 0.011,
                tone: 0.6, body: 0.45, click: 0.6, drive: 0.3,
                warmth: 0.45, length: 0.7, peak_db: -1.5,
            ),
            pad!("Rim", Rim, 37;
                freq: 700.0, decay: 0.03, tone: 0.75, body: 0.55,
                drive: 0.3, warmth: 0.4, hp_hz: 400.0, room: 0.2,
                room_size: 0.4, width: 0.8, drift: 0.3, length: 0.4,
                peak_db: -8.0,
            ),
            pad!("Snare", SnarePunch, 38;
                freq: 215.0, decay: 0.2, tone: 0.68, body: 0.4,
                noise: 0.95, noise_decay: 0.1, drive: 0.3, warmth: 0.4,
                hp_hz: 160.0, room: 0.2, room_size: 0.4, room_decay: 0.2,
                width: 0.8, drift: 0.2, length: 0.6, peak_db: -2.5,
            ),
            pad!("Clap", Clap, 39;
                freq: 1350.0, decay: 0.2, tone: 0.68, body: 0.5,
                drive: 0.25, warmth: 0.4, hp_hz: 300.0, room: 0.25,
                room_size: 0.45, width: 0.9, drift: 0.5, length: 0.7,
                peak_db: -3.5,
            ),
            pad!("Snare Skip", SnarePunch, 40;
                freq: 260.0, decay: 0.1, tone: 0.78, body: 0.3,
                noise: 1.0, noise_decay: 0.05, drive: 0.3, warmth: 0.4,
                hp_hz: 200.0, drift: 0.2, length: 0.3, peak_db: -7.0,
            ),
            pad!("Sub Bass", SubHit, 41;
                freq: 49.0, decay: 1.2, pitch_amt: 0.3, pitch_decay: 0.02,
                tone: 0.45, drive: 0.35, warmth: 0.5, length: 1.8,
                peak_db: -2.0,
            ),
            pad!("Closed Hat", HatMetal, 42;
                choke: 1, freq: 400.0, decay: 0.03, tone: 0.62,
                body: 0.65, noise: 0.5, drive: 0.2, warmth: 0.25,
                hp_hz: 5000.0, drift: 0.3, length: 0.2, peak_db: -10.0,
            ),
            pad!("Shaker", Shaker, 43;
                freq: 6000.0, decay: 0.06, tone: 0.6, body: 0.85,
                click: 0.6, drive: 0.1, warmth: 0.35, pan: 0.3,
                drift: 0.6, length: 0.25, peak_db: -11.0,
            ),
            pad!("Pedal Hat", HatMetal, 44;
                choke: 1, freq: 400.0, decay: 0.02, tone: 0.58,
                body: 0.6, noise: 0.45, drive: 0.18, warmth: 0.25,
                hp_hz: 5000.0, drift: 0.3, length: 0.15, peak_db: -13.0,
            ),
            pad!("Tambourine", Shaker, 45;
                freq: 7200.0, decay: 0.16, tone: 0.7, body: 0.9,
                click: 0.8, drive: 0.1, warmth: 0.35, pan: -0.3,
                drift: 0.6, length: 0.45, peak_db: -10.0,
            ),
            pad!("Open Hat", HatMetal, 46;
                choke: 1, freq: 400.0, decay: 0.26, tone: 0.65,
                body: 0.65, noise: 0.55, drive: 0.2, warmth: 0.25,
                hp_hz: 4000.0, drift: 0.3, length: 0.7, peak_db: -9.0,
            ),
            pad!("Clave", Block, 47;
                freq: 2200.0, decay: 0.045, tone: 0.4, body: 0.45,
                drive: 0.15, warmth: 0.4, room: 0.15, width: 0.8,
                pan: -0.35, drift: 0.4, length: 0.3, peak_db: -9.0,
            ),
            pad!("Chime", PercMetal, 48;
                freq: 620.0, decay: 0.25, tone: 0.55, body: 0.5,
                drive: 0.2, warmth: 0.35, hp_hz: 300.0, room: 0.25,
                room_size: 0.5, width: 0.9, pan: 0.3, drift: 0.3,
                length: 0.7, peak_db: -9.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 340.0, decay: 1.8, tone: 0.55, body: 0.55,
                noise: 0.55, drive: 0.15, warmth: 0.3, drift: 0.4,
                length: 2.4, peak_db: -8.0,
            ),
            pad!("Finger Snap", Clap, 50;
                freq: 1800.0, decay: 0.06, tone: 0.8, body: 0.2,
                drive: 0.2, warmth: 0.35, hp_hz: 600.0, room: 0.2,
                room_size: 0.4, width: 0.8, drift: 0.4, length: 0.35,
                peak_db: -7.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 460.0, decay: 0.8, tone: 0.8, body: 0.4,
                noise: 0.25, drive: 0.1, warmth: 0.3, drift: 0.4,
                length: 1.2, peak_db: -11.0,
            ),
        ],
    }
}

fn mirrorball() -> Kit {
    Kit {
        id: "mirrorball".into(),
        name: "Mirrorball".into(),
        blurb: "70s disco · damped dry kit, sizzling open hat, syndrums".into(),
        swing: 0.0,
        humanize: 0.1,
        fx_space: 1.0,
        fx_drive: 0.8,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickAcoustic, 36;
                freq: 52.0, decay: 0.3, pitch_amt: 0.7, pitch_decay: 0.018,
                tone: 0.5, body: 0.5, click: 0.55, drive: 0.2,
                warmth: 0.6, lp_hz: 9000.0, room: 0.1, room_size: 0.25,
                room_damp: 0.8, width: 0.4, drift: 0.2, length: 0.7,
                peak_db: -1.5,
            ),
            pad!("Side Stick", Rim, 37;
                freq: 500.0, decay: 0.045, tone: 0.5, body: 0.5,
                drive: 0.15, warmth: 0.55, hp_hz: 240.0, room: 0.12,
                room_size: 0.25, width: 0.5, drift: 0.3, length: 0.3,
                peak_db: -9.0,
            ),
            pad!("Snare", SnareAcoustic, 38;
                freq: 205.0, decay: 0.28, tone: 0.55, body: 0.5,
                noise: 0.85, noise_decay: 0.14, click: 0.45, drive: 0.2,
                warmth: 0.55, lp_hz: 11000.0, room: 0.14, room_size: 0.3,
                room_damp: 0.7, width: 0.6, drift: 0.25, length: 0.7,
                peak_db: -2.5,
            ),
            pad!("Clap", Clap, 39;
                freq: 1080.0, decay: 0.2, tone: 0.5, body: 0.5,
                drive: 0.15, warmth: 0.5, room: 0.2, room_size: 0.35,
                width: 0.8, drift: 0.5, length: 0.7, peak_db: -4.0,
            ),
            pad!("Snare Tight", SnareAcoustic, 40;
                freq: 240.0, decay: 0.16, tone: 0.62, body: 0.4,
                noise: 0.9, noise_decay: 0.08, click: 0.55, drive: 0.2,
                warmth: 0.5, lp_hz: 11000.0, room: 0.12, room_size: 0.3,
                width: 0.6, drift: 0.25, length: 0.45, peak_db: -4.0,
            ),
            pad!("Syndrum Low", Tom, 41;
                freq: 92.0, decay: 0.5, pitch_amt: 1.4, pitch_decay: 0.12,
                tone: 0.35, body: 0.3, noise: 0.1, noise_decay: 0.03,
                drive: 0.2, warmth: 0.5, room: 0.15, room_size: 0.35,
                width: 0.7, pan: -0.3, drift: 0.3, length: 1.0,
                peak_db: -5.0,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 1350.0, decay: 0.045, tone: 0.68,
                body: 0.55, click: 0.4, drive: 0.1, warmth: 0.4,
                drift: 0.4, length: 0.3, peak_db: -10.0,
            ),
            pad!("Syndrum Mid", Tom, 43;
                freq: 130.0, decay: 0.44, pitch_amt: 1.4, pitch_decay: 0.11,
                tone: 0.35, body: 0.3, noise: 0.1, noise_decay: 0.03,
                drive: 0.2, warmth: 0.5, room: 0.15, room_size: 0.35,
                width: 0.7, drift: 0.3, length: 0.9, peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 1300.0, decay: 0.03, tone: 0.62,
                body: 0.5, click: 0.35, drive: 0.1, warmth: 0.4,
                drift: 0.4, length: 0.2, peak_db: -13.0,
            ),
            pad!("Syndrum Hi", Tom, 45;
                freq: 180.0, decay: 0.38, pitch_amt: 1.4, pitch_decay: 0.1,
                tone: 0.35, body: 0.3, noise: 0.1, noise_decay: 0.03,
                drive: 0.2, warmth: 0.5, room: 0.15, room_size: 0.35,
                width: 0.7, pan: 0.3, drift: 0.3, length: 0.8,
                peak_db: -5.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 1350.0, decay: 0.5, tone: 0.72,
                body: 0.55, click: 0.35, drive: 0.1, warmth: 0.4,
                drift: 0.4, length: 1.3, peak_db: -9.0,
            ),
            pad!("Tambourine", Shaker, 47;
                freq: 7500.0, decay: 0.2, tone: 0.72, body: 0.9,
                click: 0.85, drive: 0.1, warmth: 0.35, room: 0.12,
                width: 0.8, pan: 0.3, drift: 0.6, length: 0.5,
                peak_db: -10.0,
            ),
            pad!("Conga", Conga, 48;
                freq: 240.0, decay: 0.3, tone: 0.4, body: 0.45,
                click: 0.35, drive: 0.15, warmth: 0.55, room: 0.12,
                width: 0.7, pan: -0.3, drift: 0.35, length: 0.7,
                peak_db: -6.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 300.0, decay: 2.4, tone: 0.5, body: 0.55,
                noise: 0.55, drive: 0.08, warmth: 0.35, room: 0.12,
                room_size: 0.35, width: 0.8, drift: 0.4, length: 3.0,
                peak_db: -8.0,
            ),
            pad!("Cowbell", Cowbell, 50;
                freq: 560.0, decay: 0.26, tone: 0.5, body: 0.5,
                click: 0.35, drive: 0.2, warmth: 0.45, room: 0.1,
                width: 0.6, drift: 0.35, length: 0.6, peak_db: -9.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 420.0, decay: 1.4, tone: 0.8, body: 0.45,
                noise: 0.3, drive: 0.08, warmth: 0.35, room: 0.1,
                room_size: 0.35, width: 0.7, drift: 0.4, length: 2.0,
                peak_db: -10.0,
            ),
        ],
    }
}

fn pit() -> Kit {
    Kit {
        id: "pit".into(),
        name: "Pit".into(),
        blurb: "orchestral percussion · timpani, gran cassa, triangle, clash cymbals".into(),
        swing: 0.0,
        humanize: 0.15,
        fx_space: 0.5,
        fx_drive: 0.4,
        fx_tape: false,
        pads: vec![
            pad!("Gran Cassa", KickAcoustic, 36;
                freq: 44.0, decay: 1.4, pitch_amt: 0.2, pitch_decay: 0.05,
                tone: 0.2, body: 0.9, click: 0.15, drive: 0.05,
                warmth: 0.6, lp_hz: 5000.0, room: 0.45, room_size: 0.85,
                room_decay: 0.7, room_damp: 0.5, width: 0.9, drift: 0.2,
                length: 3.5, peak_db: -1.5,
            ),
            pad!("Rimshot", Rim, 37;
                freq: 520.0, decay: 0.05, tone: 0.55, body: 0.55,
                drive: 0.05, warmth: 0.5, hp_hz: 220.0, room: 0.4,
                room_size: 0.85, room_decay: 0.6, width: 0.9, drift: 0.3,
                length: 1.8, peak_db: -8.0,
            ),
            pad!("Concert Snare", SnareAcoustic, 38;
                freq: 220.0, decay: 0.3, tone: 0.72, body: 0.5,
                noise: 0.95, noise_decay: 0.2, click: 0.4, drive: 0.05,
                warmth: 0.45, room: 0.42, room_size: 0.85, room_decay: 0.65,
                room_damp: 0.45, width: 0.9, drift: 0.3, length: 2.2,
                peak_db: -3.0,
            ),
            pad!("Slapstick", Clap, 39;
                freq: 1600.0, decay: 0.05, tone: 0.8, body: 0.2,
                drive: 0.05, warmth: 0.4, room: 0.45, room_size: 0.85,
                room_decay: 0.6, width: 0.9, drift: 0.3, length: 1.5,
                peak_db: -5.0,
            ),
            pad!("Snare Soft", SnareAcoustic, 40;
                freq: 210.0, decay: 0.25, tone: 0.5, body: 0.45,
                noise: 0.9, noise_decay: 0.18, click: 0.15, drive: 0.05,
                warmth: 0.5, room: 0.42, room_size: 0.85, room_decay: 0.65,
                width: 0.9, drift: 0.35, length: 2.0, peak_db: -7.0,
            ),
            pad!("Timpani D", Tom, 41;
                freq: 73.0, decay: 2.2, pitch_amt: 0.05, pitch_decay: 0.05,
                tone: 0.25, body: 0.85, noise: 0.15, noise_decay: 0.05,
                drive: 0.05, warmth: 0.55, room: 0.45, room_size: 0.85,
                room_decay: 0.7, width: 0.9, pan: -0.3, drift: 0.1,
                length: 4.0, peak_db: -2.0,
            ),
            pad!("Triangle Mute", PercMetal, 42;
                choke: 1, freq: 2100.0, decay: 0.12, tone: 0.8,
                body: 0.55, drive: 0.05, warmth: 0.3, room: 0.35,
                room_size: 0.85, room_decay: 0.5, width: 0.9, pan: 0.4,
                drift: 0.4, length: 1.0, peak_db: -12.0,
            ),
            pad!("Timpani G", Tom, 43;
                freq: 98.0, decay: 2.0, pitch_amt: 0.05, pitch_decay: 0.05,
                tone: 0.27, body: 0.85, noise: 0.15, noise_decay: 0.05,
                drive: 0.05, warmth: 0.55, room: 0.45, room_size: 0.85,
                room_decay: 0.7, width: 0.9, drift: 0.1, length: 3.8,
                peak_db: -2.0,
            ),
            pad!("Castanets", Block, 44;
                freq: 2900.0, decay: 0.025, tone: 0.5, body: 0.4,
                drive: 0.05, warmth: 0.4, room: 0.3, room_size: 0.8,
                room_decay: 0.5, width: 0.9, pan: 0.3, drift: 0.5,
                length: 0.8, peak_db: -9.0,
            ),
            pad!("Timpani C", Tom, 45;
                freq: 131.0, decay: 1.8, pitch_amt: 0.05, pitch_decay: 0.045,
                tone: 0.3, body: 0.85, noise: 0.15, noise_decay: 0.05,
                drive: 0.05, warmth: 0.55, room: 0.45, room_size: 0.85,
                room_decay: 0.7, width: 0.9, pan: 0.3, drift: 0.1,
                length: 3.5, peak_db: -2.0,
            ),
            pad!("Triangle", PercMetal, 46;
                choke: 1, freq: 2100.0, decay: 2.0, tone: 0.8,
                body: 0.55, drive: 0.05, warmth: 0.3, room: 0.35,
                room_size: 0.85, room_decay: 0.6, width: 0.9, pan: 0.4,
                drift: 0.4, length: 3.0, peak_db: -11.0,
            ),
            pad!("Tambourine", Shaker, 47;
                freq: 7200.0, decay: 0.22, tone: 0.7, body: 0.9,
                click: 0.8, drive: 0.05, warmth: 0.35, room: 0.35,
                room_size: 0.85, room_decay: 0.5, width: 0.9, pan: -0.3,
                drift: 0.6, length: 1.2, peak_db: -10.0,
            ),
            pad!("Glock", PercMetal, 48;
                freq: 1570.0, decay: 1.4, tone: 0.5, body: 0.45,
                drive: 0.05, warmth: 0.3, hp_hz: 400.0, room: 0.35,
                room_size: 0.85, room_decay: 0.6, width: 0.9, pan: 0.2,
                drift: 0.2, length: 2.4, peak_db: -10.0,
            ),
            pad!("Clash Cymbals", Cymbal, 49;
                freq: 280.0, decay: 3.5, tone: 0.45, body: 0.65,
                noise: 0.6, drive: 0.05, warmth: 0.35, room: 0.45,
                room_size: 0.85, room_decay: 0.7, width: 1.0, drift: 0.4,
                length: 4.5, peak_db: -6.0,
            ),
            pad!("Tubular Bell", PercMetal, 50;
                freq: 523.0, decay: 3.0, tone: 0.35, body: 0.8,
                drive: 0.05, warmth: 0.4, hp_hz: 150.0, room: 0.4,
                room_size: 0.85, room_decay: 0.7, width: 0.9, pan: -0.2,
                drift: 0.2, length: 4.5, peak_db: -8.0,
            ),
            pad!("Suspended", Cymbal, 51;
                freq: 360.0, decay: 3.0, tone: 0.7, body: 0.5,
                noise: 0.5, drive: 0.05, warmth: 0.35, room: 0.4,
                room_size: 0.85, room_decay: 0.7, width: 0.95, drift: 0.4,
                length: 4.0, peak_db: -9.0,
            ),
        ],
    }
}

fn hyper() -> Kit {
    Kit {
        id: "hyper".into(),
        name: "Hyper".into(),
        blurb: "hyperpop & EDM · clipped kick, distorted 808, glitch and dive".into(),
        swing: 0.0,
        humanize: 0.0,
        fx_space: 1.1,
        fx_drive: 1.3,
        fx_tape: false,
        pads: vec![
            pad!("Kick", KickPunch, 36;
                freq: 52.0, decay: 0.35, pitch_amt: 3.5, pitch_decay: 0.01,
                tone: 0.75, body: 0.55, click: 0.8, drive: 0.8,
                warmth: 0.3, hp_hz: 30.0, length: 0.7, peak_db: -1.0,
            ),
            pad!("Zip", Zap, 37;
                freq: 300.0, decay: 0.06, pitch_amt: 6.0, pitch_decay: 0.008,
                tone: 0.4, body: 0.5, drive: 0.6, warmth: 0.2,
                hp_hz: 300.0, length: 0.2, peak_db: -7.0,
            ),
            pad!("Snare", SnarePunch, 38;
                freq: 225.0, decay: 0.22, tone: 0.8, body: 0.45,
                noise: 1.0, noise_decay: 0.12, drive: 0.75, warmth: 0.3,
                hp_hz: 180.0, room: 0.25, room_size: 0.5, room_decay: 0.3,
                width: 1.0, length: 0.8, peak_db: -2.0,
            ),
            pad!("Clap Stack", Clap, 39;
                freq: 1500.0, decay: 0.25, tone: 0.8, body: 0.6,
                drive: 0.7, warmth: 0.3, hp_hz: 400.0, room: 0.35,
                room_size: 0.6, room_decay: 0.4, width: 1.0, drift: 0.5,
                length: 1.1, peak_db: -2.5,
            ),
            pad!("Snare Up", SnarePunch, 40;
                freq: 320.0, decay: 0.16, tone: 0.85, body: 0.4,
                noise: 1.0, noise_decay: 0.08, drive: 0.7, warmth: 0.3,
                hp_hz: 220.0, room: 0.2, room_size: 0.5, width: 1.0,
                length: 0.6, peak_db: -3.5,
            ),
            pad!("808 Distort", SubHit, 41;
                freq: 44.0, decay: 2.0, pitch_amt: 0.8, pitch_decay: 0.03,
                tone: 0.75, drive: 0.8, warmth: 0.4, length: 2.8,
                peak_db: -1.5,
            ),
            pad!("Closed Hat", HatMetal, 42;
                choke: 1, freq: 520.0, decay: 0.025, tone: 0.7,
                body: 0.7, noise: 0.6, drive: 0.5, warmth: 0.15,
                hp_hz: 6000.0, length: 0.15, peak_db: -10.0,
            ),
            pad!("Glitch", Zap, 43;
                freq: 700.0, decay: 0.03, pitch_amt: 2.0, pitch_decay: 0.004,
                tone: 0.8, body: 0.3, drive: 0.6, warmth: 0.2,
                bits: 6.0, crush_hz: 8000.0, length: 0.1, peak_db: -8.0,
            ),
            pad!("Pedal Hat", HatMetal, 44;
                choke: 1, freq: 520.0, decay: 0.015, tone: 0.65,
                body: 0.65, noise: 0.55, drive: 0.45, warmth: 0.15,
                hp_hz: 6000.0, length: 0.1, peak_db: -13.0,
            ),
            pad!("Dive", Zap, 45;
                freq: 80.0, decay: 0.6, pitch_amt: 9.0, pitch_decay: 0.2,
                tone: 0.6, body: 0.7, drive: 0.6, warmth: 0.3,
                room: 0.3, room_size: 0.6, width: 1.0, length: 1.2,
                peak_db: -5.0,
            ),
            pad!("Open Hat", HatMetal, 46;
                choke: 1, freq: 520.0, decay: 0.3, tone: 0.72,
                body: 0.7, noise: 0.65, drive: 0.5, warmth: 0.15,
                hp_hz: 5000.0, length: 0.8, peak_db: -9.0,
            ),
            pad!("Star Bell", PercMetal, 47;
                freq: 1040.0, decay: 0.4, tone: 0.55, body: 0.5,
                drive: 0.3, warmth: 0.2, hp_hz: 400.0, room: 0.3,
                room_size: 0.6, width: 1.0, length: 0.9, peak_db: -8.0,
            ),
            pad!("Crush Snare", SnarePunch, 48;
                freq: 280.0, decay: 0.16, tone: 0.8, body: 0.4,
                noise: 1.0, noise_decay: 0.08, drive: 0.7, warmth: 0.2,
                bits: 6.0, crush_hz: 12000.0, length: 0.4, peak_db: -4.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 360.0, decay: 2.0, tone: 0.65, body: 0.5,
                noise: 0.7, drive: 0.4, warmth: 0.2, hp_hz: 800.0,
                room: 0.3, room_size: 0.6, width: 1.0, length: 2.6,
                peak_db: -7.0,
            ),
            pad!("Sub Kick", KickAnalog, 50;
                freq: 42.0, decay: 0.9, pitch_amt: 1.2, pitch_decay: 0.03,
                tone: 0.15, body: 0.9, click: 0.1, drive: 0.6,
                warmth: 0.5, length: 1.4, peak_db: -2.0,
            ),
            pad!("Ride Bright", Cymbal, 51;
                freq: 480.0, decay: 0.9, tone: 0.85, body: 0.4,
                noise: 0.35, drive: 0.3, warmth: 0.2, hp_hz: 1000.0,
                length: 1.3, peak_db: -11.0,
            ),
        ],
    }
}

fn crate_kit() -> Kit {
    Kit {
        id: "crate".into(),
        name: "Crate".into(),
        blurb: "90s boom bap · 12-bit thump and crack, swung, with a scratch".into(),
        swing: 0.2,
        humanize: 0.1,
        fx_space: 0.8,
        fx_drive: 1.1,
        fx_tape: true,
        pads: vec![
            pad!("Kick", KickAcoustic, 36;
                freq: 51.0, decay: 0.45, pitch_amt: 0.9, pitch_decay: 0.02,
                tone: 0.5, body: 0.6, click: 0.6, drive: 0.5,
                warmth: 0.7, bits: 12.0, crush_hz: 26040.0, hp_hz: 35.0,
                lp_hz: 9000.0, hiss: 0.2, drift: 0.2, length: 0.9,
                peak_db: -1.5,
            ),
            pad!("Rim", Rim, 37;
                freq: 500.0, decay: 0.045, tone: 0.5, body: 0.5,
                drive: 0.4, warmth: 0.6, bits: 12.0, crush_hz: 26040.0,
                hp_hz: 220.0, lp_hz: 9000.0, hiss: 0.2, drift: 0.3,
                length: 0.3, peak_db: -9.0,
            ),
            pad!("Snare", SnareAcoustic, 38;
                freq: 200.0, decay: 0.32, tone: 0.62, body: 0.6,
                noise: 0.9, noise_decay: 0.16, click: 0.65, drive: 0.55,
                warmth: 0.65, bits: 12.0, crush_hz: 26040.0, lp_hz: 10000.0,
                hiss: 0.2, room: 0.2, room_size: 0.35, room_decay: 0.18,
                room_damp: 0.6, width: 0.6, drift: 0.25, length: 0.8,
                peak_db: -2.0,
            ),
            pad!("Clap", Clap, 39;
                freq: 1000.0, decay: 0.2, tone: 0.45, body: 0.55,
                drive: 0.45, warmth: 0.6, bits: 12.0, crush_hz: 26040.0,
                lp_hz: 9000.0, hiss: 0.2, room: 0.15, width: 0.6,
                drift: 0.5, length: 0.6, peak_db: -4.0,
            ),
            pad!("Snare Crack", SnarePunch, 40;
                freq: 235.0, decay: 0.2, tone: 0.7, body: 0.5,
                noise: 1.0, noise_decay: 0.1, drive: 0.6, warmth: 0.6,
                bits: 12.0, crush_hz: 26040.0, lp_hz: 10000.0, hiss: 0.2,
                drift: 0.25, length: 0.5, peak_db: -3.0,
            ),
            pad!("Tom Low", Tom, 41;
                freq: 86.0, decay: 0.5, pitch_amt: 0.3, pitch_decay: 0.05,
                tone: 0.4, body: 0.55, noise: 0.3, noise_decay: 0.06,
                drive: 0.45, warmth: 0.65, bits: 12.0, crush_hz: 26040.0,
                lp_hz: 7000.0, hiss: 0.2, drift: 0.3, length: 1.1,
                peak_db: -5.0,
            ),
            pad!("Closed Hat", HatNoise, 42;
                choke: 1, freq: 1100.0, decay: 0.045, tone: 0.55,
                body: 0.5, click: 0.45, drive: 0.4, warmth: 0.6,
                bits: 12.0, crush_hz: 26040.0, lp_hz: 10000.0, hiss: 0.2,
                drift: 0.5, length: 0.25, peak_db: -10.0,
            ),
            pad!("Tom Mid", Tom, 43;
                freq: 114.0, decay: 0.44, pitch_amt: 0.3, pitch_decay: 0.045,
                tone: 0.42, body: 0.55, noise: 0.3, noise_decay: 0.06,
                drive: 0.45, warmth: 0.65, bits: 12.0, crush_hz: 26040.0,
                lp_hz: 7500.0, hiss: 0.2, drift: 0.3, length: 1.0,
                peak_db: -5.0,
            ),
            pad!("Pedal Hat", HatNoise, 44;
                choke: 1, freq: 1050.0, decay: 0.03, tone: 0.5,
                body: 0.45, click: 0.4, drive: 0.4, warmth: 0.6,
                bits: 12.0, crush_hz: 26040.0, lp_hz: 9500.0, hiss: 0.2,
                drift: 0.5, length: 0.2, peak_db: -13.0,
            ),
            pad!("Tom Hi", Tom, 45;
                freq: 150.0, decay: 0.38, pitch_amt: 0.3, pitch_decay: 0.04,
                tone: 0.44, body: 0.55, noise: 0.3, noise_decay: 0.06,
                drive: 0.45, warmth: 0.65, bits: 12.0, crush_hz: 26040.0,
                lp_hz: 8000.0, hiss: 0.2, drift: 0.3, length: 0.9,
                peak_db: -5.0,
            ),
            pad!("Open Hat", HatNoise, 46;
                choke: 1, freq: 1100.0, decay: 0.3, tone: 0.58,
                body: 0.5, click: 0.4, drive: 0.4, warmth: 0.6,
                bits: 12.0, crush_hz: 26040.0, lp_hz: 10000.0, hiss: 0.2,
                drift: 0.5, length: 0.8, peak_db: -9.0,
            ),
            pad!("Shaker", Shaker, 47;
                freq: 5000.0, decay: 0.08, tone: 0.45, body: 0.8,
                click: 0.5, drive: 0.3, warmth: 0.55, bits: 12.0,
                crush_hz: 26040.0, lp_hz: 9000.0, hiss: 0.2, drift: 0.6,
                length: 0.3, peak_db: -12.0,
            ),
            pad!("Scratch", Zap, 48;
                freq: 180.0, decay: 0.25, pitch_amt: 2.0, pitch_decay: 0.12,
                tone: 0.3, body: 0.5, drive: 0.4, warmth: 0.55,
                bits: 12.0, crush_hz: 26040.0, lp_hz: 6000.0, hiss: 0.25,
                drift: 0.4, length: 0.4, peak_db: -8.0,
            ),
            pad!("Crash", Cymbal, 49;
                freq: 280.0, decay: 1.9, tone: 0.45, body: 0.55,
                noise: 0.5, drive: 0.35, warmth: 0.6, bits: 12.0,
                crush_hz: 26040.0, lp_hz: 9000.0, hiss: 0.2, drift: 0.4,
                length: 2.4, peak_db: -8.0,
            ),
            pad!("Cowbell", Cowbell, 50;
                freq: 540.0, decay: 0.26, tone: 0.45, body: 0.5,
                click: 0.3, drive: 0.35, warmth: 0.55, bits: 12.0,
                crush_hz: 26040.0, lp_hz: 9000.0, hiss: 0.2, drift: 0.35,
                length: 0.6, peak_db: -9.0,
            ),
            pad!("Ride", Cymbal, 51;
                freq: 390.0, decay: 1.0, tone: 0.72, body: 0.4,
                noise: 0.3, drive: 0.3, warmth: 0.55, bits: 12.0,
                crush_hz: 26040.0, lp_hz: 9500.0, hiss: 0.2, drift: 0.4,
                length: 1.5, peak_db: -10.0,
            ),
        ],
    }
}
