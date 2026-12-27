#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only

"""Check MCP filtering through the catalog fixture's private loopback listeners."""

import argparse
from collections import Counter
from copy import deepcopy
from hashlib import sha256
import json
from pathlib import Path
import sys

from inventory import NOTA_REV, SAMPLE_LOAD_TOOLS, SUBSETS, fixture, pinned_catalog, rpc


EXTENSIONS = {"apply_edits": {"arrangement", "mixer"}, "search_manual": {"ai"}}
BATCH_EDITS = {"set_tempo", "rename_track", "set_track_volume", "set_track_pan",
               "set_track_mute", "set_track_solo"}
USER_TOOL = "user_inventory_fixture"
UNKNOWN_TOOL = "unknown_catalog_probe"
RESOURCE_PREFIX = "nota://skills/"
UNKNOWN_RESOURCES = ("nonexistent-catalog-probe", "gain-staging/missing.md", "gain-staging/SKILL.md/extra")


def digest(text):
    return sha256(text.encode()).hexdigest()


def pinned_skills(nota):
    root = Path(nota) / "src/managed/Nota.Mcp"
    skills = {}
    genres = set()
    for folder in ("Skills/Bundled", "Devices/Skills"):
        for path in sorted((root / folder).rglob("SKILL.md")):
            skill = path.parent.name
            if skill in skills:
                raise ValueError(f"Duplicate pinned skill: {skill}")
            # Path.read_text normalizes CRLF, as the fixture does on resource reads.
            skills[skill] = digest(path.read_text(encoding="utf-8"))
            if "genres" in path.relative_to(root).parts:
                genres.add(skill)
    if len(skills) != 141:
        raise ValueError(f"Expected 141 pinned bundled skills, found {len(skills)}")
    return skills, genres


def expected_tools(catalog, groups_now, mode, baseline):
    eligible = {name for name, memberships in catalog.items() if groups_now & memberships}
    if mode == "baseline":
        return eligible & baseline
    if "library" not in groups_now:
        eligible -= SAMPLE_LOAD_TOOLS
    if "scripting" in groups_now:
        eligible.add(USER_TOOL)
    return eligible


def check_call(reply, listed, user=False):
    if not listed:
        return reply.get("error") == {"code": -32602, "message": "Unknown or disabled tool"} and "result" not in reply
    if "error" in reply:
        return False
    result = reply.get("result", {})
    content = result.get("content", [])
    if len(content) != 1 or content[0].get("type") != "text":
        return False
    text = content[0].get("text")
    if user:
        try:
            payload = json.loads(text)
        except (TypeError, ValueError):
            return False
        return result.get("isError") is False and payload == {"synthetic": True}
    return result.get("isError") is True and text == "arguments must be an object"


def document(reply, uri):
    if "error" in reply:
        return None
    records = reply.get("result", {}).get("contents", [])
    if len(records) != 1:
        return None
    record = records[0]
    text = record.get("text", "")
    notice, separator, body = text.partition("\n\n")
    if (record.get("uri") != uri or record.get("mimeType") != "text/markdown"
            or not separator or not notice.startswith("> Reference material") or not body):
        return None
    return digest(body)


def compare_scope(address, catalog, groups_now, mode, baseline, definitions, templates, bodies):
    rows = rpc(address, "tools/list")["result"]["tools"]
    tools = {row["name"]: row for row in rows}
    expected = expected_tools(catalog, groups_now, mode, tools.keys() if baseline is None else baseline)
    issues = {}
    if len(tools) != len(rows):
        issues["duplicate_tools"] = True
    if missing := sorted(expected - tools.keys()):
        issues["missing_tools"] = missing
    if extra := sorted(tools.keys() - expected):
        issues["unexpected_tools"] = extra

    call_mismatches = {}
    checks = Counter()
    for name in sorted(catalog.keys() | tools.keys() | {USER_TOOL, UNKNOWN_TOOL}):
        user = name == USER_TOOL
        listed = name in tools
        # Invalid top-level arguments exercise dispatch for every built-in before any effect.
        arguments = {} if user else []
        reply = rpc(address, "tools/call", {"name": name, "arguments": arguments})
        checks["user_call" if listed and user else "bound" if listed else "disabled"] += 1
        if not check_call(reply, listed, user):
            call_mismatches[name] = reply
    if call_mismatches:
        issues["call_mismatches"] = call_mismatches

    actual_templates = rpc(address, "resources/templates/list")["result"]["resourceTemplates"]
    by_uri = {row["uriTemplate"]: {"name": row["name"], "mimeType": row["mimeType"]}
              for row in actual_templates}
    if len(actual_templates) != len(by_uri) or by_uri != templates:
        issues["resource_templates"] = actual_templates
    if resources := rpc(address, "resources/list")["result"]["resources"]:
        issues["unexpected_static_resources"] = resources
    for skill, expected_body in bodies.items():
        uri = RESOURCE_PREFIX + skill
        canonical = document(rpc(address, "resources/read", {"uri": uri}), uri)
        alias = document(rpc(address, "resources/read", {"uri": f"{uri}/SKILL.md"}), uri)
        if canonical != expected_body or alias != expected_body:
            issues.setdefault("resource_mismatches", []).append(skill)
    for name in UNKNOWN_RESOURCES:
        reply = rpc(address, "resources/read", {"uri": RESOURCE_PREFIX + name})
        if reply.get("error", {}).get("code") != -32002 or "result" in reply:
            issues.setdefault("resource_not_refused", []).append(name)

    if definitions is None:
        definitions = tools
    for name, actual_definition in tools.items():
        expected_definition = definitions.get(name)
        if name == "apply_edits" and expected_definition:
            expected_definition = deepcopy(expected_definition)
            edit_name = expected_definition["inputSchema"]["properties"]["edits"]["items"]["properties"]["name"]
            edit_name["enum"] = [member for member in edit_name["enum"] if member in expected]
            choices = set(edit_name["enum"])
            if choices != BATCH_EDITS & expected:
                issues["incorrect_batch_choices"] = sorted(choices)
        if actual_definition != expected_definition:
            issues.setdefault("definition_mismatches", []).append(name)

    return tools, {"listed_count": len(tools), "call_checks": dict(checks),
                   "resource_reads": 2 * len(bodies) + len(UNKNOWN_RESOURCES),
                   "issues": issues}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("nota", help="Local checkout at the pinned Nota revision")
    parser.add_argument("binary", help="Offline build of the catalog_probe example with local-models")
    args = parser.parse_args()
    groups, pinned, templates = pinned_catalog(args.nota)
    catalog = {name: set(row["groups"]) for name, row in pinned.items()} | EXTENSIONS
    skills, genres = pinned_skills(args.nota)
    packaged = Path(__file__).resolve().parents[3] / "crates/mcp/resources/skills"
    bodies = {path.stem: digest(path.read_text(encoding="utf-8")) for path in packaged.glob("*/*.md")}
    if bodies.keys() != skills.keys():
        raise ValueError(f"Bundled skill IDs differ from Nota: {sorted(bodies.keys() ^ skills.keys())}")
    source_differences = {skill: {"pinned": skills[skill], "ndms": bodies[skill]}
                          for skill in sorted(skills) if bodies[skill] != skills[skill]}
    unexpected_documents = sorted(source_differences.keys() - genres)
    baseline = definitions = None
    observed = {}
    # Start with the complete approved fixture as the schema/resource reference.
    for mode in ("approved", "baseline"):
        observed[mode] = {}
        for selection in ("all", *groups, *SUBSETS):
            groups_now = set(groups) if selection == "all" else {"core", *selection.lower().split(",")}
            with fixture(args.binary, selection, mode) as address:
                tools, receipt = compare_scope(
                    address, catalog, groups_now, mode, baseline, definitions, templates, bodies,
                )
                observed[mode][selection] = receipt
                if mode == "approved" and selection == "all":
                    definitions = tools
                if mode == "baseline" and selection == "all":
                    baseline = tools.keys()
    report = {"nota_revision": NOTA_REV, "resource_document_count": len(skills),
              "documents_differing_from_pinned_source": source_differences,
              "unexpected_document_differences": unexpected_documents, "observed": observed}
    print(json.dumps(report, sort_keys=True, indent=2))
    return int(bool(unexpected_documents)
               or any(scope["issues"] for mode in observed.values() for scope in mode.values()))


if __name__ == "__main__":
    sys.exit(main())
