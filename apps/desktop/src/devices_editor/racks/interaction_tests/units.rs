// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::tests::frame_with_events_at_height;
use egui::{Event, Key, Modifiers};

struct Card {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
    track: TrackId,
    rack: DeviceId,
}

impl Card {
    fn new((session, track, rack): (ProjectSession, TrackId, DeviceId), open: &[&str]) -> Self {
        let mut card = Self {
            ctx: test_context(),
            editor: DeviceEditor {
                selected: Some(rack),
                ..DeviceEditor::default()
            },
            session,
            track,
            rack,
        };
        load(&mut card.editor, &card.session, track);
        for label in open {
            assert!(card.click(label).is_empty(), "{label} only opens a section");
        }
        card
    }

    fn click(&mut self, label: &str) -> Vec<Command> {
        let at = self.position(label);
        self.press_at(at, 1)
    }

    fn frame(&mut self, events: Vec<Event>) -> (egui::FullOutput, Vec<Command>) {
        frame_with_events_at_height(
            &self.ctx,
            &mut self.editor,
            &self.session,
            self.track,
            events,
            1_400.0,
        )
    }

    fn position(&mut self, label: &str) -> egui::Pos2 {
        text_position(&self.frame(vec![]).0.shapes, label)
    }

    fn press_at(&mut self, at: egui::Pos2, clicks: usize) -> Vec<Command> {
        let mut commands = Vec::new();
        for _ in 0..clicks {
            for pressed in [true, false] {
                let events = vec![Event::PointerMoved(at), pointer_button(at, pressed)];
                commands.extend(self.frame(events).1);
            }
        }
        commands
    }

    fn chain(&self) -> ndms_racks::Chain {
        self.session.rack_state(self.rack).unwrap().chains[0].clone()
    }

    fn save(&mut self, commands: Vec<Command>) {
        apply(&mut self.session, &commands);
        load(&mut self.editor, &self.session, self.track);
    }

    fn enter(&mut self, shown: &str, text: &str) {
        assert!(self.click(shown).is_empty());
        self.frame(vec![]);
        assert!(self.frame(vec![Event::Text(text.into())]).1.is_empty());
        let key = |pressed| Event::Key {
            key: Key::Enter,
            physical_key: Some(Key::Enter),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let mut commands = self.frame(vec![key(true)]).1;
        commands.extend(self.frame(vec![key(false)]).1);
        assert_eq!(commands.len(), 1, "{text} makes one edit");
        self.save(commands);
    }

    fn reset(&mut self, name: &str) {
        let at = self.position(name);
        let commands = self.press_at(at, 2);
        assert_eq!(commands.len(), 1, "{name} returns to its default once");
        self.save(commands);
    }
}

/// RackCard.RightPanel.cs 40-61: the level in dB and the pan to 100 on each side.
#[test]
fn f2014_rack_chains_show_and_take_db_and_pan_sides() {
    let mut card = Card::new(
        graph_rack(DeviceKind::Audio, 5),
        &["Chain 1", "Chain settings"],
    );
    let rack = card.rack;
    let mix = RackEdit::SetChainMix {
        chain: 0,
        volume: Some(2.0_f64.sqrt()),
        pan: Some(0.4),
        mute: None,
        solo: None,
        transpose: None,
    };
    card.save(vec![Command::EditRack { rack, edit: mix }]);

    card.enter("+3.0 dB", "-6 dB");
    assert!((card.chain().gain - 0.501_187).abs() < 1e-5);
    card.enter("40R", "25L");
    assert_eq!(card.chain().pan, -0.25);
    card.reset("Chain gain");
    assert_eq!(card.chain().gain, 1.0);
    card.reset("Chain pan");
    assert_eq!(card.chain().pan, 0.0);
}

/// RackCardView.Drum.cs 860-900: a pad pans to 50 on each side and its decay is a time.
#[test]
fn f2014_drum_pads_show_and_take_pan_steps_and_decay_times() {
    let mut card = Card::new(drum_project(), &["Mixer"]);
    let rack = card.rack;
    let mix = RackEdit::SetChainMix {
        chain: 0,
        volume: None,
        pan: Some(0.4),
        mute: None,
        solo: None,
        transpose: None,
    };
    card.save(vec![Command::EditRack { rack, edit: mix }]);
    card.enter("20R", "25L");
    assert_eq!(card.chain().pan, -0.5);

    let mut card = Card::new(drum_project(), &[]);
    card.enter("hold", "200 ms");
    assert!((card.chain().decay - 0.5).abs() < 1e-6);
    card.enter("200 ms", "hold");
    assert_eq!(card.chain().decay, 1.0);
}
