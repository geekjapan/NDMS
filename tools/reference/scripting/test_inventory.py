# SPDX-License-Identifier: AGPL-3.0-only

from pathlib import Path
import tempfile
import unittest

from inventory import compare, ndms_api, rust_entries


class InventoryTest(unittest.TestCase):
    def test_keeps_advertised_only_and_throwing_operations_out_of_matches(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory, "crates/scripts/src")
            source.mkdir(parents=True)
            (source / "wire.rs").write_text("""
pub(crate) const EDIT_OPERATIONS: &[(&str, &[&str])] = &[
    ("edit", &["field"]),
];
pub(crate) const DESTROY_OPERATIONS: &[(&str, &[&str])] = &[
    ("remove", &["index"]),
];
pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] = &[
    ("read", &[]),
    ("list_versions", &[]),
    ("advertised_only", &[]),
    ("throws", &[]),
];
""", encoding="utf-8")
            (source / "worker.rs").write_text("""
let prepare: Function = ctx.eval(include_str!("prelude.js"))?;
let history_shared = state.local_run && state.project.shared_versions.is_some();
let reads: Vec<_> = READ_OPERATIONS.iter().filter(|(name, _)| history_shared || *name != "list_versions").collect();
let operations = serialize(&(EDIT_OPERATIONS, reads, DESTROY_OPERATIONS))?;
commands.set("historyShared", history_shared)?;
prepare.call((ctx.json_parse(operations)?,))?;
""", encoding="utf-8")
            (source / "prelude.js").write_text("""
const [edits, reads, destructive] = operations;
for (const [operation, fields] of [...edits, ...destructive]) {
  nota[operation] = args => stage(operation, args);
}
nota.read = getRead;
if (historyShared) {
  nota.list_versions = () => reference('list_versions', {});
}
nota.throws = () => {
  throw new Error('unsupported');
};
nota.list = () => [];
// nota.commented_out = () => {};
Object.defineProperty(globalThis, 'nota', { value: freeze(inspectOnly ? create(null) : nota) });
globalThis.tool = declare;
Object.assign(globalThis, {
  percent: parameter,
});
""", encoding="utf-8")
            ndms, helpers, advertised, unsupported = ndms_api(Path(directory))

        nota = {
            name: {"kind": kind} for name, kind in (
                ("edit", "change"), ("remove", "destroy"), ("read", "read"), ("advertised_only", "read"),
                ("list_versions", "read"), ("throws", "read"), ("list", "helper"), ("describe", "helper"),
            )
        }
        self.assertEqual(ndms["list_versions"]["requires"], "local run with shared version history")
        self.assertEqual(helpers, {"tool", "percent"})
        self.assertEqual(advertised, {"advertised_only"})
        self.assertEqual(compare(nota, ndms, unsupported), {
            "name_matches": ["edit", "list", "list_versions", "read", "remove"],
            "missing_from_ndms": ["advertised_only", "describe"],
            "ndms_only": [],
            "ndms_unsupported_stubs": ["throws"],
            "kind_differences": {},
            "runtime": "NOT RUN",
        })

    def test_refuses_to_silently_skip_unrecognized_generated_entries(self):
        wire = """
pub(crate) const EDIT_OPERATIONS: &[(&str, &[&str])] = &[
    ("edit", &[]),
    operation_generated_by_a_macro!(),
];
"""
        with self.assertRaises(ValueError):
            rust_entries(wire, "EDIT_OPERATIONS")
