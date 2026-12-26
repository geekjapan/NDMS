# SPDX-License-Identifier: AGPL-3.0-only
"""Verify gated theme read and mutation over the official MCP SDK on loopback."""
from importlib.metadata import version
import json
from pathlib import Path
import sys

from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client
from mcp.shared.exceptions import McpError
from sdk_probe import run_server, tool_result

catalogue, host = map(Path, sys.argv[1:])

GATED = {"get_theme", "try_on_theme", "revert_try_on", "save_theme"}

async def baseline(address):
    async with streamable_http_client(f"http://{address}/") as (read, write, _):
        async with ClientSession(read, write) as client:
            await client.initialize()
            discovered = {tool.name for tool in (await client.list_tools()).tools}
            disabled = GATED | {"preview_theme"}
            assert not (discovered & disabled)
            for name in disabled:
                args = {"id":"ndms-studio"} if name == "get_theme" else ({"theme":"{}"} if name != "revert_try_on" else {})
                try:
                    await client.call_tool(name, args)
                except McpError as error:
                    assert str(error) == "Unknown or disabled tool"
                else:
                    raise AssertionError(f"Accepted disabled tool {name}")
            return sorted(disabled)

async def approved(address):
    async with streamable_http_client(f"http://{address}/") as (read, write, _):
        async with ClientSession(read, write) as client:
            protocol = (await client.initialize()).protocolVersion
            discovered = {tool.name for tool in (await client.list_tools()).tools}
            assert GATED <= discovered
            assert "preview_theme" not in discovered
            async def call(name, **args):
                return tool_result(await client.call_tool(name, args))
            initial = await call("list_themes")
            template = await call("get_theme", id="ndms-studio")
            studio = json.loads(template)
            classic = json.loads(await call("get_theme", id="ndms-studio", look="classic"))
            assert studio["id"] == classic["id"] == initial["worn"] == "ndms-studio"
            assert studio["colors"] != classic["colors"]
            assert (await call("validate_theme", theme=template))["valid"]
            for id in ("../unknown", "/tmp/theme.json", "missing"):
                assert (await client.call_tool("get_theme", {"id":id})).isError
            draft = {**studio, "id":"sdk-theme", "name":"SDK Theme"}
            theme = json.dumps(draft)
            invalid = await call("try_on_theme", theme="{}")
            assert not invalid["wearing"] and not invalid["validation"]["valid"]
            preview = await call("try_on_theme", theme=theme)
            assert preview["wearing"] and preview["validation"]["valid"]
            worn = await call("list_themes")
            assert worn["worn"] == draft["id"] and worn["tryOn"] and worn["choice"] == initial["choice"]
            reverted = await call("revert_try_on")
            assert reverted == {"worn":initial["worn"]}
            assert await call("list_themes") == initial
            invalid_save = await call("save_theme", theme="{}")
            assert not invalid_save["saved"] and invalid_save["file"] is None
            denied = await call("save_theme", theme=theme, overwrite=True)
            assert not denied["saved"] and denied["file"] is None
            saved = await call("save_theme", theme=theme)
            assert saved["saved"] and saved["file"] == "sdk-theme.json" and saved["reason"] is None
            duplicate = await call("save_theme", theme=theme)
            assert not duplicate["saved"] and duplicate["file"] is None
            assert await call("list_themes") == initial
            return {"protocol":protocol, "sdk_version":version("mcp"), "baseline":"ndms-studio", "get_theme_validated":True, "preview_reverted":True, "saved_basename":saved["file"], "duplicate_refused":True, "overwrite_refused":True, "owner":"synthetic isolated fixture"}

print(json.dumps({"disabled_tools": run_server([str(catalogue), "settings", "baseline"], baseline),
                  "approved": run_server([str(host)], approved)}, indent=2))
