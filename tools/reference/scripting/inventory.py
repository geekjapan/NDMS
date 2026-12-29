#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Reconcile the pinned Nota and NDMS JavaScript registrations without running scripts."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import subprocess


NOTA_REV = "ea4778c2d0b1048340542d955fdaec28642636e7"
MANAGED = "src/managed"
CATALOG_ROOT = f"{MANAGED}/Nota.Mcp"
RUNTIME_ROOT = f"{MANAGED}/Nota.Scripting/Runtime"
TOOL = re.compile(
    r'^\s*\[McpServerTool\(Name\s*=\s*"([a-z_0-9]+)"\),\s*ToolSafety\(Safety\.(Read|Change|Destroy)\)'
)
RUST_ENTRY = re.compile(r'\(\s*"([a-z_0-9]+)"\s*,\s*&\[\s*(?:"\w+"\s*,?\s*)*\]\s*,?\s*\)\s*,')
DIRECT = re.compile(r'^[ \t]*nota\.([a-z_0-9]+)\s*=(?!=)\s*', re.MULTILINE)
THROW_ONLY = re.compile(r'(?:function\s*\([^)]*\)|(?:\w+|\([^)]*\))\s*=>)\s*\{\s*throw\b')


def require(source, *needles):
    if any(needle not in source for needle in needles):
        raise ValueError(f"Registration wiring changed; expected {needles!r}")


def unique(names):
    names = list(names)
    if len(set(names)) != len(names):
        raise ValueError("Duplicate JavaScript registration name")
    return set(names)


def nota_api(root):
    git = ["git", "--no-pager", "-C", root]

    def pinned(path):
        return subprocess.check_output([*git, "show", f"{NOTA_REV}:{path}"], text=True)

    bridge = pinned(f"{RUNTIME_ROOT}/CatalogBridge.cs")
    require(bridge, "foreach (var t in _catalog.All)", "nota.FastSetDataProperty(t.Name, Function(t.Name))",
            "foreach (var u in _users.Tools)", "nota.FastSetDataProperty(u.Name, Function(u.Name))")
    host = pinned(f"{RUNTIME_ROOT}/ScriptHost.cs")
    require(host, 'js.SetValue("nota", bridge.Build())', "js.Execute(Prelude.Source)")
    require(pinned(f"{CATALOG_ROOT}/Assistant/ToolCatalog.cs"), "in ToolSafety.Methods()")
    require(pinned(f"{CATALOG_ROOT}/ToolSafety.cs"), "GetCustomAttribute<McpServerToolTypeAttribute>()",
            "GetCustomAttribute<McpServerToolAttribute>()", "Offered(m.Method.DeclaringType!)")

    declarations = subprocess.check_output([
        *git, "grep", "--no-color", "-n", "-E",
        r"^[[:space:]]*\[(McpServerTool|FeatureGate)", NOTA_REV, "--", CATALOG_ROOT,
    ], text=True)
    rows = [line.split(":", 3)[1:] for line in declarations.splitlines()]
    tool_types = unique(path for path, _, line in rows if line.strip() == "[McpServerToolType]")
    tools = {}
    for path, number, line in rows:
        if line.strip() == "[McpServerToolType]":
            continue
        match = TOOL.match(line)
        if match is None or path not in tool_types or match[1] in tools:
            raise ValueError(f"Unexpected pinned tool declaration at {path}:{number}")
        tools[match[1]] = {"kind": match[2].lower(), "source": f"{path}:{number}"}
    if len(tools) != 339:
        raise ValueError(f"Expected 339 pinned operations, found {len(tools)}")
    for name in unique(re.findall(r'nota\.FastSetDataProperty\("(\w+)"', bridge)):
        if name in tools:
            raise ValueError(f"Nota helper shadows tool {name}")
        tools[name] = {"kind": "helper", "source": f"{RUNTIME_ROOT}/CatalogBridge.cs"}
    prelude = pinned(f"{RUNTIME_ROOT}/Prelude.cs")
    globals_ = unique([
        *re.findall(r'js\.SetValue\("([a-zA-Z]\w*)", new ClrFunction', host),
        *re.findall(r'^\s*g\.(\w+)\s*=\s*function', prelude, re.MULTILINE),
    ])
    return tools, globals_


def rust_entries(wire, catalog):
    body = re.search(rf'const {catalog}: &\[\(&str, &\[&str\]\)\] =\s*&\[(.*?)\];', wire, re.DOTALL)
    entries = body[1].strip() if body else ""
    if entries and not entries.endswith(","):
        entries += ","
    if body is None or RUST_ENTRY.sub("", entries).strip():
        raise ValueError(f"Unrecognized Rust operation table {catalog}")
    return unique(RUST_ENTRY.findall(entries))


def ndms_api(root):
    source = Path(root, "crates/scripts/src")
    wire = (source / "wire.rs").read_text(encoding="utf-8")
    worker = (source / "worker.rs").read_text(encoding="utf-8")
    require(" ".join(worker.split()), 'ctx.eval(include_str!("prelude.js"))',
            "state.local_run && state.project.shared_versions.is_some()", "let reads: Vec<_> = READ_OPERATIONS",
            'history_shared || *name != "list_versions"', 'commands.set("historyShared", history_shared)?',
            "let local_run = state.borrow().local_run;", "let local_kits = if local_run", "crate::factory_kits::OPERATIONS",
            "let imports = if samples_shared && state.borrow().project.sample_import.is_some()",
            "crate::sample_info::import::OPERATIONS",
            "let direct = tool_id.is_none() && state.borrow().local_run && !can_annotate;",
            "let multisample = direct && state.borrow().project.multisample.is_some();",
            "name != crate::mosaic::import::MULTISAMPLE_OPERATION || multisample",
            "let can_control = direct && state.borrow().project.playback_epoch.is_some();",
            "let can_record = direct && state.borrow().project.recorder_epoch.is_some();",
            "can_record || !crate::playback::is_recorder_control(name)",
            "let can_history = direct && state.borrow().project.history_actions.is_some();",
            'can_history || !matches!(name, "undo" | "redo")',
            '!imports.is_empty() || name != "preview_file"',
            'can_control || !(crate::playback::is_transport_control(name) || is_session_playback_operation(name))',
            "let edits: Vec<_> = EDIT_OPERATIONS .iter() .filter(|(name, _)| available(name)) "
            ".chain(SESSION_OPERATIONS.iter().filter(|_| can_control)) "
            ".chain( crate::playback::RECORDER_OPERATIONS .iter() .filter(|_| can_record), ) "
            ".chain( crate::controller::CHANGE_OPERATIONS .iter() .filter(|(name, _)| midi_available(name)), ) "
            ".chain( crate::theme::CHANGE_OPERATIONS .iter() .filter(|(name, _)| theme_available(name)), ) "
            ".chain( crate::host_tools::CHANGE_OPERATIONS .iter() .filter(|(name, _)| host_available(name)), ) .chain(local_kits) "
            ".chain(local_run.then_some(&crate::mosaic::LOAD_OPERATION)) .chain(instrument) .chain(imports) "
            ".chain(plugin_edits.iter().copied()) .chain(user_preset_edits.then_some(&crate::factory_presets::APPLY_USER)) "
            ".chain(can_annotate.then_some(&annotation)) .chain(can_copy.then_some(&crate::project_history::SAVE_OPERATION)) "
            ".chain(drafts) .filter(|(name, _)| !recorder_only || crate::playback::is_recorder_control(name)) .collect()",
            "let can_draft = tool_id.is_none() && state.borrow().local_run && state.borrow().project.draft_id.is_some();",
            "let can_draft_device = can_draft && source_snapshot .as_ref() .is_some_and(|view| view.has_device_source());",
            'can_draft && (*op != "draft_custom_device" || can_draft_device)',
            '|| (!can_draft_device && name == "draft_custom_device")',
            "return stage_tool_draft( ctx, &mut state, can_draft, sources.as_deref(), &operation, &arguments, );",
            "|| (!can_draft && crate::tool_draft::OPERATIONS .iter() .any(|(op, _)| *op == name))",
            "let annotation = crate::project_history::ANNOTATE_OPERATION;",
            "let can_annotate = tool_id.is_none() && state.borrow().project.can_annotate_versions;",
            "|| (!can_annotate && name == annotation.0)",
            "let can_copy = can_annotate && state.borrow().project.can_copy_versions;",
            "|| (!can_copy && crate::project_history::copy_operation(&name))",
            "let user_preset_edits = if tool_id.is_none() && state.borrow().local_run { "
            "let presets = live_snapshot .as_mut() .and_then(ndms_mcp::LiveReadSnapshot::take_user_preset_edits); "
            "let available = presets.is_some(); state.borrow_mut().user_presets = presets; available } else { false };",
            "let plugin_edits: Vec<_> = crate::plugin_edits::OPERATIONS .iter() .filter(|(name, _)| { "
            "local_run && tool_id.is_none() && state.borrow().plugin_catalog.enables(name) }) .collect()",
            'midi_output_edit || !matches!(name, "set_external_midi" | "rebind_midi_output_role")',
            "!available(&name) || (crate::controller::is_control(&name) "
            "&& !midi_available(&name)) "
            "|| (crate::theme::is_action(&name) && !theme_available(&name)) "
            "|| (!user_preset_edits && name == crate::factory_presets::APPLY_USER.0) "
            "|| (crate::plugin_edits::OPERATIONS .iter() .any(|(operation, _)| *operation == name) "
            "&& !plugin_edits.iter().any(|(operation, _)| *operation == name)) "
            "|| (!local_run && name == crate::mosaic::LOAD_OPERATION.0)",
            "let catalog = state.borrow().user_tools.tools.clone()",
            'commands.set( "callUserTool",', "user_tools::invoke(ctx, &state, tool_id, name, value, check_number)",
            "let (can_midi_control, can_midi_destroy, can_index_mappings, can_reload_profiles) = state .borrow() .project .midi_controller "
            ".as_ref() .filter(|_| direct) .map_or((false, false, false, false), |offer| { "
            "( true, offer.remove, offer.mapping_count.is_some(), offer.reload_profiles, ) });",
            "let midi_available = move |name: &str| { let destructive = crate::controller::DESTROY_OPERATIONS "
            ".iter() .any(|(op, _)| *op == name); "
            'let indexed = matches!(name, "set_midi_mapping_range" | "remove_midi_mapping"); '
            "can_midi_control && (!destructive || can_midi_destroy) && (!indexed || can_index_mappings) "
            '&& (name != "reload_controller_profiles" || can_reload_profiles) };',
            "let destructive: Vec<_> = DESTROY_OPERATIONS .iter() .chain(can_copy.then_some(&crate::project_history::SWITCH_OPERATION)) "
            ".chain( crate::controller::DESTROY_OPERATIONS .iter() .filter(|(name, _)| midi_available(name)), ) "
            ".chain( crate::theme::DESTROY_OPERATIONS .iter() .filter(|(name, _)| theme_available(name)), ) "
            ".chain( crate::host_tools::DESTROY_OPERATIONS .iter() .filter(|(name, _)| host_available(name)), ) .collect();",
            "serialize(&(edits, reads, destructive, user_operations))", "ctx.json_parse(operations)?",
            "crate::theme::READ_OPERATIONS", '"list_themes" => theme_list_available',
            '"get_theme" => theme_file_available',
            "let theme_offer = state .borrow() .project .theme_actions .filter(|_| direct) .unwrap_or_default();",
            "let theme_available = move |name: &str| theme_offer.offers(name);",
            ".chain( crate::theme::RENDER_OPERATIONS .iter() .filter(|(name, _)| theme_available(name)), )",
            "(crate::theme::is_action(&name) && !theme_available(&name))",
            "if !theme_offer.permits(&operation, access)",
            "ndms_mcp::bind_script_theme_arguments(&operation, &mut arguments)")
    prelude = (source / "prelude.js").read_text(encoding="utf-8")
    require(prelude, "const [edits, reads, destructive, userTools] = operations;",
            "for (const [name] of userTools)", "nota[name] = args => callUserTool(name, args ?? {}, checkNumber);",
            "for (const [operation, fields] of [...edits, ...destructive])", "nota[operation] = args => stage(",
            "Object.defineProperty(globalThis, 'nota', { value: freeze(inspectOnly ? create(null) : nota) })")
    changes, destroys, reads = (
        rust_entries(wire, name)
        for name in ("EDIT_OPERATIONS", "DESTROY_OPERATIONS", "READ_OPERATIONS")
    )
    controller = (source / "controller.rs").read_text(encoding="utf-8")
    midi_changes = rust_entries(controller, "CHANGE_OPERATIONS")
    midi_destroys = rust_entries(controller, "DESTROY_OPERATIONS")
    require(" ".join(controller.split()), '("clear_midi_mappings", &[])', '("remove_midi_mapping", &["index"])')
    if set(midi_destroys) != {"clear_midi_mappings", "remove_midi_mapping"}:
        raise ValueError("unexpected destructive controller operations")
    host = (source / "host_tools.rs").read_text(encoding="utf-8")
    host_reads = rust_entries(host, "READ_OPERATIONS")
    host_changes = rust_entries(host, "CHANGE_OPERATIONS")
    host_destroys = rust_entries(host, "DESTROY_OPERATIONS")
    if (host_reads != {"controller_sent"}
            or host_changes != {"controller_inject", "convert_audio_to_midi", "separate_stems",
                                "scan_sample_packs", "open_plugin_editor", "close_plugin_editor",
                                "set_plugin_state"}
            or host_destroys != {"export_master", "export_stems", "save_preset",
                                 "install_downloads", "remove_downloads"}):
        raise ValueError("unexpected reviewed host operations")
    require(" ".join(worker.split()),
            "let host_available = move |name: &str| direct && offered.iter().any(|operation| operation == name);",
            "(crate::host_tools::access(&name).is_some() && !host_available(&name))",
            ".chain( crate::host_tools::READ_OPERATIONS .iter() .filter(|(name, _)| host_available(name)), )",
            "ndms_mcp::McpServer::bind_script_host_arguments(&operation, &mut arguments)",
            "state.host_request = Some(request);")
    require(" ".join(prelude.split()),
            "if (reads.some(([name]) => name === 'controller_sent')) { "
            "nota.controller_sent = args => stage('controller_sent', args, checkNumber, awaitingHost); }")
    changes = unique([*changes, *midi_changes, *host_changes])
    reads = unique([*reads, *host_reads])
    destroys = unique([*destroys, *host_destroys])
    destroys = unique([*destroys, *midi_destroys])
    kits = rust_entries((source / "factory_kits.rs").read_text(encoding="utf-8"), "OPERATIONS")
    require(wire, ".chain(crate::live::READ_OPERATIONS)")
    live = rust_entries((source / "live.rs").read_text(encoding="utf-8"), "READ_OPERATIONS")
    require(" ".join(worker.split()),
            "let live_reads = crate::live::READ_OPERATIONS.iter().filter(|(name, _)| { "
            "live_snapshot .as_ref() .is_some_and(|view| view.provides(name)) })",
            ".chain(live_reads.clone())", "!live_names.contains(&name.as_str())",
            "if let Some(view) = live_snapshot.as_ref().filter(|v| v.provides(&name))")
    theme_wire = (source / "theme.rs").read_text(encoding="utf-8")
    themes = rust_entries(theme_wire, "READ_OPERATIONS")
    theme_changes = rust_entries(theme_wire, "CHANGE_OPERATIONS")
    theme_destroys = rust_entries(theme_wire, "DESTROY_OPERATIONS")
    theme_renders = rust_entries(theme_wire, "RENDER_OPERATIONS")
    if (theme_changes != {"set_look", "apply_theme", "try_on_theme", "revert_try_on"}
            or theme_destroys != {"save_theme"} or theme_renders != {"preview_theme"}):
        raise ValueError("unexpected standalone theme operations")
    require(theme_wire, "Some(ToolAccess::Change) => self.changes",
            "Some(ToolAccess::Destroy) => self.save", "Some(ToolAccess::Read) => self.render",
            "Some(ToolAccess::Destroy) => access == Some(ToolAccess::Destroy)")
    require(" ".join(prelude.split()),
            "if (reads.some(([name]) => name === 'preview_theme')) { "
            "nota.preview_theme = args => stage('preview_theme', args, checkNumber); }")
    changes = unique([*changes, *theme_changes])
    destroys = unique([*destroys, *theme_destroys])
    source_wire = (source / "source_reads.rs").read_text(encoding="utf-8")
    shared = rust_entries(source_wire, "READ_OPERATIONS")
    require(source_wire, '"list_user_tools" | "read_user_tool" => self.tool.is_some()',
            '"read_custom_device" => !self.devices.is_empty()', '"get_plugin_state" => self.insert.is_some()')
    require(" ".join(worker.split()),
            "let source_operations = crate::source_reads::READ_OPERATIONS .iter() .filter(|(name, _)| { "
            "source_snapshot .as_ref() .is_some_and(|view| view.provides(name)) });",
            ".chain(source_operations.clone())", "&& !source_tool_names.contains(&name.as_str())",
            "if let Some(view) = source_snapshot.as_ref().filter(|view| view.provides(&name))")
    sample_wire = (source / "sample_info/library.rs").read_text(encoding="utf-8")
    samples = rust_entries(sample_wire, "READ_OPERATIONS")
    require(sample_wire, 'const SIMILAR: (&str, &[&str]) = ("find_similar_samples", &["path", "count"]);')
    require(worker, "let sample_operations = if samples_available", "project_samples::READ_OPERATIONS",
            ".chain(sample_operations)", "let samples_available = sample_catalog.is_some()",
            ".chain(samples_shared.then_some(&project_samples::SIMILAR))",
            'selection.is_some() || *name != "get_session_selection"')
    conditional = re.findall(
        r"for \(const name of \[('[a-z_0-9]+'(?:, '[a-z_0-9]+')*)\]\) \{ "
        r"if \(reads\.some\(\(\[operation\]\) => operation === name\)\) \{ "
        r"nota\[name\] = args => reference\(name, args \?\? \{\}\); \} \}", " ".join(prelude.split())
    )
    computed = unique(name.strip("'") for group in conditional for name in group.split(", "))
    require(" ".join(prelude.split()),
            "if (reads.some(([name]) => name === 'get_session_selection')) { "
            "nota.get_session_selection = () => reference('get_session_selection', {}); }")
    controllers = {"list_midi_devices", "list_controllers", "list_controller_profiles", "get_midi_mappings", "get_midi_activity", "get_controller_focus"}
    catalogs = {"list_user_presets", "list_ai_models", "list_system_fonts", "list_plugins", "find_plugin", "list_downloads"}
    if (computed != unique([*samples, *themes, *live, *shared, "find_similar_samples"])
            or live != catalogs | controllers | {"get_track_meter", "get_master_meter", "get_engine_info", "get_cpu_load", "list_audio_inputs", "list_midi_outputs"}
            or shared != {"list_user_tools", "read_user_tool", "read_custom_device", "get_plugin_state"}
            or themes != {"list_themes", "get_theme"} or "get_session_selection" not in reads):
        raise ValueError("Unrecognized conditional read table")
    reads = unique([*reads, *computed, *theme_renders])
    imports = rust_entries((source / "sample_info/import.rs").read_text(encoding="utf-8"), "OPERATIONS")
    instruments = rust_entries((source / "mosaic/import.rs").read_text(encoding="utf-8"), "OPERATIONS")
    mosaic = (source / "mosaic.rs").read_text(encoding="utf-8")
    require(" ".join(mosaic.split()), 'const LOAD_OPERATION: (&str, &[&str]) = ( "load_mosaic_preset", '
            '&["name", "trackId", "folder", "chain"], );')
    plugins = rust_entries((source / "plugin_edits.rs").read_text(encoding="utf-8"), "OPERATIONS")
    presets = (source / "factory_presets.rs").read_text(encoding="utf-8")
    require(" ".join(presets.split()), 'const APPLY_USER: (&str, &[&str]) = ("apply_user_preset", &["path", "targetTrackId"]);')
    versions = (source / "project_history.rs").read_text(encoding="utf-8")
    require(" ".join(versions.split()), 'const ANNOTATE_OPERATION: (&str, &[&str]) = ( "annotate_version", '
            '&["versionId", "label", "note", "starred"], );')
    require(" ".join(versions.split()),
            'const SAVE_OPERATION: (&str, &[&str]) = ("save_version", &["note"]);',
            'const SWITCH_OPERATION: (&str, &[&str]) = ("switch_version", &["versionId", "discardUnsavedChanges"]);')
    changes = unique([*changes, "save_version"])
    destroys = unique([*destroys, "switch_version"])
    drafts = rust_entries((source / "tool_draft.rs").read_text(encoding="utf-8"), "OPERATIONS")
    playback = (source / "playback.rs").read_text(encoding="utf-8")
    require(" ".join(playback.split()),
            'matches!( name, "play" | "stop" | "seek" | "preview_file" | "stop_preview" | "set_loop_record_mode" | "run_device_action" | "audition_rhythm_voice" )',
            '"run_device_action" => return device::parse(arguments, project),')
    session = rust_entries(playback, "SESSION_OPERATIONS")
    record = rust_entries(playback, "RECORDER_OPERATIONS")
    edits = unique([*changes, *destroys, *kits, *imports, *instruments, *plugins, *drafts, *session, *record, "load_mosaic_preset", "apply_user_preset",
                    "annotate_version"])
    direct = list(DIRECT.finditer(prelude))
    registrations = unique([*(match[1] for match in direct), *computed])
    if edits & (reads | registrations):
        raise ValueError("NDMS prelude shadows a generated edit")
    # Built-in edits and per-project grants are separate loops. Only built-ins have stable names.
    if len(re.findall(r'\bnota\[', prelude)) != 2 + len(conditional):
        raise ValueError("Unrecognized computed nota registration")
    entries = {
        name: {"kind": "destroy" if name in destroys else "change", "source": "crates/scripts/src/wire.rs"}
        for name in edits
    }
    entries.update({
        name: {"kind": "read" if name in reads else "helper", "source": "crates/scripts/src/prelude.js"}
        for name in registrations
    })
    if "list_versions" not in reads or not re.search(r"if \(historyShared\) \{\s+nota\.list_versions\s*=", prelude):
        raise ValueError("Unrecognized list_versions permission guard")
    entries["list_versions"]["requires"] = "local run with shared version history"
    for name in record:
        entries[name].update(source="crates/scripts/src/playback.rs",
                             requires="a current recording snapshot and owner confirmation of one local recorder request")
    entries["get_session_selection"]["requires"] = "local run with session selection"
    for name in ("play", "stop", "seek", "preview_file", "stop_preview", "set_loop_record_mode", "audition_rhythm_voice", *session):
        entries[name]["requires"] = "direct local run with owner confirmation of one playback request"
    entries["preview_file"]["requires"] += " for the selected shared sample"
    for name in session:
        entries[name]["source"] = "crates/scripts/src/playback.rs"
    host_permissions = {
        "save_preset": "a declared destroy tool and preset storage permission",
        "scan_sample_packs": "installed Mosaic pack scan permission",
        "set_plugin_state": "a saved state shared for the same approved plug-in device",
        **dict.fromkeys(("install_downloads", "remove_downloads"),
                        "a declared destroy tool and a shared local pack or skill catalog"),
        **dict.fromkeys(("open_plugin_editor", "close_plugin_editor"), "approved plug-in editor access"),
        **dict.fromkeys(("controller_inject", "controller_sent"), "virtual test port permission"),
        **dict.fromkeys(("export_master", "export_stems"), "a declared destroy tool and owner-selected destination"),
        **dict.fromkeys(("convert_audio_to_midi", "separate_stems"), "approved local model and clip analysis permission"),
    }
    for name in host_reads | host_changes | host_destroys:
        permission = host_permissions[name]
        entries[name].update(source="crates/scripts/src/host_tools.rs",
                             requires=f"direct local run with {permission} and owner confirmation")
    for name in (*midi_changes, *midi_destroys):
        permission = "separate removal permission" if name in destroys else "controller permission"
        if name == "reload_controller_profiles":
            permission += " and separate reload permission for owner-selected profiles"
        if name in {"set_midi_mapping_range", "remove_midi_mapping"}:
            permission += " and mapping read permission"
        entries[name].update(source="crates/scripts/src/controller.rs",
                             requires=f"direct local run with {permission} and owner confirmation for the selected input")
    for name in ("undo", "redo"):
        entries[name]["requires"] = "direct local run with owner confirmation of one history step"
    for name in live:
        if name in catalogs:
            requirement = "local run with script catalog permission and a current owner-shared listing"
        elif name in controllers:
            requirement = "local run with separate script permission for the shared controller input"
        else:
            requirement = "local run with a current owner-shared live snapshot"
        entries[name]["requires"] = requirement
    entries["list_midi_outputs"]["requires"] = "local run with explicit sharing of the owner-selected MIDI output"
    for name in ("set_external_midi", "rebind_midi_output_role"):
        entries[name]["requires"] = "stopped local run with permission to edit the owner-selected MIDI output"
    entries["list_themes"]["requires"] = "local run with shared built-in appearance"
    entries["get_theme"]["requires"] = "local run with shared built-in theme templates"
    for name in theme_changes | theme_destroys | theme_renders:
        permission = ("appearance change permission" if name in theme_changes else
                      "theme save permission and a declared destroy tool" if name in theme_destroys else
                      "synthetic preview permission")
        entries[name].update(source="crates/scripts/src/theme.rs",
                             requires=f"direct local run with {permission} and owner confirmation of one theme request")
    entries["load_mosaic_preset"].update(source="crates/scripts/src/mosaic.rs",
                                         requires="local run with factory Mosaic presets")
    for name in shared:
        target = {"read_custom_device": "Custom audio effect", "get_plugin_state": "saved plug-in instrument or insert state"}.get(name, "script")
        entries[name]["requires"] = f"reviewed {target} shared for one local run"
    entries["create_multisample"].update(
        source="crates/scripts/src/mosaic/import.rs",
        requires="direct local run with a reviewed sample collection and owner confirmation to apply")
    for name in instruments:
        entries[name].update(source="crates/scripts/src/mosaic/import.rs",
                             requires="one selected instrument, direct local run and owner confirmation")
    for name in imports:
        entries[name].update(source="crates/scripts/src/sample_info/import.rs", requires="sample approved for one local run")
    for name in drafts:
        entries[name].update(source="crates/scripts/src/tool_draft.rs",
                             requires="standalone local change tool with owner review before saving")
    entries["draft_custom_device"]["requires"] = (
        "standalone local change tool, shared Custom audio insert and owner review before applying")
    for name in ["save_version", "switch_version"]:
        entries[name].update(source="crates/scripts/src/project_history.rs",
                             requires="explicit saved-project JavaScript run, owner confirmation and a fresh destination")
    entries["annotate_version"].update(
        source="crates/scripts/src/project_history.rs",
        requires="explicit saved-project JavaScript run and owner confirmation of one standalone history annotation",
    )
    entries["apply_user_preset"].update(source="crates/scripts/src/factory_presets.rs",
                                        requires="local run with explicit script permission to apply owner-shared presets")
    for name in plugins:
        entries[name].update(source="crates/scripts/src/plugin_edits.rs",
                             requires="local run with project edit permission for the owner-shared plugin catalog")
    if "add_plugin_param_automation" in plugins:
        entries["add_plugin_param_automation"].update(
            requires="local run with explicit script permission for hosted effect parameter automation")
    for name in kits:
        entries[name].update(source="crates/scripts/src/factory_kits.rs", requires="local run with factory kits")
    for name in samples:
        entries[name]["requires"] = "local project sample metadata or shared sample catalog"
    entries["find_similar_samples"]["requires"] = "shared sample catalog"
    unsupported = {match[1] for match in direct if THROW_ONLY.match(prelude, match.end())}
    globals_ = re.findall(r'^\s*globalThis\.(\w+)\s*=', prelude, re.MULTILINE)
    for body in re.findall(r'Object\.assign\(globalThis, \{\n(.*?)\n\s*\}\);', prelude, re.DOTALL):
        globals_.extend(re.findall(r'^\s*(\w+):', body, re.MULTILINE))
    return entries, unique(globals_), reads - registrations, unsupported


def compare(nota, ndms, unsupported=()):
    common = nota.keys() & ndms.keys()
    return {
        "name_matches": sorted(common - set(unsupported)),
        "missing_from_ndms": sorted(nota.keys() - ndms.keys()),
        "ndms_only": sorted(ndms.keys() - nota.keys()),
        "ndms_unsupported_stubs": sorted(unsupported),
        "kind_differences": {
            name: {"nota": nota[name]["kind"], "ndms": ndms[name]["kind"]}
            for name in sorted(common) if nota[name]["kind"] != ndms[name]["kind"]
        },
        "runtime": "NOT RUN",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("nota", type=Path, help="Local Git repository containing the pinned Nota revision")
    parser.add_argument("--ndms", type=Path, default=Path(__file__).resolve().parents[3])
    args = parser.parse_args()
    nota, nota_globals = nota_api(args.nota)
    ndms, ndms_globals, advertised_only, unsupported = ndms_api(args.ndms)
    report = compare(nota, ndms, unsupported)
    report.update({
        "nota_revision": NOTA_REV,
        "nota_inventory": nota,
        "ndms_inventory": ndms,
        "nota_counts": dict(Counter(row["kind"] for row in nota.values())),
        "ndms_counts": dict(Counter(row["kind"] for row in ndms.values())),
        "ndms_reads_advertised_without_registration": sorted(advertised_only),
        "global_helpers": {
            "name_matches": sorted(nota_globals & ndms_globals),
            "missing_from_ndms": sorted(nota_globals - ndms_globals),
            "ndms_only": sorted(ndms_globals - nota_globals),
        },
        "dynamic_user_tools_in_javascript": {
            "nota": "Approval-dependent registrations from _users.Tools",
            "ndms": "Granted user tools from the worker catalog, registered for this run",
            "runtime": "NOT RUN",
        },
    })
    print(json.dumps(report, sort_keys=True, indent=2))


if __name__ == "__main__":
    main()
