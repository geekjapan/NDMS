// SPDX-License-Identifier: AGPL-3.0-only
// The sound list follows DeviceChainView.Instruments.cs:141-182 and DeviceChainView.Shell.cs:376-400
// at ea4778c2.

use super::*;

const FACTORY: [&str; 10] = [
    "Felt Piano",
    "Felt Piano Soft",
    "Felt Piano Bright",
    "Music Box",
    "Glass Mallets",
    "Nylon Guitar",
    "Brass Pluck",
    "Brass Lead",
    "Warm Pad",
    "Warm Pad Filtered",
];

/// A Mosaic with a named program, its volume moved and its card kept large.
fn named() -> Harness {
    let mut h = Harness::new();
    let sample = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.125; 2]; 64],
        }),
        1,
    )
    .unwrap();
    let (preview, _) = h
        .session
        .preview_mosaic_program(
            h.session.stamp(),
            Some(h.track),
            "Map test",
            &PROGRAM.replacen('\n', "\nname My%20Map\n", 1),
            vec![sample],
            &[("volume", 0.25), ("view", 0.0)],
        )
        .unwrap();
    h.session.commit_preview(preview).unwrap();
    h
}

fn program(h: &Harness) -> String {
    h.session.mosaic_layout(h.track).unwrap().name
}

fn values(h: &Harness) -> Vec<f32> {
    let document = h.session.document();
    ndms_instruments::read_parameter_values(
        document,
        &document.manifest()["tracks"][0]["instrument"],
    )
    .unwrap()
}

fn parameter(id: &str) -> usize {
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == KIND)
        .unwrap()
        .parameters
        .iter()
        .position(|parameter| parameter.id == id)
        .unwrap()
}

/// Clicks something in the list, and applies what it leads to as one edit.
fn pick(h: &mut Harness, label: &str) {
    let point = text_position(&h.render().shapes, label);
    let before = h.session.stamp();
    let (_, mut commands) = h.frame(vec![
        Event::PointerMoved(point),
        button(point, true),
        button(point, false),
    ]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while commands.is_empty() {
        assert!(std::time::Instant::now() < deadline, "{label} never loaded");
        std::thread::sleep(std::time::Duration::from_millis(5));
        commands = h.frame(vec![]).1;
    }
    h.session.apply_manual(before, &commands).unwrap();
}

/// Opens the list and takes a step from its menu.
fn step(h: &mut Harness, label: &str) {
    let held = match program(h) {
        name if name.is_empty() => "Init".to_owned(),
        name => name,
    };
    let output = h.render();
    // The button before the list is also called Init.
    let caption = output
        .shapes
        .iter()
        .rev()
        .find_map(|shape| find_text_position(std::slice::from_ref(shape), &held))
        .unwrap();
    h.click(caption);
    pick(h, label);
}

/// The rows of the open list, top to bottom.
fn rows(output: &FullOutput) -> Vec<String> {
    let mut rows: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Text(text) => Some((text.pos.y, text.galley.text().to_owned())),
            _ => None,
        })
        .filter(|(_, text)| {
            FACTORY.contains(&text.as_str()) || text == "Init" || text.starts_with("My Map")
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, text)| text).collect()
}

#[test]
fn f1760_the_card_lists_its_program_and_every_factory_sound() {
    let mut h = named();
    let caption = text_position(&h.render().shapes, "My Map");
    h.click(caption);
    let open = rows(&h.render());
    let list: Vec<_> = ["Init", "My Map"].into_iter().chain(FACTORY).collect();
    assert!(
        open.windows(list.len()).any(|rows| rows == list),
        "{open:?}"
    );

    // Naming the program again changes nothing.
    let stamp = h.session.stamp();
    let output = h.render();
    let row = output
        .shapes
        .iter()
        .rev()
        .find_map(|shape| find_text_position(std::slice::from_ref(shape), "My Map"))
        .unwrap();
    h.click(row);
    for _ in 0..3 {
        h.render();
    }
    assert_eq!(h.session.stamp(), stamp);
}

#[test]
fn f1760_a_sound_of_the_card_replaces_the_program_in_one_edit() {
    let mut h = named();
    let before = h.session.document().manifest()["tracks"][0]["instrument"].clone();
    let (volume, view) = (parameter("volume"), parameter("view"));
    assert_eq!((values(&h)[volume], values(&h)[view]), (0.25, 0.0));
    let caption = text_position(&h.render().shapes, "My Map");
    h.click(caption);
    let revision = h.session.stamp().revision;
    pick(&mut h, "Music Box");
    assert_eq!(h.session.stamp().revision, revision + 1);
    assert_eq!(program(&h), "Music Box");
    assert_eq!(h.zones().len(), 20);
    // Every setting is the sound's own or the default, and the card keeps its size.
    let defaults = ndms_instruments::parameter_values(KIND, None).unwrap();
    assert_eq!(values(&h)[volume], defaults[volume]);
    assert_eq!(values(&h)[view], 0.0);
    assert!(
        rendered_pcm(h.session.document())
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 0.001)
    );
    text_position(&h.render().shapes, "Music Box");

    // A moved setting marks the sound.
    let track = h.track;
    let device = h
        .session
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let edit = Command::SetDeviceParameter {
        device,
        index: volume,
        value: 0.1,
    };
    h.session.apply_manual(h.session.stamp(), &[edit]).unwrap();
    text_position(&h.render().shapes, "Music Box *");
    h.session.undo(h.session.stamp()).unwrap();

    let after = h.session.document().manifest().clone();
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(
        h.session.document().manifest()["tracks"][0]["instrument"],
        before
    );
    text_position(&h.render().shapes, "My Map");
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(h.session.document().manifest(), &after);

    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Sound.nota");
    ndms_storage::save_as(h.session.document(), &bundle).unwrap();
    let mut reopened =
        Harness::with_session(ProjectSession::new(ProjectDocument::open(&bundle).unwrap()));
    assert_eq!(program(&reopened), "Music Box");
    text_position(&reopened.render().shapes, "Music Box");
}

#[test]
fn f1760_the_steps_walk_from_init_through_the_sounds_and_back() {
    let mut h = named();
    // The program that is no preset comes first, so the step before it is Init.
    step(&mut h, "Previous preset");
    assert_eq!((program(&h).as_str(), h.zones().len()), ("", 0));
    step(&mut h, "Previous preset");
    assert_eq!(program(&h), "Warm Pad Filtered");
    step(&mut h, "Previous preset");
    assert_eq!(program(&h), "Warm Pad");
    step(&mut h, "Next preset");
    assert_eq!(program(&h), "Warm Pad Filtered");
    step(&mut h, "Next preset");
    assert_eq!((program(&h).as_str(), h.zones().len()), ("", 0));
}
