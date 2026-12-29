// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, Pos2, Rect, accesskit, vec2};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;
use serde_json::json;

use super::super::{BrowserState, BrowserTarget, Tab};
use crate::theme;

struct BrowserTest {
    context: Context,
    browser: BrowserState,
    session: ProjectSession,
    width: f32,
}

impl BrowserTest {
    fn new(root: &std::path::Path, width: f32) -> Self {
        let context = Context::default();
        theme::install_offscreen(&context, false);
        context.enable_accesskit();
        let mut browser = BrowserState::default();
        browser.configure(Some(root.to_owned()));
        browser.tab = Tab::MidiEffects;
        Self {
            context,
            browser,
            session: ProjectSession::new(ProjectDocument::new()),
            width,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.width, 750.0))),
            events,
            ..Default::default()
        };
        self.context.run(input, |context| {
            egui::CentralPanel::default().show(context, |ui| {
                let commands = self.browser.show_with_target(
                    ui,
                    BrowserTarget {
                        session: &self.session,
                        selected_track: None,
                        plugins: &[],
                        plugin_visibility: &Default::default(),
                        master_selected: false,
                        blocked: false,
                    },
                    0.0,
                );
                assert!(commands.is_empty());
            });
        })
    }

    fn press(&mut self, label: &str) -> egui::FullOutput {
        let frame = self.frame(Vec::new());
        let clickable = |node: &accesskit::Node| {
            node.label() == Some(label) && node.supports_action(accesskit::Action::Click)
        };
        let id = nodes(&frame)
            .iter()
            .find(|(_, node)| clickable(node))
            .map(|(id, _)| *id)
            .unwrap_or_else(|| panic!("Missing {label:?}"));
        self.frame(vec![Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target: id,
                data: None,
            },
        )]);
        self.frame(Vec::new())
    }

    fn point_at(&mut self, pos: Pos2, button: egui::PointerButton) {
        for pressed in [true, false] {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
    }

    fn press_lower(&mut self, label: &str) {
        let output = self.frame(Vec::new());
        let bounds = nodes(&output)
            .iter()
            .filter(|(_, node)| node.label() == Some(label))
            .filter_map(|(_, node)| node.bounds())
            .max_by(|a, b| a.y0.total_cmp(&b.y0))
            .unwrap_or_else(|| panic!("Missing {label:?}"));
        self.point_at(
            egui::pos2(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            ),
            egui::PointerButton::Primary,
        );
    }

    fn open_row_tags(&mut self, row: &str) {
        let output = self.frame(Vec::new());
        let pos = text_position(&output, row).expect("device name");
        self.point_at(pos, egui::PointerButton::Secondary);
        let output = self.frame(Vec::new());
        let tag = text_position(&output, "Tags").expect("device Tags menu");
        self.point_at(tag, egui::PointerButton::Primary);
    }

    fn edit_title(&mut self, title: &str) {
        let output = self.frame(Vec::new());
        let position = text_position(&output, "Name").expect("tag name field");
        self.point_at(position + vec2(15.0, 19.0), egui::PointerButton::Primary);
        self.frame(vec![
            Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers {
                    command: true,
                    ctrl: !cfg!(target_os = "macos"),
                    mac_cmd: cfg!(target_os = "macos"),
                    ..Default::default()
                },
            },
            Event::Text(title.into()),
        ]);
    }

    fn persist(&mut self) {
        self.browser
            .pump_with_audition(&self.context, &mut self.session, None, 0.0, |_, _| {
                panic!("tag operations must not start preview")
            })
            .unwrap();
    }
}

fn nodes(output: &egui::FullOutput) -> &[(accesskit::NodeId, accesskit::Node)] {
    &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
}

fn text_position(output: &egui::FullOutput, needle: &str) -> Option<Pos2> {
    fn position(shape: &egui::Shape, needle: &str, clip: Rect) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == needle && !text.galley.elided => {
                let pos = text.visual_bounding_rect().center();
                clip.contains(pos).then_some(pos)
            }
            egui::Shape::Vec(group) => group.iter().find_map(|shape| position(shape, needle, clip)),
            _ => None,
        }
    }

    output
        .shapes
        .iter()
        .find_map(|shape| position(&shape.shape, needle, shape.clip_rect))
}

fn shows_color(output: &egui::FullOutput, color: egui::Color32) -> bool {
    fn has_color(shape: &egui::Shape, color: egui::Color32) -> bool {
        match shape {
            egui::Shape::Rect(rect) => rect.stroke.color == color,
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| has_color(shape, color)),
            _ => false,
        }
    }

    output
        .shapes
        .iter()
        .any(|shape| has_color(&shape.shape, color))
}

#[test]
fn f1765_files_options_control_tree_extensions_and_all_device_categories_after_restart() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = BrowserTest::new(temp.path(), 600.0);
    let files = || {
        ["Pulse.WAV", "Guide.mid"]
            .map(|name| super::super::library::Entry::new(temp.path().join(name), String::new()))
            .to_vec()
    };
    app.browser.library = files();
    let stamp = app.session.stamp();
    app.press("Shape");
    let output = app.press("Files");
    for label in ["Pulse.WAV", "Guide.mid", "wav", "mid"] {
        assert!(text_position(&output, label).is_some(), "{label}");
    }
    let output = app.press("Browser view options");
    for label in [
        "Show type tags",
        "Show categories",
        "Group by source",
        "Favorites first",
        "Edit Tags",
        "Warp loops to project tempo",
        "Transpose to project key",
    ] {
        assert!(text_position(&output, label).is_some(), "{label}");
    }
    app.press("Show type tags");
    app.press("Warp loops to project tempo");
    app.press("Transpose to project key");
    app.press("Show categories");
    let output = app.press("MIDI Effects");
    assert!(text_position(&output, "Generate").is_none());
    assert!(text_position(&output, "Arp").is_some());
    assert!(text_position(&output, "Stacked intervals").is_none());
    assert_eq!(app.session.stamp(), stamp);
    app.persist();
    let mut reopened = BrowserTest::new(temp.path(), 600.0);
    assert_eq!(reopened.browser.preferences.warp_loops, Some(false));
    assert!(reopened.browser.preferences.match_key);
    reopened.browser.library = files();
    let output = reopened.press("Files");
    assert!(text_position(&output, "Pulse.WAV").is_some());
    assert!(text_position(&output, "Guide.mid").is_some());
    assert!(text_position(&output, "wav").is_none());
    assert!(text_position(&output, "mid").is_none());
    reopened.press("Presets");
    reopened.press("Browser view options");
    reopened.press("Show categories");
    let output = reopened.press("MIDI Effects");
    assert!(text_position(&output, "Generate").is_some());
    assert!(text_position(&output, "Arp").is_some());
    reopened.press("Projects");
    reopened.press("Browser view options");
    reopened.press("Edit Tags");
    assert!(text_position(&reopened.frame(vec![]), "Add tag").is_some());
}

#[test]
fn f1765_a_long_file_name_keeps_the_row_before_its_type_tag() {
    let temp = tempfile::tempdir().unwrap();
    let name = "Synthetic impulse for a narrow row.wav";
    let mut app = BrowserTest::new(temp.path(), 600.0);
    app.browser.library = vec![super::super::library::Entry::new(
        temp.path().join(name),
        String::new(),
    )];
    app.press("Files");
    let mut shown = Vec::new();
    for width in (200..=600).step_by(5) {
        app.width = width as f32;
        app.frame(vec![]);
        let output = app.frame(vec![]);
        shown.push((
            text_position(&output, name).is_some(),
            text_position(&output, "wav").is_some(),
        ));
    }
    assert!(shown.is_sorted());
    for row in [(false, false), (true, false), (true, true)] {
        assert!(shown.contains(&row), "{row:?}");
    }
    assert!(!shown.contains(&(false, true)));
}

#[test]
fn f1836_one_filter_follows_the_device_tabs_and_clears_on_delete() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = BrowserTest::new(temp.path(), 600.0);
    let stamp = app.session.stamp();
    app.browser.preferences.devices = serde_json::from_value(json!({
        "favorites": ["instrument:aurora", "audio:utility", "midi:scale"],
        "tags": {"instrument:volt": ["Lead"], "audio:amp": ["Lead"], "midi:chord": ["Lead"]}
    }))
    .unwrap();
    app.press("Generate");
    let output = app.press("Favorites");
    assert!(text_position(&output, "No matches").is_some());
    for (tab, expected) in [("Instruments", "★ Aurora"), ("Audio Effects", "★ Utility")] {
        let output = app.press(tab);
        assert!(text_position(&output, "1 built-in · 0 plug-ins").is_some());
        assert!(text_position(&output, expected).is_some());
    }
    app.press("Lead");
    app.press("Files");
    for (tab, expected) in [
        ("Instruments", "Volt"),
        ("MIDI Effects", "Chord"),
        ("Audio Effects", "Valve"),
    ] {
        let output = app.press(tab);
        assert!(text_position(&output, "1 built-in · 0 plug-ins").is_some());
        assert!(text_position(&output, expected).is_some());
    }
    app.press("Browser view options");
    app.press("Edit Tags");
    app.press_lower("Lead");
    app.press("Delete tag…");
    app.press("Delete tag");
    app.press("Close");
    let output = app.press("MIDI Effects");
    assert!(text_position(&output, "Lead").is_none());
    assert!(text_position(&output, "Arp").is_some());
    assert!(text_position(&output, "★ Scale").is_none());
    assert_eq!(app.session.stamp(), stamp);
}

#[test]
fn f1836_tags_keep_the_order_in_which_they_were_made() {
    let red = egui::Color32::from_rgb(0xE0, 0x55, 0x4E);
    let blue = egui::Color32::from_rgb(0x5A, 0x7D, 0xE0);
    let temp = tempfile::tempdir().unwrap();
    let mut app = BrowserTest::new(temp.path(), 900.0);
    let path = app.browser.settings_path().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    // Tags saved before their order was kept stay sorted by name, in front of the new ones.
    let saved = json!({"devices": {"tags": {"midi:scale": ["Old Two", "Old One"]}}});
    std::fs::write(path, saved.to_string()).unwrap();
    app.browser.configure(Some(temp.path().to_owned()));
    for (title, color) in [("Zulu", "Red"), ("Alpha", "Blue"), ("Mike", "Green")] {
        app.press("Browser view options");
        app.press("Edit Tags");
        app.press("Add tag");
        app.edit_title(title);
        app.press(color);
        app.press("Close");
    }
    for title in ["Alpha", "Zulu"] {
        app.open_row_tags("Arp");
        app.press_lower(title);
    }
    app.press("Browser view options");
    app.press("Edit Tags");
    app.press_lower("Mike");
    app.edit_title("Bravo");
    app.press("Close");
    app.persist();

    for app in [&mut app, &mut BrowserTest::new(temp.path(), 900.0)] {
        let output = app.frame(Vec::new());
        let left = |title| text_position(&output, title).unwrap().x;
        let chips = ["Favorites", "Old One", "Old Two", "Zulu", "Alpha", "Bravo"].map(left);
        assert!(chips.is_sorted(), "{chips:?}");
        let dots: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().starts_with('●') => {
                    Some(&text.galley.job.sections)
                }
                _ => None,
            })
            .flatten()
            .map(|dot| dot.format.color)
            .filter(|color| [red, blue].contains(color))
            .collect();
        assert_eq!(dots, [red, blue]);
    }
}

#[test]
fn f1836_a_seventeenth_long_tag_persists_and_filters_the_assigned_device() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = BrowserTest::new(temp.path(), 900.0);
    let tags: Vec<_> = (0..16).map(|index| format!("Tag {index}")).collect();
    app.browser.preferences.devices = serde_json::from_value(json!({
        "tags": {"midi:arpeggiator": tags}
    }))
    .unwrap();
    let title = "Arpeggiators for expressive chords";
    app.open_row_tags("Arp");
    app.press("New tag…");
    app.edit_title(title);
    app.press("Close");
    app.persist();
    let mut restarted = BrowserTest::new(temp.path(), 900.0);
    // The newest tag comes last (BrowserLibraryService.cs:78), so it is in the overflow menu.
    let output = restarted.frame(Vec::new());
    let more = nodes(&output)
        .iter()
        .filter_map(|(_, node)| node.label())
        .find(|label| label.starts_with('+'))
        .expect("overflow control")
        .to_owned();
    restarted.press(&more);
    let output = restarted.press(title);
    assert!(text_position(&output, "Arp").is_some());
    assert!(text_position(&output, "Scale").is_none());
    assert!(text_position(&output, "Tag 0").is_some());
}

#[test]
fn tag_editor_renames_and_recolors_without_losing_assignments() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = BrowserTest::new(temp.path(), 900.0);
    // The previous on-disk format stored title strings on device rows without definitions.
    let path = app.browser.settings_path().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        json!({"devices":{"tags":{"midi:arpeggiator":["legacy"], "midi:scale":["other"]}}})
            .to_string(),
    )
    .unwrap();
    app.browser.configure(Some(temp.path().to_owned()));

    let output = app.press("legacy");
    assert!(text_position(&output, "Arp").is_some());
    assert!(text_position(&output, "Scale").is_none());

    app.press("Browser view options");
    app.press("Edit Tags");
    app.press_lower("legacy");
    app.edit_title("Rhythm");
    app.press("Blue");
    let output = app.press("Close");
    assert!(text_position(&output, "legacy").is_none());
    assert!(text_position(&output, "Rhythm").is_some());
    assert!(text_position(&output, "Arp").is_some());
    assert!(text_position(&output, "Scale").is_none());
    assert!(shows_color(
        &output,
        egui::Color32::from_rgb(0x5A, 0x7D, 0xE0)
    ));

    app.persist();
    let mut restarted = BrowserTest::new(temp.path(), 900.0);
    let output = restarted.press("Rhythm");
    assert!(text_position(&output, "Arp").is_some());
    assert!(text_position(&output, "Scale").is_none());
    assert!(shows_color(
        &output,
        egui::Color32::from_rgb(0x5A, 0x7D, 0xE0)
    ));
    let output = restarted.press("other");
    assert!(text_position(&output, "Arp").is_none());
    assert!(text_position(&output, "Scale").is_some());
}

#[test]
fn tag_strip_fits_exactly_one_measured_row_before_collapsing_the_suffix() {
    let context = Context::default();
    theme::install_offscreen(&context, false);
    context.enable_accesskit();
    let library =
        serde_json::from_value(json!({"tags":{"device":["Alpha", "Bravo", "Charlie"]}})).unwrap();
    let draw = |width| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 100.0))),
            ..Default::default()
        };
        context.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    super::Filter::default().show(ui, &library);
                });
        })
    };
    let wide = draw(600.0);
    let bounds = |frame: &egui::FullOutput, label: &str| {
        nodes(frame)
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("Missing {label}"))
            .1
            .bounds()
            .unwrap()
    };
    let first = bounds(&wide, "Favorites");
    let last = bounds(&wide, "Charlie");
    assert_eq!(first.height(), 20.0);
    assert_eq!(bounds(&wide, "Alpha").x0 - first.x1, 5.0);
    let width = (last.x1 - first.x0) as f32;
    let exact = draw(width);
    assert!(text_position(&exact, "Charlie").is_some());
    let narrow = draw(width - 1.0);
    assert!(text_position(&narrow, "Charlie").is_none());
    let more = bounds(&narrow, "+1");
    assert_eq!(more.y0, first.y0);
    assert!(more.x1 < last.x1);
    assert!(text_position(&draw(48.0), "+4").is_some());
}

#[test]
fn tag_overflow_keeps_one_header_row_and_filters_from_the_popup() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = BrowserTest::new(temp.path(), 270.0);
    let path = app.browser.settings_path().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        json!({
            "devices": {
                "tags": {
                    "midi:arpeggiator": ["Alpha category tag", "Bravo category tag", "Charlie category tag"],
                    "midi:scale": ["Delta category tag", "Echo category tag", "Zulu category tag"]
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    app.browser.configure(Some(temp.path().to_owned()));

    let output = app.frame(Vec::new());
    let more = nodes(&output)
        .iter()
        .filter_map(|(_, node)| node.label())
        .find(|label| label.starts_with('+') && label[1..].parse::<usize>().is_ok())
        .expect("overflow control")
        .to_owned();
    let favorites = text_position(&output, "Favorites").unwrap();
    let overflow = text_position(&output, &more).unwrap();
    assert!((favorites.y - overflow.y).abs() < 2.0);
    assert!(text_position(&output, "Zulu category tag").is_none());
    let output = app.press(&more);
    assert!(text_position(&output, "Zulu category tag").is_some());
    let output = app.press("Zulu category tag");
    assert!(text_position(&output, "Scale").is_some());
    assert!(text_position(&output, "Arp").is_none());
    assert!(text_position(&output, "Zulu category tag").is_none());

    let output = app.press(&more);
    assert!(text_position(&output, "Zulu category tag").is_some());
    let output = app.press("Zulu category tag");
    assert!(text_position(&output, "Arp").is_some());
    assert!(text_position(&output, "Scale").is_some());
}

#[test]
fn tagging_from_device_context_menu_creates_assigns_clears_and_deletes() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = BrowserTest::new(temp.path(), 900.0);
    app.open_row_tags("Arp");
    app.press("New tag…");
    app.edit_title("Groove");
    app.press("Close");

    let output = app.press("Groove");
    assert!(text_position(&output, "Arp").is_some());
    assert!(text_position(&output, "Scale").is_none());

    app.open_row_tags("Arp");
    app.press_lower("Groove");
    let output = app.frame(Vec::new());
    assert!(text_position(&output, "No matches").is_some());
    assert!(text_position(&output, "Groove").is_some());

    app.press("Groove");
    app.open_row_tags("Scale");
    app.press_lower("Groove");
    let output = app.press("Groove");
    assert!(text_position(&output, "Scale").is_some());
    assert!(text_position(&output, "Arp").is_none());

    app.press("Browser view options");
    app.press("Edit Tags");
    app.press_lower("Groove");
    let output = app.press("Delete tag…");
    assert!(text_position(&output, "Delete this tag and clear its assignments?").is_some());
    app.press("Delete tag");
    let output = app.press("Close");
    assert!(text_position(&output, "Groove").is_none());
    assert!(text_position(&output, "Scale").is_some());
    assert!(text_position(&output, "Arp").is_some());
}

/// TagEditorWindow.cs:85-131, BrowserLibraryService.cs:75-90.
#[test]
fn f1991_the_tag_editor_saves_each_change_without_a_save_button() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = BrowserTest::new(temp.path(), 900.0);
    let titles = |app: &BrowserTest| {
        let tags = app.browser.preferences.devices.tags.listed();
        let row = |(_, title, color)| (title, color);
        tags.into_iter().map(row).collect::<Vec<(String, _)>>()
    };
    let gold = [0xC8, 0xA2, 0x4B];
    let blue = [0x5A, 0x7D, 0xE0];

    // "New tag…" makes the tag and marks the device before anything is typed.
    app.open_row_tags("Arp");
    let output = app.press("New tag…");
    assert!(text_position(&output, "Save tag").is_none());
    assert_eq!(titles(&app), [("New tag".into(), gold)]);
    let marked = |app: &BrowserTest, id: &str| {
        let tags = &app.browser.preferences.devices.tags;
        tags.assigned("midi:arpeggiator", id)
    };
    let id = app.browser.preferences.devices.tags.listed().remove(0).0;
    assert!(marked(&app, &id));

    // A colour is kept at once, and a name when the field is left.
    app.press("Blue");
    assert_eq!(titles(&app), [("New tag".into(), blue)]);
    app.edit_title("Groove");
    app.press("Add tag");
    assert_eq!(
        titles(&app),
        [("Groove".into(), blue), ("New tag".into(), gold)]
    );

    // Two tags may share a name, and an empty name keeps the old one.
    app.edit_title("Groove");
    app.press("Close");
    assert_eq!(
        titles(&app),
        [("Groove".into(), blue), ("Groove".into(), gold)]
    );
    app.press("Browser view options");
    app.press("Edit Tags");
    app.press("Add tag");
    app.edit_title("  ");
    app.press("Close");
    let kept = [
        ("Groove".into(), blue),
        ("Groove".into(), gold),
        ("New tag".into(), gold),
    ];
    assert_eq!(titles(&app), kept);
    app.persist();
    let restarted = BrowserTest::new(temp.path(), 900.0);
    assert_eq!(titles(&restarted), kept);
    assert!(marked(&restarted, &id));
}
