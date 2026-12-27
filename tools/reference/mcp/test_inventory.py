# SPDX-License-Identifier: AGPL-3.0-only

import io
import json
import unittest
from contextlib import redirect_stdout
from subprocess import CompletedProcess
from unittest.mock import patch

from inventory import NOTA_REV, compare_contracts, load_pinned_contracts, main


def tool(properties=None, required=None, **schema):
    return {
        "name": "edit",
        "inputSchema": {
            "type": "object", "properties": properties or {}, "required": required or [], **schema,
        },
        "annotations": {"readOnlyHint": False, "destructiveHint": False},
    }


class ContractTests(unittest.TestCase):
    def test_reports_changes_with_the_pinned_and_ndms_values(self):
        pinned = tool(
            {"id": {"type": "string"}, "old": {"type": "number"}, "mode": {"default": True}},
            ["id"],
        )
        ndms = tool(
            {"id": {"type": "integer"}, "new": {"type": "number"}, "mode": {"default": 1}},
            ["new"],
            additionalProperties=False,
        )
        ndms["annotations"]["openWorldHint"] = True
        report = compare_contracts({"edit": pinned}, {"edit": ndms})
        self.assertEqual(report["compared_count"], 1)
        self.assertEqual(report["matching_count"], 0)
        diff = report["differences_by_tool"]["edit"]
        self.assertEqual(diff, {
            "arguments": {
                "id": {"pinned": {"type": "string"}, "ndms": {"type": "integer"}},
                "mode": {"pinned": {"default": True}, "ndms": {"default": 1}},
                "new": {"ndms": {"type": "number"}},
                "old": {"pinned": {"type": "number"}},
            },
            "required": {"pinned_only": ["id"], "ndms_only": ["new"]},
            "additional_properties": {"pinned": True, "ndms": False},
            "annotations": {"openWorldHint": {"ndms": True}},
        })
        self.assertEqual(report["difference_counts"], dict.fromkeys(diff, 1))

    def test_uses_schema_defaults_and_ignores_description_and_set_order(self):
        pinned = tool({
            "values": {"type": ["array", "null"], "items": {"description": "Pinned", "type": "string"}},
            "description": {"enum": ["x", "y"], "default": {"title": "literal"}},
        }, ["description", "values"])
        ndms = tool({
            "description": {"enum": ["y", "x"], "default": {"title": "literal"}},
            "values": {"type": ["null", "array"], "items": {"description": "Local", "type": "string"}},
        }, ["values", "description"], additionalProperties=True)
        report = compare_contracts({"edit": pinned}, {"edit": ndms, "extension": tool()})
        self.assertEqual(report["differences_by_tool"], {})
        self.assertEqual(report["matching_count"], 1)
        ndms["inputSchema"]["properties"]["description"]["default"]["title"] = "other"
        report = compare_contracts({"edit": pinned}, {"edit": ndms})
        self.assertIn("description", report["differences_by_tool"]["edit"]["arguments"])

    def test_missing_runtime_contract_is_not_a_match(self):
        report = compare_contracts({"edit": tool()}, {})
        self.assertEqual(report["missing_from_ndms"], ["edit"])
        self.assertEqual(report["matching_count"], 0)

    def test_reports_nested_schema_and_output_schema_differences(self):
        pinned = tool({"items": {"items": {"type": "object"}}})
        ndms = tool({"items": {"items": {"type": "object", "additionalProperties": False}}})
        ndms["outputSchema"] = {"type": "object", "properties": {"ok": {"type": "boolean"}}}
        report = compare_contracts({"edit": pinned}, {"edit": ndms})
        diff = report["differences_by_tool"]["edit"]
        self.assertEqual(diff["arguments"]["items"], {
            "pinned": {"items": {"type": "object"}},
            "ndms": {"items": {"type": "object", "additionalProperties": False}},
        })
        self.assertEqual(diff["output_schema"], {"ndms": ndms["outputSchema"]})

    def test_requires_all_pinned_contracts_from_the_pinned_revision(self):
        declaration = {"edit": {"annotations": tool()["annotations"]}}
        for revision, tools in (
            ("wrong", [tool()]), (NOTA_REV, []), (NOTA_REV, [tool(), tool()]),
            (NOTA_REV, [tool() | {"annotations": {}}]),
        ):
            stream = io.StringIO(json.dumps({"nota_revision": revision, "tools": tools}))
            with self.subTest(revision=revision, tools=len(tools)), self.assertRaises(ValueError):
                load_pinned_contracts(stream, declaration)
        stream = io.StringIO(json.dumps({"nota_revision": NOTA_REV, "tools": [tool()]}))
        self.assertEqual(load_pinned_contracts(stream, declaration), {"edit": tool()})


class InventoryTests(unittest.TestCase):
    def test_strict_requires_pinned_tools_in_approved_all_without_schema_export(self):
        overview = tool() | {"name": "get_overview"}
        play = tool() | {"name": "play"}
        declared = {
            row["name"]: {"groups": ["core"], "annotations": row["annotations"]}
            for row in (overview, play)
        }

        for missing, strict, expected in ((False, True, 0), (True, True, 1), (True, False, 0)):
            def observe(_binary, _selection, mode):
                rows = {"get_overview": overview}
                if mode == "approved" and not missing:
                    rows["play"] = play
                return rows, {}, 0, {"bundled": True}, False, "2025-11-25", True

            args = ["inventory.py", "nota", "catalog_probe"]
            if strict:
                args.append("--strict")
            output = io.StringIO()
            with (
                self.subTest(missing=missing, strict=strict),
                patch("sys.argv", args),
                patch("inventory.pinned_catalog", return_value=({"core": []}, declared, {})),
                patch("inventory.SUBSETS", ()),
                patch("inventory.observe", side_effect=observe),
                patch("inventory.subprocess.run", return_value=CompletedProcess([], 1, stdout="")),
                redirect_stdout(output),
            ):
                self.assertEqual(main(), expected)
                report = json.loads(output.getvalue())
                self.assertEqual(report["observed"]["baseline"]["all"]["absent"], ["play"])
                self.assertEqual(report["observed"]["approved"]["all"]["absent"], ["play"] if missing else [])


if __name__ == "__main__":
    unittest.main()
