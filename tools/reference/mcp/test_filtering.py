# SPDX-License-Identifier: AGPL-3.0-only

import unittest
from unittest.mock import patch

from filtering import compare_scope


class FilteringTests(unittest.TestCase):
    def test_reports_wrong_disclosure_dispatch_and_resource_reads(self):
        allowed = {"name": "read"}
        leaked = {"name": "leak"}
        replies = {
            "read": {"error": {"code": -32602, "message": "Unknown or disabled tool"}},
            "edit": {"result": {"isError": True, "content": [
                {"type": "text", "text": "arguments must be an object"},
            ]}},
        }

        def rpc(_address, method, params=None):
            if method == "tools/list":
                return {"result": {"tools": [allowed, leaked]}}
            if method == "tools/call":
                return replies.get(params["name"], replies["read"])
            if method == "resources/list":
                return {"result": {"resources": []}}
            if method == "resources/templates/list":
                return {"result": {"resourceTemplates": []}}
            if method == "resources/read":
                return {"error": {"code": -32002}}

        catalog = {"read": {"core"}, "edit": {"arrangement"}, "leak": {"ai"}}
        with patch("filtering.rpc", side_effect=rpc):
            _, receipt = compare_scope(
                None, catalog, {"core"}, "approved", None,
                {"read": allowed, "leak": leaked}, {}, {"gain-staging": "digest"},
            )
        issues = receipt["issues"]
        self.assertEqual(issues["unexpected_tools"], ["leak"])
        self.assertEqual(issues["call_mismatches"], {
            "edit": replies["edit"], "leak": replies["read"], "read": replies["read"],
        })
        self.assertEqual(issues["resource_mismatches"], ["gain-staging"])


if __name__ == "__main__":
    unittest.main()
