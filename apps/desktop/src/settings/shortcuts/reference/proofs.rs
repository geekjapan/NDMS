// SPDX-License-Identifier: AGPL-3.0-only

//! Every row of the mouse and context reference names the tests that perform its gesture.

use super::*;

type Proof = (&'static str, &'static [&'static str]);

#[rustfmt::skip]
const PROOFS: &[(&str, &[Proof])] = &[
    ("View", &[
        ("Press and release Alt", &["f1946_keyboard_focus_alt_chords_and_ime_keep_text_editing"]),
        ("Double-click a panel edge", &["f2011_dock_edges_drag_reset_and_restore_after_the_window_grows"]),
        ("Double-click a track header", &["f2154_track_header_double_click_opens_the_devices"]),
        ("Double-click a clip", &["the_arrangement_double_click_opens_selected_clips_in_the_dock_and_detached_editor"]),
        ("Drag the track list edge", &["f0170_resize_divider_and_selected_rows_preserves_timeline_and_project"]),
    ]),
    ("Transport", &[
        ("Double-click loop brace", &["f0142_brace_previews_then_commits_one_meter_snapped_edit_and_keeps_seek"]),
        ("Drag loop brace or either edge", &["f0142_brace_previews_then_commits_one_meter_snapped_edit_and_keeps_seek"]),
        ("Right-click ruler", &["f0120_show_playhead_by_shortcut_menu_and_ruler_preserves_transport_and_edits"]),
        ("Click position readout", &["f0120_position_and_rulers_switch_using_meter_and_integrated_tempo"]),
        ("Right-click metronome", &["f2154_metronome_options_set_the_count_in_and_remember_it"]),
    ]),
    ("Arrangement", &[
        ("Ctrl+drag clip body", &["copy_drag_uses_press_modifiers_and_live_snap_then_selects_only_the_new_clip"]),
        ("Ctrl+Shift+drag clip body", &["copy_drag_uses_press_modifiers_and_live_snap_then_selects_only_the_new_clip"]),
        ("Drag bottom-right clip corner", &["f0170_loop_corner_then_alt_slip_changes_only_the_phase"]),
        ("Alt+drag looped clip", &["f0170_loop_corner_then_alt_slip_changes_only_the_phase"]),
        ("Alt+drag MIDI clip edge", &["f0170_midi_trim_hides_notes_to_one_grid_step_and_stretch_scales_them_from_either_edge"]),
        ("Drag below the last track", &["dragging_below_the_last_row_previews_then_moves_in_source_order"]),
        ("Shift+drag empty space", &["f0170_shift_drag_over_clips_and_from_below_selects_time_on_the_grid"]),
        ("Drag a selected automation range", &["selected_volume_moves_vertically_with_fine_preview_escape_and_one_undo"]),
        ("Ctrl+drag beat in Tempo lane", &["control_drag_previews_the_grid_and_midi_against_audio_and_commits_once"]),
        ("Ctrl+wheel", &["playing_arrangement_zoom_keeps_the_pointer_beat_and_selected_clip"]),
        ("Ctrl+Alt+wheel", &["f2154_control_alt_wheel_sizes_the_row_under_its_header_or_every_track"]),
        ("Shift+click / Ctrl+click headers", &["header_selection_range_add_remove_and_select_all_drive_atomic_track_edits"]),
        ("Right-click selected headers", &["f1933_track_header_menu_orders_actions_and_deletes_the_captioned_selection"]),
        ("Shift+click / Ctrl+click return headers", &["a_return_seam_resizes_the_selected_returns_only_and_resets_them_together"]),
        ("Drag track bottom edge", &["f0170_resize_divider_and_selected_rows_preserves_timeline_and_project"]),
        ("Alt+drag track bottom edge", &["f0170_resize_divider_and_selected_rows_preserves_timeline_and_project"]),
        ("Drag a return or Master edge", &[
            "a_return_seam_resizes_the_selected_returns_only_and_resets_them_together",
            "f0170_master_resize_keeps_the_footer_pinned_and_reopens_on_either_side",
        ]),
        ("Alt+click a height in the track menu", &["f0170_alt_on_a_height_preset_sizes_every_track_but_no_return"]),
        ("Double-click track bottom edge", &["f0170_resize_divider_and_selected_rows_preserves_timeline_and_project"]),
        ("Drag the Sections lane", &["section_drag_paints_the_reordered_spans_ghost_and_insertion_then_moves_content"]),
        ("Click / double-click section", &[
            "section_click_seeks_and_resize_only_edits_the_marker",
            "section_double_click_renames_the_clicked_section_and_enter_restores_automatic_names",
        ]),
        ("Drag / right-click section", &[
            "section_drag_paints_the_reordered_spans_ghost_and_insertion_then_moves_content",
            "section_menu_moves_duplicates_and_deletes_with_one_undo_per_edit",
        ]),
        ("Alt+drag section", &["section_alt_drag_moves_only_the_marker_and_draft_snaps_to_bars"]),
        ("Drag section edge", &["section_click_seeks_and_resize_only_edits_the_marker"]),
        ("Enter / Esc while renaming a section", &[
            "section_double_click_renames_the_clicked_section_and_enter_restores_automatic_names",
            "escape_outside_click_unchanged_enter_and_stale_rename_leave_no_edit",
        ]),
        ("Drag overview strip / edge", &[
            "overview_drag_scrolls_at_one_zoom_or_zooms_vertically",
            "overview_edges_zoom_and_keep_the_opposite_edge",
        ]),
        ("Double-click overview", &["overview_click_jumps_outside_the_window_and_double_click_fits_the_project"]),
        ("Click a group's Link button", &["mixer_and_session_share_nested_group_links_through_undo_and_nota_reopen"]),
        ("Alt+click a clip or Arm in a linked group", &[
            "f0357_alt_after_select_all_narrows_to_one_clip_and_its_duplicate_stays_isolated",
            "f0377_arrangement_arm_uses_shared_linked_buttons_and_no_undo_step",
        ]),
        ("Drag an audio clip out", &["f0897_arrangement_drag_peeks_and_assigns_the_reversed_trim_in_one_undo"]),
    ]),
    ("Grid", &[
        ("Alt while dragging", &["drag_uses_nearby_clip_edges_when_closer_than_the_grid_but_alt_is_free"]),
        ("Drag time signature marker", &["meter_track_add_edit_drag_delete_undo_and_bundle_roundtrip"]),
        ("Double-click / right-click meter track", &["meter_track_view_menu_and_double_click_allow_a_new_denominator"]),
        ("Grid keys over ADSR or an unwarped clip", &["f0268_audio_keys_and_palette_target_envelopes_or_warp_but_skip_adsr"]),
    ]),
    ("Session", &[
        ("Drag a clip / scene", &[
            "dragging_clip_bodies_moves_or_alt_copies_in_both_orientations",
            "dragging_the_scene_handle_moves_the_row_and_selects_it",
        ]),
        ("← → ↑ ↓", &["grid_arrow_keys_move_selection_without_launching"]),
        ("Alt+drag a clip", &["dragging_clip_bodies_moves_or_alt_copies_in_both_orientations"]),
        ("Alt+click a queued launch", &["f2154_alt_click_cancels_a_queued_slot"]),
        ("Double-click a slot", &["f1992_session_double_click_opens_clip_detail_and_slot_edits_are_undoable"]),
        ("Double-click a header", &["f2154_session_header_double_click_renames_the_track"]),
        ("Right-click header or grid", &[
            "f1933_scene_menu_names_the_scene_and_groups_its_commands",
            "f1933_slot_menu_names_the_clip_and_groups_its_commands",
            "f1933_empty_slot_menu_creates_records_and_pastes_without_a_header",
        ]),
    ]),
    ("Piano roll", &[
        ("Wheel over a note", &["wheel_preserves_the_selection_and_undo_groups_live_changes_until_idle"]),
        ("Ctrl+drag note center", &["f0495_command_drag_copies_linked_expression_or_crosses_a_clip_seam"]),
        ("Middle-button drag", &["f2154_middle_drag_pans_time_and_pitch_without_edits"]),
        ("Drag upper part of a note", &["velocity_drag_limits_the_whole_selection_across_tracks_and_leaves_no_change_at_the_limit"]),
        ("Drag note edge", &["both_note_edges_resize_across_clips_and_the_first_clip_start_limits_the_selection"]),
        ("Alt+drag note edge", &[
            "f0495_alt_on_an_outer_edge_scales_the_selection_about_the_far_note_on_in_one_undo",
            "f0495_a_stretch_snaps_until_shift_leaves_the_grid",
        ]),
        ("Double-click empty grid / note", &["f0495_double_click_uses_last_note_and_removes_an_existing_note"]),
        ("Click empty grid", &["select_note_placement_respects_click_preference_and_keeps_selection_gestures"]),
        ("Double-click and hold, then drag", &["f0495_double_click_hold_shapes_one_note_with_live_modifier_changes_and_escape"]),
        ("Drag MIDI clip boundary", &["ruler_trims_the_active_midi_clip_without_seeking_or_editing_its_notes"]),
        ("Click or drag ruler / playhead", &[
            "ruler_seeks_in_arrangement_beats_and_shift_keeps_marquee_on_the_line",
            "playhead_scrubs_only_empty_space_and_preserves_selected_notes_and_history",
        ]),
        ("Drag velocity stem", &["f0495_velocity_stems_adjust_a_chord_reset_and_cancel"]),
        ("Double-click / right-click stem", &["f0495_velocity_stems_adjust_a_chord_reset_and_cancel"]),
        ("Drag / double-click in an MPE lane", &[
            "mpe_lane_drag_previews_in_roll_time_and_commits_once_on_release",
            "mpe_double_click_adds_and_deletes_one_point_then_clear_acts_on_the_selection",
        ]),
        ("Click bend range", &["bend_lane_fits_unselected_notes_and_remembers_the_pick_for_each_clip"]),
        ("Click controller tab or lane menu", &["controller_lanes_edit_hide_and_restore_independent_data_and_heights"]),
        ("Click + lane / ×", &["controller_lanes_edit_hide_and_restore_independent_data_and_heights"]),
        ("Drag a controller or sustain lane", &[
            "controller_lanes_bend_straighten_move_and_clear_clip_curves",
            "controller_lanes_draw_move_resize_and_delete_pedal_blocks",
        ]),
        (
            "Drag lane divider",
            &["f0706_the_velocity_lane_starts_open_resizes_folds_and_reopens_at_its_height"],
        ),
        ("Click clip strip", &["strip_cycles_overlapping_clips_and_shades_only_uncovered_beats"]),
        ("Ctrl+Alt+wheel / Alt+pinch", &["piano_row_zoom_wheel_and_pinch_keep_the_anchor_and_filter_short_labels"]),
        ("Click a piano key", &["f0495_hear_glides_releases_and_selects_all_notes_at_one_pitch"]),
        ("Drag piano keys", &[
            "piano_row_zoom_key_drag_and_note_drag_use_the_same_row_geometry",
            "f0495_hear_glides_releases_and_selects_all_notes_at_one_pitch",
        ]),
    ]),
    ("Clip tools", &[
        ("Right-click a tool", &["f0961_secondary_tools_follow_tab_and_keep_the_gesture_until_release"]),
        ("Drag / double-click segment handle", &[
            "envelope_point_and_segment_drag_play_the_draft_and_restore_on_escape",
            "f0961_select_click_adds_a_point_and_right_click_removes_or_straightens",
        ]),
        ("Drag empty envelope space", &["f2154_dragging_empty_envelope_space_selects_the_points_in_the_frame"]),
        ("Shift+click / Ctrl+click envelope point", &["f2154_shift_click_adds_an_envelope_point_and_control_click_toggles_one"]),
        ("Shift+drag envelope", &["shapes_command_targets_a_shift_drag_even_when_it_contains_no_points"]),
        ("Drag points / selection handles", &[
            "envelope_point_and_segment_drag_play_the_draft_and_restore_on_escape",
            "narrow_frame_grabs_the_nearest_scale_handle",
        ]),
        ("Shift, Ctrl or Alt while dragging envelope points", &["f2043_envelope_remapped_fine_motion_is_one_quarter_step_and_undoable"]),
        ("Right-click envelope", &["envelope_menu_transforms_and_inserts_shapes_as_separate_undo_steps"]),
    ]),
    ("Pattern", &[
        ("Click / drag steps", &["pattern_drag_paints_crossed_steps_on_one_pitch_and_erases_in_one_undo_each"]),
        ("Shift+click a step", &["pattern_rows_edit_straight_and_triplet_notes_through_undo_and_reload"]),
        ("Shift+drag steps", &["pattern_shift_drag_sets_velocity_and_brushes_only_existing_steps"]),
        ("Ctrl+wheel over a step", &["pattern_command_wheel_nudges_a_hit_and_escape_cancels_a_stroke"]),
        ("Click / double-click row header", &[
            "pattern_press_previews_until_release_without_opening_the_row_menu",
            "pattern_compact_rows_and_rename_are_independent_of_clip_notes",
        ]),
        ("Click resolution", &["pattern_detects_steps_again_from_current_notes_and_saves_the_pick"]),
    ]),
    ("Audio clip editor", &[
        ("Drag an ADSR handle", &["held_clip_editor_adsr_shapes_the_arrangement_until_escape_or_commit"]),
        ("Alt+drag an ADSR handle", &["alt_drag_grabs_the_visible_steep_adsr_stage_across_its_stroke"]),
        ("Double-click waveform", &["f0268_warp_markers_and_brackets_snap_unless_alt_is_held_and_raw_trim_stays_free"]),
        ("Drag warp marker / BPM", &[
            "f0268_warp_markers_and_brackets_snap_unless_alt_is_held_and_raw_trim_stays_free",
            "recorded_and_segment_bpm_edit_the_reversed_waveform_and_undo",
        ]),
        ("Click or drag ruler / playhead", &["waveform_ruler_and_playhead_seek_in_played_time_without_editing"]),
    ]),
    ("Devices", &[
        ("Shift+click / Ctrl+click headers", &["cross_section_range_toggle_and_one_undo_for_bypass"]),
        ("Click a device", &["f2154_device_key_is_independent_of_track_key"]),
        ("Delete on a selected device", &["f2154_device_key_is_independent_of_track_key"]),
        ("Drag selected device headers", &["dragging_selected_effects_keeps_their_order_and_groups_the_same_devices"]),
        ("Drag a device onto a track", &["f0463_device_header_drag_uses_the_release_event_target_and_option_state"]),
        ("Right-click a device header", &["f1933_device_menu_groups_clipboard_actions_and_leaves_remove_last"]),
        ("Wheel over device chain", &["f2154_the_wheel_scrolls_the_device_chain"]),
        ("Drag a knob or slider", &[
            "f1264_compact_knob_previews_and_commits_only_on_release",
            "f0383_send_drag_is_relative_live_and_fine_without_an_undo_step",
        ]),
        ("Alt+click control or graph handle", &[
            "option_click_types_pan_then_tabs_to_db_in_one_undo",
            "f2014_compact_filter_tabs_between_the_graph_and_readouts",
        ]),
        ("Double-click a control", &["track_double_click_resets_gain_and_pan_with_one_undo_each"]),
        ("Right-click a control", &["send_context_menu_resets_and_types_without_an_undo_step"]),
        ("Enter / Esc / Tab / Shift+Tab while typing a value", &["f2014_tab_crosses_graph_and_knob_rows_in_both_directions"]),
        ("Double-click a modulation cell", &["matrix_keyboard_typing_and_double_click_clear_keep_existing_focus_controls"]),
        ("Click / double-click a Sampler slice", &[
            "sampler_waveform_auditions_only_the_clicked_slice_on_the_current_graph",
            "sampler_waveform_preserves_manual_cuts_when_regenerating_and_double_click_removes",
        ]),
        ("Drag / double-click a slice marker", &["sampler_waveform_preserves_manual_cuts_when_regenerating_and_double_click_removes"]),
        ("Wheel over Sampler waveform", &["sampler_waveform_middle_drag_zooms_and_pans_without_edits"]),
        ("Double-click EQ graph", &["spectrum_grab_rejects_incomplete_invalid_or_changed_peak_data_and_keeps_double_click"]),
        ("Ctrl+drag / wheel over EQ band", &[
            "dynamic_alt_drag_edits_signed_range_and_mode_and_ctrl_drag_only_q",
            "f1330_f1433_selection_wheel_and_delete_are_undoable_and_scoped_to_the_plot",
        ]),
        ("Drag a spectrum peak", &["spectrum_grab_drag_clamps_gain_and_respects_band_capacity"]),
        ("Shift+drag EQ band", &["f2154_shift_click_selects_eq_bands_and_shift_drag_moves_them_finely"]),
        ("Alt+drag EQ band", &["dynamic_alt_drag_edits_signed_range_and_mode_and_ctrl_drag_only_q"]),
        ("Shift+click EQ band", &["f2154_shift_click_selects_eq_bands_and_shift_drag_moves_them_finely"]),
        ("Delete on an EQ band", &["f1330_f1433_selection_wheel_and_delete_are_undoable_and_scoped_to_the_plot"]),
        ("Drag an audio clip onto Sampler", &["f0897_arrangement_drag_peeks_and_assigns_the_reversed_trim_in_one_undo"]),
        ("Click / Shift+click / Alt+click a Rhythm step", &["accent_quiet_keyboard_and_scope_stay_bank_local"]),
        ("Click a Rhythm voice", &["rhythm_click_auditions_the_selected_pad_only_on_the_current_graph"]),
        ("Alt+click a Consort jack", &["consort_feedback_cables_commit_once_and_survive_save_then_pull_from_jack"]),
    ]),
    ("Racks", &[
        ("Drag zone edge", &["rack_graph_zone_edges_probe_and_undo"]),
        ("Hover over zones", &["rack_graph_zone_edges_probe_and_undo"]),
        ("Double-click chain or macro", &["f2154_double_click_renames_a_chain_or_macro_and_right_click_maps_the_macro"]),
        ("Right-click macro", &["f2154_double_click_renames_a_chain_or_macro_and_right_click_maps_the_macro"]),
        ("Drag a device header", &["rack_child_header_drag_and_device_clipboard_follow_the_selected_surface"]),
    ]),
    ("Modular", &[
        ("Space+drag", &["f2154_space_drag_and_middle_drag_pan_over_a_node_without_moving_it"]),
        ("Drag jack to jack", &["patches_main_send_and_sidechain_through_session_validation_and_undo"]),
        ("Drag Main out to a track or Master", &["patches_main_send_and_sidechain_through_session_validation_and_undo"]),
        ("Drag Send out to a return", &["patches_main_send_and_sidechain_through_session_validation_and_undo"]),
        ("Drag Sidechain out to a device", &["patches_main_send_and_sidechain_through_session_validation_and_undo"]),
        ("Drag MIDI out to another instrument", &["midi_patch_preserves_other_sources_and_can_be_disconnected"]),
        ("Drag CV out to an input, control, device or header", &["drag_to_labelled_cv_input_reconnect_and_remove_are_undoable"]),
        ("Click a CV out", &["f2154_a_click_on_a_cv_out_leads_to_the_choice_of_a_parameter"]),
        ("Click a cable", &[
            "f0317_a_click_on_a_cable_inspects_and_disconnects_that_route_alone",
            "f0317_delete_needs_a_clicked_cable_and_nodes_or_empty_space_clear_it",
        ]),
        ("Right-click an output", &["midi_patch_preserves_other_sources_and_can_be_disconnected"]),
    ]),
    ("Browser", &[
        ("Enter", &["files_tree_browse_history_and_focused_keys"]),
        ("Double-click an instrument", &["f1814_instrument_activation_respects_selection_modifiers_and_history"]),
        ("Alt+double-click an instrument", &["f1814_instrument_activation_respects_selection_modifiers_and_history"]),
        ("↑ ↓", &["browser_preview_auto_off_keeps_a_focused_selection_silent_and_prefetches_one_row"]),
        ("Click preview waveform", &["waveform_draws_the_cursor_at_its_time_and_seeks_on_click"]),
        ("Click preview play button", &["selection_respects_auto_and_stopping_cancels_queued_playback"]),
        ("Wheel over Demo input", &["f2154_wheel_over_the_demo_input_steps_through_the_demos"]),
        ("Click Wave / Spec", &["preview_controls_share_loop_volume_and_view_but_keep_auto_separate"]),
        ("Alt+click preview volume", &["f2154_alt_click_types_the_preview_level_and_double_click_resets_it"]),
    ]),
    ("Command palette", &[
        ("↑ ↓ / PgUp PgDn", &["f1880_palette_pages_through_results_and_stops_at_the_list_ends"]),
        ("Enter / Esc", &["f1880_palette_commands_use_the_live_view_and_project_history"]),
        ("Ctrl+Enter", &["f1880_palette_instrument_shortcut_creates_and_selects_one_undoable_track"]),
        ("Alt+Enter", &["f1880_palette_replaces_the_focused_chain_card_and_preserves_its_neighbor"]),
        ("Shift+Enter", &["f1880_palette_accessible_factory_insertion_keeps_open_and_undoes_one_edit"]),
        ("Tab / Shift+Tab", &["f1880_palette_layout_correction_and_tab_filters_use_the_live_search"]),
        ("> @ + # ~", &[
            "f1880_palette_commands_use_the_live_view_and_project_history",
            "f1880_palette_navigates_return_master_and_tracks_and_remembers_recent",
            "f1880_palette_accessible_factory_insertion_keeps_open_and_undoes_one_edit",
            "f1880_palette_modular_nodes_keep_target_and_are_individually_undoable",
        ]),
    ]),
    ("Navigation", &[
        ("Tab / Enter / Esc", &["keyboard_and_accesskit_can_open_files_and_enter_an_exact_path"]),
        ("↑ ↓ ← → / Enter", &["files_tree_browse_history_and_focused_keys"]),
    ]),
    ("Gamepad", &[
        ("Face buttons", &["gamepads_highlight_their_exact_notes_and_release_on_disconnect_focus_loss_and_disable"]),
        ("Bumpers and triggers", &[
            "gamepads_highlight_their_exact_notes_and_release_on_disconnect_focus_loss_and_disable",
            "gamepad_scale_plays_only_armed_tracks_and_overflow_releases_only_the_gamepad_holds",
        ]),
        ("D-pad ↑ / ↓", &["gamepads_highlight_their_exact_notes_and_release_on_disconnect_focus_loss_and_disable"]),
        ("D-pad ← / →", &["f2154_gamepad_left_and_right_change_the_velocity_by_ten"]),
        ("Any button", &["gamepad_learn_and_map_work_without_midi_and_settings_names_the_mapped_control"]),
        ("Sticks / triggers", &["f0824_all_six_axes_learn_on_motion_while_held_and_use_full_travel"]),
    ]),
];

/// The gestures of each group, with the row that the menu bar's Alt key adds.
fn gestures() -> Vec<(&'static str, &'static str)> {
    let menu = ("View", ALT_ROW.0);
    std::iter::once(menu)
        .chain(
            GROUPS
                .iter()
                .flat_map(|(group, rows)| rows.iter().map(|(gesture, _)| (*group, *gesture))),
        )
        .collect()
}

#[test]
fn f2154_every_listed_gesture_names_a_test_and_no_test_outlives_its_row() {
    let named: Vec<_> = PROOFS
        .iter()
        .flat_map(|(group, rows)| {
            rows.iter()
                .map(|(gesture, tests)| (*group, *gesture, *tests))
        })
        .collect();
    let listed = gestures();
    for row in &listed {
        let found = named
            .iter()
            .filter(|(group, gesture, _)| (*group, *gesture) == *row)
            .count();
        assert_eq!(found, 1, "{row:?} needs one entry in PROOFS");
    }
    for (group, gesture, tests) in named {
        assert!(
            listed.contains(&(group, gesture)),
            "{group}: {gesture} is not listed any more"
        );
        assert!(!tests.is_empty(), "{group}: {gesture}");
    }
}

/// Asks the running test binary, so a renamed, removed or ignored test is noticed.
#[cfg(target_os = "linux")]
#[test]
fn f2154_the_tests_behind_the_listed_gestures_exist_and_run() {
    let tests = |extra: &[&str]| {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--list", "--format", "terse"])
            .args(extra)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_suffix(": test")?.rsplit("::").next())
            .map(str::to_owned)
            .collect::<std::collections::BTreeSet<_>>()
    };
    let (all, ignored) = (tests(&[]), tests(&["--ignored"]));
    for (group, rows) in PROOFS {
        for (gesture, names) in *rows {
            for name in *names {
                assert!(all.contains(*name), "{group}: {gesture} has no test {name}");
                assert!(!ignored.contains(*name), "{group}: {gesture} skips {name}");
            }
        }
    }
}
