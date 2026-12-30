// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

const COMMAND: Modifiers = Modifiers::COMMAND;
const ALT: Modifiers = Modifiers::ALT;
const SHIFT: Modifiers = Modifiers::SHIFT;
const CTRL: Modifiers = Modifiers::CTRL;

fn chord(modifiers: Modifiers, key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(modifiers, key)
}

fn run(events: Vec<Event>, modifiers: Modifiers, ctx: &Context, frame: impl FnMut(&Context)) {
    let input = egui::RawInput {
        events,
        modifiers,
        ..Default::default()
    };
    let _ = ctx.run(input, frame);
}

/// ReservedKeys.cs:23 to 41, and nothing else.
#[test]
fn f2043_each_system_reserves_the_keys_that_nota_lists() {
    let mac = [
        chord(COMMAND, Key::Q),
        chord(COMMAND, Key::H),
        chord(COMMAND | ALT, Key::H),
        chord(COMMAND, Key::Tab),
        chord(COMMAND | SHIFT, Key::Tab),
        chord(COMMAND, Key::Space),
        chord(CTRL, Key::Space),
        chord(COMMAND, Key::Backtick),
        chord(COMMAND | SHIFT, Key::Num3),
        chord(COMMAND | SHIFT, Key::Num4),
        chord(COMMAND | SHIFT, Key::Num5),
        chord(COMMAND | CTRL, Key::Q),
        chord(COMMAND | ALT, Key::Escape),
    ];
    let windows = [
        chord(ALT, Key::F4),
        chord(ALT, Key::Tab),
        chord(ALT | SHIFT, Key::Tab),
        chord(ALT, Key::Escape),
        chord(ALT, Key::Space),
        chord(COMMAND, Key::Escape),
        chord(COMMAND | SHIFT, Key::Escape),
        chord(COMMAND | ALT, Key::Delete),
    ];
    let linux = [
        chord(ALT, Key::F4),
        chord(ALT, Key::Tab),
        chord(ALT | SHIFT, Key::Tab),
        chord(COMMAND | ALT, Key::Delete),
    ]
    .into_iter()
    .chain(FUNCTION_KEYS.map(|key| chord(COMMAND | ALT, key)))
    .collect::<Vec<_>>();
    for (platform, listed, controls) in [
        (Platform::Mac, &mac[..], &[Modifiers::NONE, CTRL][..]),
        (Platform::Windows, &windows, &[Modifiers::NONE]),
        (Platform::Linux, &linux, &[Modifiers::NONE]),
    ] {
        for &control in controls {
            for held in 0..8 {
                let modifiers = Modifiers {
                    alt: held & 1 != 0,
                    command: held & 2 != 0,
                    shift: held & 4 != 0,
                    ..control
                };
                for &key in Key::ALL {
                    let binding = chord(modifiers, key);
                    assert_eq!(
                        reserved(platform, binding),
                        listed.contains(&binding),
                        "{platform:?} {binding:?}"
                    );
                }
            }
        }
    }
}

/// KeyBindings.cs:124 to 143.
#[test]
fn f2043_the_keys_that_walk_a_list_stay_with_its_view() {
    for (id, binding) in [
        (BrowserUp, chord(Modifiers::NONE, Key::Enter)),
        (BrowserEditPath, chord(Modifiers::NONE, Key::ArrowDown)),
        (ModularFit, chord(Modifiers::NONE, Key::Space)),
        (LaunchSelection, chord(Modifiers::NONE, Key::ArrowLeft)),
        (RenameSession, chord(SHIFT, Key::ArrowUp)),
        (InsertScene, chord(ALT, Key::ArrowRight)),
    ] {
        assert_eq!(refusal(id, binding), Some(Refusal::Navigation), "{id:?}");
        assert_eq!(refusal(Save, binding), None, "{binding:?}");
    }
    assert_eq!(refusal(InsertScene, chord(COMMAND, Key::ArrowUp)), None);
    assert_eq!(refusal(BrowserUp, chord(SHIFT, Key::Enter)), None);
}

/// Notes and the focused views share a key, as KeyBindings.cs:175 lets them.
#[test]
fn f2043_a_typed_note_keeps_its_key_beside_a_view_that_takes_it_first() {
    let prefs = Preferences::default();
    let bare = |key| chord(Modifiers::NONE, key);
    for id in [
        RollSplitNotes,
        EnvelopeMoveUp,
        ModularBypass,
        BrowserBack,
        RenameSession,
    ] {
        assert!(
            prefs
                .conflicts_for(id, Slot::Alternative, bare(Key::S))
                .is_empty(),
            "{id:?}"
        );
    }
    for id in [Save, NudgeLeft, PianoC] {
        assert_eq!(
            prefs.conflicts_for(id, Slot::Alternative, bare(Key::S)),
            [(PianoD, Slot::Primary)]
        );
    }
}

#[test]
fn f2043_a_shifted_symbol_is_named_after_its_key() {
    let press = |key, physical_key, modifiers| Event::Key {
        key,
        physical_key,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let mut events = [
        press(Key::Exclamationmark, Some(Key::Num1), SHIFT),
        press(Key::Colon, Some(Key::Period), SHIFT),
        press(Key::Questionmark, None, SHIFT),
        press(Key::Colon, Some(Key::Quote), Modifiers::NONE),
        press(Key::S, Some(Key::O), SHIFT),
    ];
    name_shifted_keys(&mut events);
    let named = events.map(|event| match event {
        Event::Key { key, .. } => key,
        _ => unreachable!(),
    });
    assert_eq!(
        named,
        [Key::Num1, Key::Period, Key::Slash, Key::Colon, Key::S]
    );
}

#[test]
fn f2043_a_saved_shifted_symbol_keeps_its_command() {
    let chord = |key| chord(COMMAND | SHIFT, key);
    let mut old = Preferences::default();
    old.shortcuts.insert(Export, chord(Key::Exclamationmark));
    old.alternate_shortcuts
        .insert(Export, Some(chord(Key::Questionmark)));
    old.alternate_shortcuts.insert(Open, None);
    let mut storage = super::super::tests::Store::default();
    eframe::set_value(&mut storage, "preferences", &old);
    let loaded = Preferences::load(Some(&storage));
    assert_eq!(
        loaded.bindings(Export),
        [Some(chord(Key::Num1)), Some(chord(Key::Slash))]
    );
    assert_eq!(loaded.bindings(Open)[1], None);
}

/// egui-winit sends these events for ⌘X, ⌘C and ⌘V, also with Shift or Alt held.
#[test]
fn f2043_clipboard_keys_run_the_command_that_has_them_now() {
    let ctx = Context::default();
    let mut prefs = Preferences::default();
    let released = |modifiers| Event::Key {
        key: Key::V,
        physical_key: Some(Key::V),
        pressed: false,
        repeat: false,
        modifiers,
    };
    let runs = |prefs: &Preferences, event, modifiers, id| {
        let mut ran = false;
        run(vec![event], modifiers, &ctx, |ctx| {
            prefs.restore_rebound_clipboard_keys(ctx);
            ran |= ctx.input_mut(|input| prefs.consume(input, id));
        });
        ran
    };
    // The default for the other view, which a plain copy used to swallow.
    assert!(runs(&prefs, Event::Copy, COMMAND | SHIFT, EditCopyAcross));
    assert!(!runs(&prefs, Event::Copy, COMMAND, EditCopy));
    prefs.shortcuts.insert(Save, chord(COMMAND, Key::X));
    prefs.cleared_shortcuts.insert(EditCut);
    assert!(runs(&prefs, Event::Cut, COMMAND, Save));
    prefs.shortcuts.insert(Open, chord(COMMAND, Key::V));
    prefs.cleared_shortcuts.insert(EditPaste);
    assert!(runs(&prefs, Event::Paste("text".into()), COMMAND, Open));
    assert!(!runs(&prefs, released(COMMAND), COMMAND, Open));
    // An empty system clipboard sends no paste at all, only the release.
    assert!(runs(&prefs, released(COMMAND), COMMAND, Open));
    assert!(!runs(
        &prefs,
        released(Modifiers::NONE),
        Modifiers::NONE,
        Open
    ));
}
