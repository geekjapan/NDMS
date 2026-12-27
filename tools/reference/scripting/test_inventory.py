# SPDX-License-Identifier: AGPL-3.0-only

from pathlib import Path
import tempfile
import unittest

from inventory import compare, ndms_api, rust_entries


class InventoryTest(unittest.TestCase):
    def test_current_conditional_registrations(self):
        inventory, _, advertised, _ = ndms_api(Path(__file__).resolve().parents[3])
        for name in ("search_samples", "get_sample_info", "get_session_selection", "find_similar_samples"):
            self.assertEqual(inventory[name]["kind"], "read")
            self.assertIn("requires", inventory[name])
            self.assertNotIn(name, advertised)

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
    ("get_session_selection", &[]),
    ("advertised_only", &[]),
    ("throws", &[]),
];
""", encoding="utf-8")
            (source / "sample_info").mkdir()
            (source / "sample_info/library.rs").write_text("""
pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] = &[
    ("search_samples", &["text"]),
    ("get_sample_info", &["path"]),
];
pub(crate) const SIMILAR: (&str, &[&str]) = ("find_similar_samples", &["path", "count"]);
""", encoding="utf-8")
            (source / "worker.rs").write_text("""
let prepare: Function = ctx.eval(include_str!("prelude.js"))?;
let history_shared = state.local_run && state.project.shared_versions.is_some();
let samples_available = sample_catalog.is_some();
let sample_operations = if samples_available { project_samples::READ_OPERATIONS } else { &[] };
let reads: Vec<_> = READ_OPERATIONS.iter().filter(|(name, _)| history_shared || *name != "list_versions")
    .filter(|(name, _)| selection.is_some() || *name != "get_session_selection")
    .chain(sample_operations).chain(samples_shared.then_some(&project_samples::SIMILAR)).collect();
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
for (const name of ['search_samples', 'get_sample_info', 'find_similar_samples']) {
  if (reads.some(([operation]) => operation === name)) {
    nota[name] = args => reference(name, args ?? {});
  }
}
if (reads.some(([name]) => name === 'get_session_selection')) {
  nota.get_session_selection = () => reference('get_session_selection', {});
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
            script = source / "prelude.js"
            original = script.read_text(encoding="utf-8")
            for changed in (original.replace("operation === name", "true"),
                            original.replace("name === 'get_session_selection'", "true"),
                            original + "\nnota.search_samples = getRead;\n"):
                script.write_text(changed, encoding="utf-8")
                with self.assertRaises(ValueError):
                    ndms_api(Path(directory))

        nota = {
            name: {"kind": kind} for name, kind in (
                ("edit", "change"), ("remove", "destroy"), ("read", "read"), ("advertised_only", "read"),
                ("search_samples", "read"), ("get_sample_info", "read"),
                ("list_versions", "read"), ("throws", "read"), ("list", "helper"), ("describe", "helper"),
            )
        }
        self.assertEqual(ndms["list_versions"]["requires"], "local run with shared version history")
        self.assertEqual(ndms["get_sample_info"]["requires"], "local project sample metadata or shared sample catalog")
        self.assertEqual(ndms["find_similar_samples"]["requires"], "shared sample catalog")
        self.assertEqual(helpers, {"tool", "percent"})
        self.assertEqual(advertised, {"advertised_only"})
        self.assertEqual(compare(nota, ndms, unsupported), {
            "name_matches": ["edit", "get_sample_info", "list", "list_versions", "read", "remove", "search_samples"],
            "missing_from_ndms": ["advertised_only", "describe"],
            "ndms_only": ["find_similar_samples", "get_session_selection"],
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
