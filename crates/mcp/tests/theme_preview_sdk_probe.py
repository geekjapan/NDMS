# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise real headless NDMS PNGs over the official MCP SDK."""
import asyncio
from base64 import b64decode
from io import BytesIO
import json
import sys

from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client
from mcp.types import ImageContent, TextContent
from PIL import Image

SURFACES = (
    "overview", "top-bar", "arrangement", "mixer", "device-rack", "piano-roll",
    "browser", "preferences", "menu", "dialog",
)

async def main(address, owner_accent="orange"):
    async with streamable_http_client(f"http://{address}/") as (read, write, _):
        async with ClientSession(read, write) as client:
            await client.initialize()

            async def tool(tool_name, **args):
                return await client.call_tool(tool_name, args)

            async def preview(theme, **args):
                result = await tool("preview_theme", theme=theme, **args)
                assert not result.isError, result.content
                assert isinstance(result.content[0], TextContent)
                header = json.loads(result.content[0].text)
                assert len(result.content) == 1 + 2 * len(header["rendered"])
                images = {}
                for name, caption, block in zip(
                    header["rendered"], result.content[1::2], result.content[2::2], strict=True
                ):
                    assert isinstance(caption, TextContent) and caption.text.startswith(name + " — ")
                    assert isinstance(block, ImageContent) and block.mimeType == "image/png"
                    raw = b64decode(block.data, validate=True)
                    assert len(raw) <= 1048576 and b"Private owner track sentinel" not in raw
                    image = Image.open(BytesIO(raw))
                    assert image.format == "PNG"
                    assert image.mode == "RGB" and image.getcolors(maxcolors=16) is None, name
                    images[name] = image
                return header, images

            appearance = await tool("list_themes")
            template = json.loads((await tool("get_theme", id="ndms-studio")).content[0].text)
            overview = await tool("get_overview")
            assert "Private owner track sentinel" in overview.content[0].text

            invalid, _ = await preview("{}")
            assert not invalid["validation"]["valid"]
            assert invalid["rendered"] == invalid["unknown"] == []

            header, before = await preview(template)
            assert header["rendered"] == list(SURFACES) and header["unknown"] == []
            assert len({image.tobytes() for image in before.values()}) == len(SURFACES)
            assert before["overview"].size == (1200, 710)
            assert before["top-bar"].size == (1200, 68)

            draft = json.loads(template)
            draft["id"] = "sdk-preview"
            draft["colors"].update(BgApp="#471753", CanvasBg="#202D63", Track1="#FBDE26", Accent="#47ED56")
            selection = ["browser", "arrangement", "browser", "overview", "dialog", "unknown", "unknown"]
            header, after = await preview(json.dumps(draft), surfaces=selection, accent="theme")
            assert header["rendered"] == ["overview", "arrangement", "browser", "dialog"]
            assert header["unknown"] == ["unknown"] and header["validation"]["valid"]
            assert all(after[name].tobytes() != before[name].tobytes() for name in after)
            def colors(image):
                return {color for _, color in image.getcolors(maxcolors=image.width * image.height)}

            assert {(32, 45, 99), (251, 222, 38)} <= colors(after["arrangement"])
            assert (71, 23, 83) in colors(after["overview"])
            assert (71, 237, 86) in colors(after["dialog"])
            _, user = await preview(json.dumps(draft), surfaces=["dialog"])
            _, explicit = await preview(json.dumps(draft), surfaces=["dialog"], accent="user")
            assert explicit["dialog"].tobytes() == user["dialog"].tobytes()
            if owner_accent == "orange":
                assert user["dialog"].tobytes() == after["dialog"].tobytes()
            else:
                assert owner_accent == "aqua"
                assert (57, 187, 170) in colors(user["dialog"])
                assert (71, 237, 86) not in colors(user["dialog"])

            _, classic = await preview(template, look="classic", surfaces=["top-bar"])
            assert classic["top-bar"].tobytes() != before["top-bar"].tobytes()
            draft["font"] = {"family":"Ineligible path / example.ttf"}
            unsupported = await tool("preview_theme", theme=json.dumps(draft), surfaces=["overview"])
            assert unsupported.isError and len(unsupported.content) == 1
            assert (await tool("preview_theme", theme=template, surfaces=[1])).isError
            assert (await tool("preview_theme", theme=template, surfaces=["top-bar"] * 33)).isError
            assert (await tool("preview_theme", theme=template, look="unknown")).isError
            assert (await tool("list_themes")).content == appearance.content
            assert (await tool("get_overview")).content == overview.content
    print("MCP SDK verified 10 distinct synthetic PNGs, theme colors, surface ordering, and owner isolation")

asyncio.run(main(*sys.argv[1:]))
