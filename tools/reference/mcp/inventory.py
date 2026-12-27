#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Compare the pinned Nota MCP declarations with NDMS loopback discovery."""

import argparse
from collections import Counter
import contextlib
import http.client
import json
from pathlib import Path
import queue
import re
import socket
import subprocess
import sys
import threading


NOTA_REV = "ea4778c2d0b1048340542d955fdaec28642636e7"
TOOLS = re.compile(
    r'McpServerTool\(Name\s*=\s*"([^"]+)"\),\s*ToolSafety\(Safety\.(Read|Change|Destroy)\)'
)
GROUPS = re.compile(r'\["([^"]+)"\]\s*=\s*\[([^\]]+)\]')
OVERRIDES = re.compile(r'((?:"[^"]+"\s*(?:or\s*)?)+)\s*=>\s*([^,]+),')
RESOURCE = re.compile(r'McpServerResource\(UriTemplate\s*=\s*"([^"]+)",\s*Name\s*=\s*"([^"]+)",\s*MimeType\s*=\s*"([^"]+)"\)')
SUBSETS = ("mixer,arrangement", "devices,instruments,plugins", "settings,scripting", "settings,library", "library,ai", "library,instruments", "library,devices", "library,session", "CoRe,MiXeR")

SAMPLE_LOAD_TOOLS = {
    "add_session_audio_file", "preview_file", "stop_preview",
    "create_multisample", "load_device_file", "load_rhythm_voice_sample",
    "add_sampler_track", "load_sampler_sample", "add_grain_track", "load_grain_sample", "load_chain_sample",
}


def pinned_catalog(nota):
    rev = subprocess.check_output(["git", "-C", nota, "rev-parse", "HEAD"], text=True).strip()
    if rev != NOTA_REV:
        raise ValueError("The Nota checkout does not match the pinned revision")
    root = Path(nota, "src", "managed", "Nota.Mcp")
    server_source = (root / "NotaMcpServer.cs").read_text(encoding="utf-8")
    if "tools/list_changed" not in server_source or "Changed += SyncUserTools" not in server_source:
        raise ValueError("Expected pinned user-tool list change wiring")
    policy = (root / "McpToolsets.cs").read_text(encoding="utf-8")
    groups = {
        group: re.findall(r"typeof\((\w+)\)", classes)
        for group, classes in GROUPS.findall(policy)
    }
    if len(groups) != 15 or "core" not in groups:
        raise ValueError("Expected the 15 pinned toolsets")
    override_start = policy.index("bool Include")
    override_end = policy.index("return ToolSafety.Methods", override_start)
    # Remove comments before parsing the switch, including the wrapped override arms.
    source = re.sub(r"//[^\n]*", "", policy[override_start:override_end])
    override = {}
    for names, condition in OVERRIDES.findall(source):
        scopes = re.findall(r'_groups.Contains\("([^"]+)"\)', condition)
        if condition.strip() == "true":
            scopes = ["core"]
        if not scopes or not set(scopes) <= groups.keys():
            raise ValueError("Unexpected pinned toolset override")
        for name in re.findall(r'"([^"]+)"', names):
            override[name] = scopes
    if len(override) != 22:
        raise ValueError(f"Expected 22 pinned toolset overrides, parsed {len(override)}")
    tools, resources = {}, {}
    for path in sorted((root / "Tools").glob("*.cs")):
        unit = path.read_text(encoding="utf-8")
        owner = [group for group, classes in groups.items() if path.stem in classes]
        for name, safety in TOOLS.findall(unit):
            if name in tools or not owner:
                raise ValueError(f"Unmapped or duplicate pinned declaration: {name}")
            tools[name] = {
                "class": path.stem, "groups": sorted(override.get(name, owner)),
                "annotations": {"readOnlyHint": safety == "Read", "destructiveHint": safety == "Destroy"},
            }
        for uri, name, mime in RESOURCE.findall(unit):
            resources[uri] = {"name": name, "mimeType": mime}
    if len(tools) != 339 or len(resources) != 2:
        raise ValueError("Expected the pinned 339 tools and 2 resource templates")
    if set(override) - tools.keys():
        raise ValueError("A pinned override has no declared tool")
    return groups, tools, resources


def load_pinned_contracts(stream, declarations):
    export = json.load(stream)
    if export["nota_revision"] != NOTA_REV:
        raise ValueError("The compiled Nota contract export does not match the pinned revision")
    rows = export["tools"]
    tools = {row["name"]: row for row in rows}
    if len(tools) != len(rows) or tools.keys() != declarations.keys():
        raise ValueError("The compiled Nota contracts do not cover the pinned declarations exactly")
    for name, row in tools.items():
        annotations = row.get("annotations", {})
        if any(annotations.get(key) is not value for key, value in declarations[name]["annotations"].items()):
            raise ValueError(f"Compiled safety hints differ from the pinned declaration for {name}")
    return tools


def schema_contract(schema):
    if not isinstance(schema, dict):
        return schema
    result = {}
    for key, value in schema.items():
        if key in {"description", "title", "examples", "$comment"}:
            continue
        if key in {"properties", "patternProperties", "$defs", "definitions", "dependentSchemas"}:
            value = {name: schema_contract(subschema) for name, subschema in value.items()}
        elif key in {"items", "additionalProperties", "contains", "propertyNames", "not", "if", "then", "else",
                     "unevaluatedItems", "unevaluatedProperties", "additionalItems"}:
            value = [schema_contract(item) for item in value] if isinstance(value, list) else schema_contract(value)
        elif key in {"allOf", "anyOf", "oneOf", "prefixItems"}:
            value = [schema_contract(item) for item in value]
        elif key in {"required", "type", "enum"} and isinstance(value, list):
            value = sorted(value, key=json_key)
        if (key in {"properties", "required"} and not value) or (key == "additionalProperties" and value is True):
            continue
        result[key] = value
    return result


def json_key(value):
    return json.dumps(value, sort_keys=True, ensure_ascii=False)


def field_differences(pinned, ndms):
    return {
        key: {side: fields[key] for side, fields in (("pinned", pinned), ("ndms", ndms)) if key in fields}
        for key in sorted(pinned.keys() | ndms.keys())
        if key not in pinned or key not in ndms or json_key(pinned[key]) != json_key(ndms[key])
    }


def compare_tool_contract(pinned, ndms):
    reference = schema_contract(pinned["inputSchema"])
    actual = schema_contract(ndms["inputSchema"])
    if not isinstance(reference, dict) or not isinstance(actual, dict):
        raise ValueError(f"Expected object input schemas for {pinned['name']}")
    differences = {}
    arguments = field_differences(reference.pop("properties", {}), actual.pop("properties", {}))
    if arguments:
        differences["arguments"] = arguments
    required = set(reference.pop("required", []))
    actual_required = set(actual.pop("required", []))
    if required != actual_required:
        differences["required"] = {
            "pinned_only": sorted(required - actual_required), "ndms_only": sorted(actual_required - required),
        }
    additional = reference.pop("additionalProperties", True)
    actual_additional = actual.pop("additionalProperties", True)
    if json_key(additional) != json_key(actual_additional):
        differences["additional_properties"] = {"pinned": additional, "ndms": actual_additional}
    other_input = field_differences(reference, actual)
    if other_input:
        differences["other_input_schema_keywords"] = other_input
    annotations = field_differences(pinned.get("annotations", {}), ndms.get("annotations", {}))
    if annotations:
        differences["annotations"] = annotations
    output = {
        side: schema_contract(row["outputSchema"])
        for side, row in (("pinned", pinned), ("ndms", ndms)) if "outputSchema" in row
    }
    if len(output) == 1 or (output and json_key(output["pinned"]) != json_key(output["ndms"])):
        differences["output_schema"] = output
    return differences


def compare_contracts(pinned, ndms):
    compared = sorted(pinned.keys() & ndms.keys())
    differences = {}
    for name in compared:
        difference = compare_tool_contract(pinned[name], ndms[name])
        if difference:
            differences[name] = difference
    return {
        "compared_count": len(compared),
        "matching_count": len(compared) - len(differences),
        "missing_from_ndms": sorted(pinned.keys() - ndms.keys()),
        "difference_counts": dict(Counter(key for difference in differences.values() for key in difference)),
        "differences_by_tool": differences,
    }


def rpc(endpoint, method, params=None):
    conn = http.client.HTTPConnection(*endpoint, timeout=4)
    try:
        conn.request("POST", "/", json.dumps({
            "jsonrpc": "2.0", "method": method, "id": 1, "params": params or {},
        }), {"Content-Type": "application/json", "Accept": "application/json",
             "MCP-Protocol-Version": "2025-11-25"})
        response = conn.getresponse()
        if response.status != 200:
            raise ValueError(f"{method} returned HTTP {response.status}")
        return json.loads(response.read())
    finally:
        conn.close()


@contextlib.contextmanager
def fixture(binary, selection, mode):
    child = subprocess.Popen(
        [binary, selection, mode], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
    )
    address = queue.Queue()
    reader = threading.Thread(target=lambda: address.put(child.stdout.readline()))
    reader.start()
    try:
        try:
            endpoint = address.get(timeout=4).strip().split(":")
        except queue.Empty as error:
            raise ValueError("Rust fixture did not announce its loopback listener") from error
        if len(endpoint) != 2 or endpoint[0] != "127.0.0.1":
            raise ValueError("Rust fixture failed to start on loopback")
        endpoint = (endpoint[0], int(endpoint[1]))
        yield endpoint
        child.stdin.write("q")
        child.stdin.flush()
        if child.wait(timeout=4) != 0:
            raise ValueError("Rust fixture failed to close")
        with socket.socket() as probe:
            probe.settimeout(1)
            if probe.connect_ex(endpoint) == 0:
                raise ValueError("Rust listener remained open")
    finally:
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=4)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
        reader.join()
        child.stdin.close()
        child.stdout.close()


def observe(binary, selected, mode):
    with fixture(binary, selected, mode) as address:
        init = rpc(address, "initialize", {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "ndms pinned catalog probe", "version": "1"},
        })["result"]
        available = rpc(address, "tools/list")["result"]["tools"]
        tools = {row["name"]: row for row in available}
        if len(available) != len(tools):
            raise ValueError("Rust discovery returned duplicate tools")
        if any("annotations" not in row for row in available):
            raise ValueError("Rust discovery returned tools without annotations")
        templates = {
            row["uriTemplate"]: {"name": row["name"], "mimeType": row["mimeType"]}
            for row in rpc(address, "resources/templates/list")["result"]["resourceTemplates"]
        }
        resource_count = len(rpc(address, "resources/list")["result"]["resources"])
        files = {
            "bundled": "result" in rpc(address, "resources/read", {"uri": "nota://skills/gain-staging"}),
            "bundled_file": "result" in rpc(address, "resources/read", {"uri": "nota://skills/gain-staging/SKILL.md"}),
            "unknown_refused": "error" in rpc(address, "resources/read", {"uri": "nota://skills/unknown"}),
        }
        request = rpc(address, "tools/call", {"name": "user_inventory_fixture", "arguments": {}})
        dynamic = not request.get("result", {}).get("isError", True)
        if dynamic != ("user_inventory_fixture" in tools):
            raise ValueError("Dynamic tool discovery and dispatch disagree")
        return (
            tools, templates, resource_count, files, dynamic,
            init["protocolVersion"], init["capabilities"]["tools"].get("listChanged", False),
        )


def compare(groups, pinned, resources, binary, pinned_contracts=None):
    scopes = ("all", *groups, *SUBSETS)
    for invalid in ("", "core,,mixer", "unknown"):
        rejected = subprocess.run([binary, invalid, "baseline"], capture_output=True, text=True, timeout=4)
        if rejected.returncode == 0 or rejected.stdout:
            raise ValueError("Rust fixture accepted an invalid toolset")
    observed = {"baseline": {}, "approved": {}}
    issues = []
    contracts = None
    for mode in observed:
        for selection in scopes:
            groups_now = set(groups) if selection == "all" else {"core", *selection.lower().split(",")}
            wanted = {name for name, row in pinned.items() if groups_now.intersection(row["groups"])}
            tools, templates, listed, files, dynamic, protocol, notifications = observe(binary, selection, mode)
            found = set(tools) & pinned.keys()
            extra = sorted(found - wanted)
            matched_in_all = set(observed[mode].get("all", {}).get("matching", found))
            needs_library = (wanted & SAMPLE_LOAD_TOOLS) if "library" not in groups_now else set()
            hidden = sorted((matched_in_all & wanted) - found - needs_library)
            invalid_approval = sorted(found & needs_library)
            annotations = sorted(
                name for name in found if pinned[name]["annotations"] != tools[name]["annotations"]
            )
            if pinned_contracts is not None and mode == "approved" and selection == "all":
                contracts = compare_contracts(pinned_contracts, tools)
            dynamic_expected = mode == "approved" and "scripting" in groups_now
            if extra or hidden or invalid_approval or annotations or resources != templates or not all(files.values()) or dynamic != dynamic_expected:
                issues.append({"mode": mode, "toolsets": selection})
            observed[mode][selection] = {
                "selected_pinned_count": len(wanted),
                "matching": sorted(found & wanted),
                "absent": sorted(wanted - found),
                "wrong_toolset": extra,
                "known_but_hidden": hidden,
                "unavailable_without_sample_catalog": sorted(needs_library),
                "invalid_approval_scope": invalid_approval,
                "annotation_mismatches": annotations,
                "ndms_extensions": sorted(set(tools) - pinned.keys()),
                "resource_templates_match": resources == templates,
                "resource_read_checks": files,
                "static_resources_count": listed,
                "dynamic_fixture": dynamic,
                "list_changed_advertised": notifications,
                "protocol": protocol,
            }
    approved_all = observed["approved"]["all"]
    missing = approved_all["absent"]
    residual = {
        group: sorted(name for name in missing if group in pinned[name]["groups"])
        for group in groups
    }
    inventory = {
        "nota_revision": NOTA_REV,
        "pinned_static_count": len(pinned),
        "pinned_inventory": pinned,
        "pinned_resource_templates": resources,
        "pinned_user_tools_list_changed": True,
        "invalid_toolsets_refused": True,
        "observed": observed,
        "absent_in_approved_fixture_by_toolset": residual,
        "scope_or_annotation_issues": issues,
    }
    if contracts is not None:
        inventory["static_contracts"] = contracts
    return inventory


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("nota", help="Local checkout at the pinned Nota revision")
    parser.add_argument("binary", help="Locally built NDMS catalog_probe example")
    parser.add_argument("--pinned-contracts", type=Path, help="Compiled Nota tool contract export from PinnedCatalog")
    parser.add_argument("--strict", action="store_true", help="Fail on missing approved tools, scope, safety, resource, dynamic tool or requested schema differences")
    args = parser.parse_args()
    groups, pinned, resources = pinned_catalog(args.nota)
    contracts = None
    if args.pinned_contracts is not None:
        with args.pinned_contracts.open(encoding="utf-8") as stream:
            contracts = load_pinned_contracts(stream, pinned)
    inventory = compare(groups, pinned, resources, args.binary, contracts)
    print(json.dumps(inventory, ensure_ascii=False, sort_keys=True, indent=2))
    report = inventory.get("static_contracts", {})
    differences = (
        inventory["observed"]["approved"]["all"]["absent"]
        or inventory["scope_or_annotation_issues"]
        or report.get("missing_from_ndms")
        or report.get("differences_by_tool")
    )
    return int(args.strict and bool(differences))


if __name__ == "__main__":
    sys.exit(main())
