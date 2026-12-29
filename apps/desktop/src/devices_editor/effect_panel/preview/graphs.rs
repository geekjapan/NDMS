// SPDX-License-Identifier: AGPL-3.0-only
//! Graphs whose handles need a band, a stage, a cursor or live audio before
//! they can be grabbed. Every handle must play what its release saves.

use std::collections::BTreeSet;

use eframe::egui::{self, CursorIcon, Event, Pos2, Rect, vec2};
use ndms_effects::{EffectObserver, Frame};
use ndms_engine::{EffectTouch, Renderer};
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

use super::super::tests::{button, frame_in_viewport};
use super::drag::{drag, handles};
use crate::devices_editor::tests::test_context;

const RATE: u32 = 48_000;
const HEARD: usize = 48_000;
const LENS: u32 = 22;

/// Where to press inside a graph.
#[derive(Clone, Copy)]
enum Grab {
    /// The whole graph is one handle.
    Anywhere,
    /// A cross of presses finds vertical and horizontal lines.
    Lines,
    /// The pointer shape marks each dot.
    Dots,
}
use Grab::{Anywhere, Dots, Lines};

struct Case {
    kind: u32,
    set: Vec<(usize, f32)>,
    tabs: &'static [&'static str],
    grab: Grab,
    /// Parameters whose drag changes the sound.
    heard: Vec<usize>,
    /// Parameters that only move a marker or a display.
    shown: Vec<usize>,
    key: bool,
}

fn case(
    kind: u32,
    set: &[(usize, f32)],
    tabs: &'static [&'static str],
    grab: Grab,
    heard: &[usize],
) -> Case {
    Case {
        kind,
        set: set.to_vec(),
        tabs,
        grab,
        heard: heard.to_vec(),
        shown: vec![],
        key: false,
    }
}

impl Case {
    fn shown(mut self, indices: &[usize]) -> Self {
        self.shown = indices.to_vec();
        self
    }

    fn keyed(mut self) -> Self {
        self.key = true;
        self
    }

    fn name(&self) -> String {
        format!("{} {:?} {:?}", self.kind, self.tabs, self.set)
    }

    fn open(&self, root: &std::path::Path) -> ProjectSession {
        let mut params: Vec<f32> = ndms_effects::builtin_parameters(self.kind)
            .unwrap()
            .iter()
            .map(|parameter| parameter.default)
            .collect();
        for &(index, value) in &self.set {
            params[index] = value;
        }
        let mut device = json!({"builtinKind":self.kind,"params":params});
        let mut tracks = vec![json!({"type":0,"audioClips":[
            {"sample":"samples/input.wav","startBeat":0}]})];
        if self.key {
            device["sidechainSource"] = json!(1);
            device["sidechainTapPre"] = json!(true);
            tracks.push(json!({"type":0,"audioClips":[
                {"sample":"samples/key.wav","startBeat":0}]}));
        }
        tracks[0]["devices"] = json!([device]);
        std::fs::write(
            root.join("project.json"),
            json!({"formatVersion":39,"tracks":tracks}).to_string(),
        )
        .unwrap();
        ProjectSession::new(ProjectDocument::open(root).unwrap())
    }
}

fn tones(hz: &[f32]) -> ndms_media::Audio {
    let level = 0.7 / hz.len() as f32;
    let sample = |i: usize, shift: f32| -> f32 {
        let at = std::f32::consts::TAU * i as f32 / RATE as f32;
        hz.iter().map(|hz| level * (at * hz + shift).sin()).sum()
    };
    ndms_media::Audio {
        sample_rate: RATE,
        frames: (0..2 * HEARD)
            .map(|i| [sample(i, 0.0), sample(i, 0.6)])
            .collect(),
    }
}

/// Play the project from the start, holding the given values throughout.
/// Returns the settled sound and the capture that the Lens scope draws.
fn play(document: &ProjectDocument, held: &[EffectTouch]) -> (Vec<Frame>, Vec<f32>) {
    let mut renderer = Renderer::prepare(document, RATE).unwrap();
    let observer = renderer.observe_effects().remove(0).observer.unwrap();
    for &(target, parameter, value) in held {
        let index = renderer
            .effect_parameter_previews()
            .position(|(effect, index, _)| effect == target && index == parameter)
            .expect("prepared control");
        renderer.set_effect_parameter_preview(index, Some(value));
    }
    let mut output = vec![[0.0; 2]; HEARD];
    for block in output.chunks_mut(512) {
        renderer.process(block);
    }
    // The first part holds the glide from the saved value to the held one.
    let mut capture = vec![0.0; 16_384];
    let count = observer.read_layer_wave(3, &mut capture);
    capture.truncate(count);
    (output.split_off(HEARD * 3 / 4), capture)
}

fn difference(a: &[Frame], b: &[Frame]) -> f32 {
    a.iter()
        .zip(b)
        .flat_map(|(a, b)| [(a[0] - b[0]).abs(), (a[1] - b[1]).abs()])
        .fold(0.0, f32::max)
}

struct Card<'a> {
    ctx: egui::Context,
    song: &'a ProjectSession,
    observer: &'a EffectObserver,
}

impl Card<'_> {
    fn draw(&self, events: Vec<Event>) -> (egui::FullOutput, Vec<Command>) {
        let live = Some((f64::from(RATE), self.observer));
        let size = vec2(320.0, 1600.0);
        let (output, edits, _) = frame_in_viewport(&self.ctx, self.song, events, size, live);
        (output, edits)
    }

    fn press(&self, label: &str) {
        let list = handles(&self.draw(vec![]).0);
        let tab = list
            .iter()
            .find(|handle| handle.label == label)
            .unwrap_or_else(|| panic!("missing {label:?}"));
        let at = tab.rect.center();
        for pressed in [true, false] {
            let events = vec![Event::PointerMoved(at), button(at, pressed)];
            assert!(self.draw(events).1.is_empty(), "{label} is not a view");
        }
    }

    fn grabs(&self, rect: Rect, grab: Grab) -> Vec<Pos2> {
        let along =
            |length: f32, step: f32| (1..(length / step) as usize).map(move |i| i as f32 * step);
        match grab {
            Anywhere => vec![rect.center()],
            Lines => {
                let row = along(rect.width(), 4.0).map(|x| vec2(x, 0.22 * rect.height()));
                let column = along(rect.height(), 4.0).map(|y| vec2(0.45 * rect.width(), y));
                row.chain(column).map(|at| rect.min + at).collect()
            }
            Dots => along(rect.width(), 8.0)
                .flat_map(|x| along(rect.height(), 8.0).map(move |y| vec2(x, y)))
                .map(|at| rect.min + at)
                .filter(|&at| {
                    let output = self.draw(vec![Event::PointerMoved(at)]).0;
                    output.platform_output.cursor_icon == CursorIcon::Move
                })
                .collect(),
        }
    }
}

fn check(case: &Case, root: &std::path::Path) {
    let name = case.name();
    let song = case.open(root);
    let document = song.document();
    let mut renderer = Renderer::prepare(document, RATE).unwrap();
    let readback = renderer.observe_effects().remove(0);
    let mut block = [[0.0; 2]; 512];
    for _ in 0..HEARD / 2 / block.len() {
        renderer.process(&mut block);
    }
    let card = Card {
        ctx: test_context(),
        song: &song,
        observer: readback.observer.as_ref().unwrap(),
    };
    card.ctx.enable_accesskit();
    for tab in case.tabs {
        card.press(tab);
    }
    let params = &document.manifest()["tracks"][0]["devices"][0]["params"];
    let stored = |index: u32| params[index as usize].as_f64().unwrap() as f32;
    let (untouched, capture) = play(document, &[]);
    let mut covered = BTreeSet::new();
    let list = handles(&card.draw(vec![]).0);
    for graph in list.iter().filter(|handle| handle.graph) {
        for (turn, from) in card.grabs(graph.rect, case.grab).into_iter().enumerate() {
            let by = [vec2(24.0, -18.0), vec2(-24.0, 18.0)][turn % 2];
            let result = drag(&card.ctx, &song, from, by, |events| card.draw(events).1);
            let name = format!("{name} {:?} {from:?}", graph.label);
            assert!(result.early.is_empty(), "{name} saved while held");
            let mut manifest: Value = document.manifest().clone();
            let mut saved = BTreeSet::new();
            for edit in &result.saved {
                let &Command::SetDeviceParameter { index, value, .. } = edit else {
                    panic!("{name}: {edit:?}");
                };
                manifest["tracks"][0]["devices"][0]["params"][index] = json!(value);
                saved.insert((index as u32, (value as f32).to_bits()));
            }
            // A held value that ends where it began has nothing to save.
            let held: BTreeSet<_> = result
                .held
                .iter()
                .filter(|touch| touch.2 != stored(touch.1))
                .map(|touch| (touch.1, touch.2.to_bits()))
                .collect();
            assert_eq!(held, saved, "{name}");
            let fresh = saved
                .iter()
                .any(|&(index, _)| covered.insert(index as usize));
            if !fresh {
                continue;
            }
            let (preview, held_capture) = play(document, &result.held);
            let (kept, saved_capture) = play(&document.with_manifest(manifest).unwrap(), &[]);
            let gap = difference(&preview, &kept);
            let change = difference(&preview, &untouched);
            eprintln!("{name}: {saved:?} moves the sound by {change}, held to saved {gap}");
            assert!(gap < 1e-5, "{name}: {gap}");
            let sounds = saved
                .iter()
                .any(|&(index, _)| case.heard.contains(&(index as usize)));
            assert_eq!(change > 1e-3, sounds, "{name}: {change}");
            if case.kind == LENS {
                let trigger = saved.iter().any(|&(index, _)| index == 19);
                assert!(
                    !capture.is_empty() && held_capture == saved_capture,
                    "{name}"
                );
                assert_eq!(held_capture != capture, trigger, "{name}");
            }
        }
    }
    let expected: BTreeSet<_> = case.heard.iter().chain(&case.shown).copied().collect();
    assert_eq!(covered, expected, "{name}");
}

fn run(cases: impl IntoIterator<Item = Case>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("graphs.nota");
    std::fs::create_dir_all(root.join("samples")).unwrap();
    for (name, hz) in [
        ("input", &[55.0, 180.0, 700.0, 2600.0, 9000.0][..]),
        ("key", &[110.0, 440.0, 3000.0][..]),
    ] {
        tones(hz)
            .write_wav(&root.join(format!("samples/{name}.wav")))
            .unwrap();
    }
    for case in cases {
        check(&case, &root);
    }
}

#[test]
fn ceiling_and_level_lines_play_what_they_save() {
    run([
        case(14, &[(1, 12.0)], &["Level"], Lines, &[0]),
        // The loudness target is a mark on the reading. It does not drive the limiter.
        case(14, &[(1, 12.0)], &["Loudness"], Lines, &[]).shown(&[10]),
        case(14, &[(1, 12.0), (11, 1.0)], &[], Lines, &[0]),
        case(18, &[], &["Loudness"], Lines, &[0]),
        case(18, &[(10, 1.0)], &[], Lines, &[0]),
        // With manual gain the target only moves its line.
        case(18, &[(2, 0.0)], &["Loudness"], Lines, &[9]).shown(&[0]),
        case(18, &[(2, 0.0)], &["Meters"], Lines, &[9]),
    ]);
}

#[test]
fn forge_and_chorus_amounts_play_what_they_save_in_every_view() {
    let stages = |routing: f32| {
        [
            (6, routing),
            (15, 1.0),
            (16, 0.4),
            (20, 1.0),
            (21, 0.8),
            (25, 1.0),
        ]
    };
    let forge = [
        (0.0, "Chain"),
        (0.0, "Stage 2"),
        (1.0 / 3.0, "Stage 3"),
        (2.0 / 3.0, "Stage 1"),
        (1.0, "Stage 3"),
    ];
    let views: [&'static [&'static str]; 4] =
        [&["Chain"], &["Stage 1"], &["Stage 2"], &["Stage 3"]];
    run(forge.into_iter().map(|(routing, view)| {
        let tabs = views.into_iter().find(|tabs| tabs[0] == view).unwrap();
        case(17, &stages(routing), tabs, Anywhere, &[0])
    }));
    run([0.0, 0.5, 1.0].into_iter().flat_map(|mode| {
        [&["Delay"][..], &["Detune"][..]].map(|unit| case(25, &[(1, mode)], unit, Anywhere, &[6]))
    }));
}

#[test]
fn prism_crossovers_and_band_dots_play_what_they_save() {
    let bands: [&'static [&'static str]; 3] = [
        &["Band detail", "Low"],
        &["Band detail", "Mid"],
        &["Band detail", "High"],
    ];
    let set = |count: f32, below: f32| {
        let mut set = vec![(2, count)];
        for band in 0..3 {
            let base = 13 + band * 13;
            // The tones lie near -17 dB, so they stay between the thresholds while a dot moves.
            set.extend([
                (base, 0.35),
                (base + 1, 0.5),
                (base + 5, below),
                (base + 6, 0.95),
                (base + 7, 0.75),
            ]);
        }
        set
    };
    run([
        case(21, &set(0.0, 0.0), &["Bands"], Lines, &[3, 4]),
        case(21, &set(0.5, 0.0), &["Bands"], Lines, &[3]),
    ]);
    run(bands.into_iter().enumerate().flat_map(|(band, tabs)| {
        [0.0, 1.0].map(|below| {
            let base = 13 + band * 13;
            let mut heard = vec![base, base + 1, base + 6, base + 7];
            if below == 0.0 {
                heard.push(base + 5);
            }
            case(21, &set(0.0, below), tabs, Dots, &heard)
        })
    }));
}

#[test]
fn vocoder_edges_play_what_they_save() {
    run([
        case(26, &[], &[], Lines, &[1, 2]),
        case(26, &[(0, 1.0), (1, 0.3), (2, 0.6)], &[], Lines, &[1, 2]),
        case(26, &[(8, 1.0)], &[], Lines, &[1, 2]).keyed(),
    ]);
}

#[test]
fn lens_trigger_and_cursors_hold_what_they_save() {
    // Lens passes its input through. The trigger moves the capture, the cursors only read it.
    let handles = [19, 26, 27];
    run([
        case(LENS, &[(0, 0.5)], &[], Lines, &[]).shown(&handles[..1]),
        case(LENS, &[(0, 0.5), (25, 1.0)], &[], Lines, &[]).shown(&handles),
        case(LENS, &[(0, 0.5), (25, 1.0), (28, 1.0)], &[], Lines, &[]).shown(&handles),
        case(
            LENS,
            &[(0, 0.5), (18, 1.0), (25, 1.0), (39, 1.0), (41, 1.0)],
            &[],
            Lines,
            &[],
        )
        .shown(&handles)
        .keyed(),
        // LensViews.cs:336 takes no press while the scope follows the beat.
        case(LENS, &[(0, 0.5), (25, 1.0), (37, 1.0)], &[], Lines, &[]),
    ]);
}
