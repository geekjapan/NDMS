# SPDX-License-Identifier: AGPL-3.0-only
"""Generate local synthetic packages and exercise the real Downloads owner over MCP."""

import argparse
import asyncio
import hashlib
import json
from pathlib import Path
import zipfile


def fixtures(folder):
    folder.mkdir()
    entries = []
    for key, title in (("alpha", "First approved skill"), ("bravo", "Second unselected skill")):
        package = folder / f"{key}.zip"
        text = f"---\nname: {key}\nkind: workflow\nversion: 1.0.0\nlicense: CC0-1.0\n---\n\n# {title}\n"
        with zipfile.ZipFile(package, "w") as archive:
            archive.writestr("SKILL.md", text)
        data = package.read_bytes()
        entries.append({
            "id": key, "kind": "workflow", "version": "1.0.0", "title": title,
            "author": "Fixture author", "summary": "Synthetic package", "license": "CC0-1.0",
            "url": package.name, "size": len(data), "sha256": hashlib.sha256(data).hexdigest(),
            "targets": {}, "requires": {"plugins": [], "packs": []},
        })
    (folder / "index.json").write_text(json.dumps({"schema": 1, "skills": entries}))


async def probe(endpoint):
    from mcp import ClientSession
    from mcp.client.streamable_http import streamable_http_client

    async with streamable_http_client(f"http://{endpoint}/") as (read, write, _):
        async with ClientSession(read, write) as client:
            await client.initialize()
            tools = (await client.list_tools()).tools
            names = {tool.name for tool in tools}
            assert {"list_downloads", "install_downloads"} <= names
            assert "remove_downloads" not in names

            async def call(name, args):
                response = await client.call_tool(name, args)
                assert not response.isError, response
                return json.loads(response.content[0].text)

            listing = await call("list_downloads", {"source": "skills"})
            assert len(listing["items"]) == 2
            assert all(item["available"] for item in listing["items"])
            assert all(item["installedVersion"] is None for item in listing["items"])
            for ids in (["unpublished"], ["http://127.0.0.1/asset"]):
                rejected = await client.call_tool("install_downloads", {"source": "skills", "ids": ids})
                assert rejected.isError
            receipts = await call("install_downloads", {"source": "skills", "ids": ["alpha", "bravo"]})
            assert receipts == [{"id": "alpha", "status": "installed"}, {"id": "bravo", "status": "skipped"}]
            for _ in range(30):
                listing = await call("list_downloads", {"source": "skills"})
                by_id = {item["id"]: item for item in listing["items"]}
                if by_id["alpha"]["installedVersion"] == "1.0.0":
                    break
                await asyncio.sleep(0.02)
            else:
                raise AssertionError("The updated catalog was not published")
            assert by_id["bravo"]["installedVersion"] is None
            denied = await client.call_tool("remove_downloads", {"source": "skills", "ids": ["alpha"]})
            assert denied.isError and "declined" in denied.content[0].text
            receipts = await call("remove_downloads", {"source": "skills", "ids": ["alpha"]})
            assert receipts == [{"id": "alpha", "status": "removed"}]
            print(json.dumps({"installed": ["alpha"], "skipped": ["bravo"], "denied_once": True, "removed": ["alpha"]}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    operation = parser.add_mutually_exclusive_group(required=True)
    operation.add_argument("--fixtures", type=Path)
    operation.add_argument("--endpoint")
    args = parser.parse_args()
    if args.fixtures is not None:
        fixtures(args.fixtures)
    else:
        assert args.endpoint.startswith("127.0.0.1:")
        asyncio.run(asyncio.wait_for(probe(args.endpoint), timeout=15))


if __name__ == "__main__":
    main()
