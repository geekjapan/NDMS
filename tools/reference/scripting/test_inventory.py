# SPDX-License-Identifier: AGPL-3.0-only

from pathlib import Path
import shutil
import tempfile
import unittest

from inventory import compare, ndms_api, rust_entries


ROOT = Path(__file__).resolve().parents[3]


class InventoryTest(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.source = self.root / "crates/scripts/src"
        self.source.mkdir(parents=True)
        (self.source / "sample_info").mkdir()
        (self.source / "mosaic").mkdir()
        for file in ("prelude.js", "wire.rs", "worker.rs", "playback.rs", "theme.rs", "live.rs", "source_reads.rs", "factory_kits.rs", "mosaic.rs",
                     "controller.rs", "host_tools.rs", "plugin_edits.rs", "factory_presets.rs", "project_history.rs", "tool_draft.rs",
                     "sample_info/library.rs", "sample_info/import.rs", "mosaic/import.rs"):
            shutil.copyfile(ROOT / "crates/scripts/src" / file, self.source / file)

    def test_current_conditional_registrations(self):
        inventory, _, advertised, _ = ndms_api(self.root)
        for name in ("search_samples", "get_sample_info", "get_session_selection", "find_similar_samples",
                     "get_theme", "list_themes", "get_track_meter", "get_master_meter",
                     "get_engine_info", "get_cpu_load", "list_audio_inputs", "list_midi_outputs",
                     "list_user_presets", "list_ai_models", "list_system_fonts", "list_plugins", "find_plugin", "list_downloads"):
            self.assertEqual(inventory[name]["kind"], "read")
            self.assertIn("requires", inventory[name])
            self.assertNotIn(name, advertised)
        for name, kind, permission in (
            ("set_look", "change", "appearance change permission"),
            ("apply_theme", "change", "appearance change permission"),
            ("try_on_theme", "change", "appearance change permission"),
            ("revert_try_on", "change", "appearance change permission"),
            ("save_theme", "destroy", "theme save permission and a declared destroy tool"),
            ("preview_theme", "read", "synthetic preview permission"),
        ):
            self.assertEqual(inventory[name]["kind"], kind)
            self.assertEqual(inventory[name]["source"], "crates/scripts/src/theme.rs")
            self.assertIn(permission, inventory[name]["requires"])
            self.assertIn("owner confirmation", inventory[name]["requires"])
            self.assertNotIn(name, advertised)
        for name in ("play", "stop", "seek", "preview_file", "stop_preview", "set_loop_record_mode", "audition_rhythm_voice", "undo", "redo", "launch_scene", "launch_slot", "stop_scene",
                     "stop_slot", "stop_all_session", "release_slot", "back_to_arrangement",
                     "cancel_scene_launch", "cancel_slot_launch"):
            self.assertEqual(inventory[name]["kind"], "change")
            self.assertIn("owner confirmation", inventory[name]["requires"])
        for name in ("clear_midi_activity", "set_midi_learn", "set_midi_device_enabled",
                     "set_controller", "step_controller_device", "reload_controller_profiles",
                     "clear_midi_mappings", "set_midi_mapping_range", "remove_midi_mapping"):
            removal = name in {"clear_midi_mappings", "remove_midi_mapping"}
            self.assertEqual("separate reload permission" in inventory[name]["requires"],
                             name == "reload_controller_profiles")
            self.assertEqual("mapping read permission" in inventory[name]["requires"],
                             name in {"set_midi_mapping_range", "remove_midi_mapping"})
            self.assertEqual(inventory[name]["kind"], "destroy" if removal else "change")
            self.assertIn("owner confirmation", inventory[name]["requires"])
            self.assertIn("separate removal permission" if removal else "controller permission", inventory[name]["requires"])
        for name in ("export_master", "export_stems", "convert_audio_to_midi", "separate_stems"):
            self.assertEqual(inventory[name]["kind"], "destroy" if name.startswith("export_") else "change")
            self.assertIn("owner confirmation", inventory[name]["requires"])
            self.assertNotIn(name, advertised)
        for name, kind, permission in (
            ("install_downloads", "destroy", "local pack or skill"),
            ("remove_downloads", "destroy", "local pack or skill"),
            ("save_preset", "destroy", "preset storage"),
            ("scan_sample_packs", "change", "Mosaic pack"),
            ("open_plugin_editor", "change", "approved plug-in"),
            ("close_plugin_editor", "change", "approved plug-in"),
            ("set_plugin_state", "change", "same approved plug-in"),
        ):
            self.assertEqual(inventory[name]["kind"], kind)
            self.assertIn(permission, inventory[name]["requires"])
            self.assertIn("owner confirmation", inventory[name]["requires"])
            self.assertNotIn(name, advertised)
        for name, kind in (("controller_sent", "read"), ("controller_inject", "change")):
            self.assertEqual(inventory[name]["kind"], kind)
            self.assertIn("virtual test port", inventory[name]["requires"])
            self.assertNotIn(name, advertised)
        for name in ("set_external_midi", "rebind_midi_output_role"):
            self.assertEqual(inventory[name]["kind"], "change")
            self.assertIn("owner-selected MIDI output", inventory[name]["requires"])
        self.assertEqual(inventory["find_similar_samples"]["requires"], "shared sample catalog")
        for name in ("list_user_tools", "read_user_tool", "read_custom_device"):
            self.assertEqual(inventory[name]["kind"], "read")
            self.assertIn("shared for one local run", inventory[name]["requires"])
            self.assertNotIn(name, advertised)
        for name in ("add_drum_kit_track", "add_rhythm_kit_track", "load_drum_kit"):
            self.assertEqual(inventory[name]["kind"], "change")
            self.assertEqual(inventory[name]["requires"], "local run with factory kits")
        for name in ("draft_user_tool", "draft_tool_patch", "draft_custom_device"):
            self.assertEqual(inventory[name]["kind"], "change")
            self.assertIn("owner review", inventory[name]["requires"])
            self.assertNotIn(name, advertised)
        for name in ("add_plugin_effect", "add_plugin_instrument", "set_track_instrument_plugin"):
            self.assertEqual(inventory[name]["kind"], "change")
            self.assertIn("project edit permission", inventory[name]["requires"])
            self.assertNotIn(name, advertised)
        for name in ("apply_user_preset", "add_plugin_param_automation"):
            self.assertEqual(inventory[name]["kind"], "change")
            self.assertIn("explicit script permission", inventory[name]["requires"])
            self.assertNotIn(name, advertised)
        self.assertEqual(inventory["annotate_version"]["kind"], "change")
        self.assertIn("owner confirmation", inventory["annotate_version"]["requires"])
        self.assertNotIn("annotate_version", advertised)
        self.assertIn("sample collection", inventory["create_multisample"]["requires"])
        for name in ("import_sfz", "import_sf2", "create_multisample"):
            self.assertEqual(inventory[name]["kind"], "change")
            self.assertEqual(inventory[name]["source"], "crates/scripts/src/mosaic/import.rs")
            self.assertIn("confirmation", inventory[name]["requires"])
        self.assertEqual(inventory["load_mosaic_preset"], {
            "kind": "change", "source": "crates/scripts/src/mosaic.rs",
            "requires": "local run with factory Mosaic presets",
        })
        for name in ("add_sampler_track", "add_grain_track", "load_sampler_sample", "load_grain_sample",
                     "add_session_audio_file", "load_chain_sample", "load_rhythm_voice_sample", "load_device_file"):
            self.assertEqual(inventory[name]["requires"], "sample approved for one local run")

    def test_keeps_advertised_only_and_throwing_operations_out_of_matches(self):
        script = self.source / "prelude.js"
        with script.open("a", encoding="utf-8") as out:
            out.write("\n// nota.commented_out = () => {};\nnota.throws = () => { throw new Error('stub'); };\n")
        wire = self.source / "wire.rs"
        table = "const READ_OPERATIONS: &[(&str, &[&str])] = &["
        original = wire.read_text(encoding="utf-8")
        wire.write_text(original.replace(table, table + '\n    ("advertised_only", &[]), ("throws", &[]),'),
                        encoding="utf-8")
        ndms, helpers, advertised, unsupported = ndms_api(self.root)
        self.assertIn("tool", helpers)
        self.assertNotIn("commented_out", ndms)
        self.assertIn("advertised_only", advertised)
        nota = {name: {"kind": "read"} for name in ("get_theme", "throws", "advertised_only")}
        report = compare(nota, ndms, unsupported)
        self.assertEqual(report["name_matches"], ["get_theme"])
        self.assertEqual(report["missing_from_ndms"], ["advertised_only"])
        self.assertIn("throws", report["ndms_unsupported_stubs"])
        self.assertEqual(report["runtime"], "NOT RUN")

    def test_rejects_changed_guards_and_duplicate_registrations(self):
        for file, before, after in (
            ("prelude.js", "operation === name", "true"),
            ("prelude.js", "name === 'controller_sent'", "true"),
            ("prelude.js", "stage('controller_sent', args, checkNumber, awaitingHost)",
             "stage('controller_sent', args, checkNumber)"),
            ("host_tools.rs", '"controller_inject"', '"controller_sent"'),
            ("host_tools.rs", '"controller_sent"', '"missing"'),
            ("host_tools.rs", '"export_master"', '"export_stems"'),
            ("host_tools.rs", '"separate_stems"', '"missing"'),
            ("host_tools.rs", '"install_downloads"', '"INSTALL_DOWNLOADS"'),
            ("host_tools.rs", '"set_plugin_state"', '"missing"'),
            ("worker.rs", "direct && offered.iter()", "offered.iter()"),
            ("prelude.js", "callUserTool(name, args", "reference(name, args"),
            ("worker.rs", "reads, destructive, user_operations", "reads, destructive"),
            ("worker.rs", 'commands.set(\n            "callUserTool",', 'commands.set(\n            "otherTool",'),
            ("prelude.js", "name === 'get_session_selection'", "true"),
            ("prelude.js", "nota.get_theme_catalogue =", "nota.get_theme ="),
            ("worker.rs", "let local_run = state.borrow().local_run", "let local_run = true"),
            ("worker.rs", "let local_kits = if local_run", "let local_kits = if true"),
            ("worker.rs", "SESSION_OPERATIONS.iter().filter(|_| can_control)", "SESSION_OPERATIONS.iter()"),
            ("worker.rs", "let can_control = direct &&", "let can_control ="),
            ("worker.rs", "local_run.then_some(&crate::mosaic::LOAD_OPERATION)", "Some(&crate::mosaic::LOAD_OPERATION)"),
            ("worker.rs", "!local_run && name == crate::mosaic::LOAD_OPERATION.0", "false"),
            ("worker.rs", ".chain(plugin_edits.iter().copied())", ""),
            ("worker.rs", "state.borrow().plugin_catalog.enables(name)", "true"),
            ("worker.rs", "!plugin_edits.iter().any", "plugin_edits.iter().any"),
            ("factory_presets.rs", '"apply_user_preset"', '"replacement"'),
            ("project_history.rs", '"annotate_version"', '"replacement"'),
            ("worker.rs", "can_annotate.then_some", "true.then_some"),
            ("worker.rs", "!can_annotate && name", "false && name"),
            ("worker.rs", "tool_id.is_none() && state.borrow().project.can_annotate_versions", "true"),
            ("worker.rs", "user_preset_edits.then_some", "true.then_some"),
            ("worker.rs", "!user_preset_edits && name", "false && name"),
            ("worker.rs", "if tool_id.is_none() && state.borrow().local_run {", "if true {"),
            ("worker.rs", "name != crate::mosaic::import::MULTISAMPLE_OPERATION || multisample", "true"),
            ("mosaic.rs", '"load_mosaic_preset"', '"replacement"'),
            ("worker.rs", "samples_shared && state.borrow().project.sample_import.is_some()", "samples_shared"),
            ("worker.rs", '"get_theme" => theme_file_available', '"get_theme" => true'),
            ("worker.rs", "theme_available(name)", "true"),
            ("worker.rs", "!theme_available(&name)", "false"),
            ("worker.rs", "ndms_mcp::bind_script_theme_arguments", "skip_binding"),
            ("prelude.js", "name === 'preview_theme'", "true"),
            ("theme.rs", "Some(ToolAccess::Destroy) => self.save", "Some(ToolAccess::Destroy) => true"),
            ("worker.rs", "view.provides(name)", "true"),
            ("worker.rs", ".filter(|(name, _)| midi_available(name))", ".filter(|_| true)"),
            ("worker.rs", "!destructive || can_midi_destroy", "true"),
            ("worker.rs", "!indexed || can_index_mappings", "true"),
            ("worker.rs", "offer.remove,", "true,"),
            ("worker.rs", "offer.reload_profiles,", "true,"),
            ("worker.rs", 'name != "reload_controller_profiles" || can_reload_profiles', "true"),
            ("controller.rs", '"clear_midi_mappings"', '"other_operation"'),
            ("controller.rs", '"remove_midi_mapping"', '"other_operation"'),
            ("wire.rs", ".chain(crate::live::READ_OPERATIONS)", ""),
            ("worker.rs", "live_names.contains(&name.as_str())", "true"),
            ("live.rs", '"get_master_meter"', '"other_meter"'),
            ("source_reads.rs", "self.tool.is_some()", "true"),
        ):
            with self.subTest(before=before):
                path = self.source / file
                original = path.read_text(encoding="utf-8")
                path.write_text(original.replace(before, after), encoding="utf-8")
                with self.assertRaises(ValueError):
                    ndms_api(self.root)
                path.write_text(original, encoding="utf-8")

    def test_refuses_to_silently_skip_unrecognized_generated_entries(self):
        wire = """
pub(crate) const EDIT_OPERATIONS: &[(&str, &[&str])] = &[
    ("edit", &[]),
    operation_generated_by_a_macro!(),
];
"""
        with self.assertRaises(ValueError):
            rust_entries(wire, "EDIT_OPERATIONS")
