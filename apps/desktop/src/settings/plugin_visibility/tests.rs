// SPDX-License-Identifier: AGPL-3.0-only

use eframe::Storage;

use super::*;
use crate::settings::{Preferences, Settings, tests::Store};

fn descriptor(id: PluginId, name: &str, vendor: &str, instrument: bool) -> PluginDescriptor {
    PluginDescriptor {
        sidechain: None,
        id,
        name: name.into(),
        vendor: Some(vendor.into()),
        instrument,
        category: None,
        version: 1,
    }
}

#[test]
fn f1684_review_rejects_ambiguous_or_stale_matches_and_keeps_one_enabled_variant() {
    let old = PluginId::Vst2(1);
    let new = PluginId::Vst3([2; 16]);
    let ambiguous = PluginId::Vst3([3; 16]);
    let catalog = [
        descriptor(old, "Timbre", "WAVE", true),
        descriptor(new, " timbre ", "Wave ", true),
        descriptor(PluginId::Vst2(2), "Timbre", "Wave", false),
        descriptor(PluginId::Vst2(3), "Timbre", "Another vendor", true),
        descriptor(ambiguous, "Echo", "Wave", false),
        descriptor(PluginId::Vst3([4; 16]), "Echo", "Wave", false),
        descriptor(PluginId::Vst2(4), "Echo", "Wave", false),
        descriptor(PluginId::Vst3([5; 16]), "Unknown", "?", false),
        descriptor(PluginId::Vst2(5), "Unknown", "", false),
    ];
    let mut visibility = Visibility::default();
    assert!(catalog.iter().all(|plugin| visibility.enabled(plugin.id)));
    let initial = visibility.review(&catalog);
    let [entry] = initial.as_slice() else {
        panic!("expected one exact cross-format match: {initial:?}");
    };
    assert_eq!((entry.disabled.id, entry.preferred.id), (old, new));

    visibility.set_enabled(new, false);
    assert!(!visibility.confirm(&catalog, &initial));
    assert!(visibility.enabled(old));

    visibility.set_enabled(new, true);
    visibility.set_enabled(ambiguous, false);
    visibility.move_format(1, 0);
    let revised = visibility.review(&catalog);
    let [entry] = revised.as_slice() else {
        panic!("expected a reversed match: {revised:?}");
    };
    assert_eq!((entry.disabled.id, entry.preferred.id), (new, old));
    let mut rescanned = catalog.to_vec();
    rescanned.push(descriptor(PluginId::Vst2(6), "Timbre", "Wave", true));
    assert!(!visibility.confirm(&rescanned, &revised));
    assert!(visibility.enabled(new));
    assert!(visibility.confirm(&catalog, &revised));
    assert!(!visibility.enabled(new));
    assert!(visibility.enabled(old));
    assert!(!visibility.enabled(ambiguous));
    assert!(visibility.review(&catalog).is_empty());
}

fn frame(
    ctx: &egui::Context,
    settings: &mut Settings,
    catalog: &[PluginDescriptor],
    event: Option<egui::Event>,
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1100., 800.),
            )),
            events: event.into_iter().collect(),
            ..Default::default()
        },
        |ctx| settings.show(ctx, true, catalog, &[], None, |_, _, _| {}),
    )
}

fn click(ctx: &egui::Context, settings: &mut Settings, catalog: &[PluginDescriptor], label: &str) {
    let output = frame(ctx, settings, catalog, None);
    let (id, _) = output
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| {
            node.label() == Some(label) && node.supports_action(egui::accesskit::Action::Click)
        })
        .unwrap_or_else(|| panic!("missing Settings control {label}"));
    frame(
        ctx,
        settings,
        catalog,
        Some(egui::Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target: id,
                data: None,
            },
        )),
    );
}

#[test]
fn f1684_settings_require_confirmation_and_apply_and_persist_or_roll_back_visibility() {
    let vst2 = PluginId::Vst2(10);
    let vst3 = PluginId::Vst3([11; 16]);
    let catalog = [
        descriptor(vst2, "Echo fixture", "Wave", false),
        descriptor(vst3, "Echo fixture", "Wave", false),
    ];
    let mut profile = Store::default();
    profile.set_string("preferences", "(classic:true)".into());
    let mut settings = Settings {
        current: Preferences::load(Some(&profile)),
        ..Settings::default()
    };
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);

    settings.open();
    frame(&ctx, &mut settings, &catalog, None);
    click(&ctx, &mut settings, &catalog, "Plug-ins");
    click(
        &ctx,
        &mut settings,
        &catalog,
        "Echo fixture · VST2 · Wave · Effect",
    );
    assert!(!settings.preview().plugin_visibility.enabled(vst2));
    click(&ctx, &mut settings, &catalog, "Cancel");
    assert!(settings.current.plugin_visibility.enabled(vst2));

    settings.open();
    click(&ctx, &mut settings, &catalog, "Move up VST2");
    click(&ctx, &mut settings, &catalog, "Review duplicates");
    assert!(settings.preview().plugin_visibility.enabled(vst3));
    click(&ctx, &mut settings, &catalog, "Cancel review");
    assert!(settings.preview().plugin_visibility.enabled(vst3));
    click(&ctx, &mut settings, &catalog, "Review duplicates");
    click(&ctx, &mut settings, &catalog, "Hide reviewed duplicates");
    assert!(!settings.preview().plugin_visibility.enabled(vst3));
    assert!(settings.current.plugin_visibility.enabled(vst3));
    click(&ctx, &mut settings, &catalog, "Apply");

    eframe::set_value(&mut profile, "preferences", &settings.current);
    settings.current = Preferences::load(Some(&profile));
    assert!(settings.current.classic);
    assert!(settings.current.plugin_visibility.enabled(vst2));
    assert!(!settings.current.plugin_visibility.enabled(vst3));
    assert_eq!(
        settings.current.plugin_visibility.priority()[0],
        Format::Vst2
    );

    settings.open();
    click(&ctx, &mut settings, &catalog, "Restore defaults");
    assert!(settings.preview().plugin_visibility.enabled(vst3));
    assert_eq!(
        settings.preview().plugin_visibility.priority()[0],
        Format::Vst3
    );
    click(&ctx, &mut settings, &catalog, "Cancel");
    assert!(!settings.current.plugin_visibility.enabled(vst3));

    settings.open();
    click(&ctx, &mut settings, &catalog, "Restore defaults");
    click(&ctx, &mut settings, &catalog, "Apply");
    assert!(settings.current.plugin_visibility.enabled(vst3));
    assert_eq!(
        settings.current.plugin_visibility.priority()[0],
        Format::Vst3
    );
}

#[test]
fn f1666_au_visibility_and_slot_follow_the_complete_component_id() {
    use ndms_session::DeviceKind;
    let effect = "au:aufx:GAIN:Demo".parse().unwrap();
    let synth = "au:aumu:GAIN:Demo".parse().unwrap();
    let catalog = [
        descriptor(effect, "Demo Gain", "Demo", false),
        descriptor(synth, "Demo Note", "Demo", true),
    ];
    for (plugin, role) in catalog
        .iter()
        .zip([DeviceKind::Audio, DeviceKind::Instrument])
    {
        assert_eq!(
            plugin_stage(plugin),
            cfg!(target_os = "macos").then_some(role)
        );
        let mut wrong = plugin.clone();
        wrong.instrument = !wrong.instrument;
        assert_eq!(plugin_stage(&wrong), None);
    }
    let mut settings = Settings::default();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    settings.open();
    frame(&ctx, &mut settings, &catalog, None);
    click(&ctx, &mut settings, &catalog, "Plug-ins");
    click(
        &ctx,
        &mut settings,
        &catalog,
        "Demo Gain · AU · Demo · Effect",
    );
    assert!(!settings.preview().plugin_visibility.enabled(effect));
    assert!(settings.current.plugin_visibility.enabled(effect));
    click(&ctx, &mut settings, &catalog, "Apply");
    let mut profile = Store::default();
    eframe::set_value(&mut profile, "preferences", &settings.current);
    let loaded = Preferences::load(Some(&profile));
    assert!(!loaded.plugin_visibility.enabled(effect));
    assert!(loaded.plugin_visibility.enabled(synth));
}

/// Nota lists plug-ins in a `VirtualizingStackPanel` (PreferencesWindow.PluginManagement.cs:187).
#[test]
fn f1684_a_long_list_lays_out_only_the_rows_in_view_and_keeps_every_row_in_reach() {
    use egui::accesskit::{Action, ActionRequest, TreeUpdate};
    let catalog: Vec<_> = (0..400)
        .map(|n| descriptor(PluginId::Vst2(n + 1), &format!("Row {n:03}"), "Wave", false))
        .collect();
    let mut settings = Settings::default();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    settings.open();
    click(&ctx, &mut settings, &catalog, "Plug-ins");

    let drawn = |output: &egui::FullOutput| {
        let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        });
        texts
            .filter(|text| text.starts_with("Row "))
            .collect::<Vec<_>>()
    };
    let row = |tree: &TreeUpdate, n: usize| {
        let label = format!("Row {n:03} · VST2 · Wave · Effect");
        let find =
            |(id, node): &(_, egui::accesskit::Node)| (node.label() == Some(&label)).then_some(*id);
        tree.nodes.iter().find_map(find)
    };
    let output = frame(&ctx, &mut settings, &catalog, None);
    let shown = drawn(&output);
    assert!((1..30).contains(&shown.len()), "{}", shown.len());
    assert!(shown[0].starts_with("Row 000"));
    let tree = output.platform_output.accesskit_update.unwrap();
    assert!((0..400).all(|n| row(&tree, n).is_some()));

    // A screen reader can press a row that is not in view.
    click(
        &ctx,
        &mut settings,
        &catalog,
        "Row 399 · VST2 · Wave · Effect",
    );
    let visibility = &settings.preview().plugin_visibility;
    assert!(!visibility.enabled(PluginId::Vst2(400)));
    assert!(visibility.enabled(PluginId::Vst2(399)));

    // The focus brings its row into the view and stays there.
    let target = row(&tree, 200).unwrap();
    frame(
        &ctx,
        &mut settings,
        &catalog,
        Some(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target,
            data: None,
        })),
    );
    let mut output = frame(&ctx, &mut settings, &catalog, None);
    for _ in 0..60 {
        output = frame(&ctx, &mut settings, &catalog, None);
    }
    let shown = drawn(&output);
    assert!(
        shown.iter().any(|text| text.starts_with("Row 200")),
        "{shown:?}"
    );
    let tree = output.platform_output.accesskit_update.unwrap();
    assert_eq!((tree.focus, row(&tree, 200)), (target, Some(target)));
}
