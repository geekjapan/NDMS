# P24 MCP inventory

Build the Rust fixture and point the audit at an existing local checkout of Nota `ea4778c2d0b1048340542d955fdaec28642636e7`.

```sh
CARGO_BUILD_JOBS=1 cargo build --locked --offline -p ndms-mcp --features local-models --example catalog_probe
python3 tools/reference/mcp/inventory.py /path/to/pinned-nota target/debug/examples/catalog_probe --strict > inventory.json
```

The audit reads the 339 pinned tool annotations, the 15 toolset definitions and their explicit name overrides, and the two resource declarations. It checks runtime MCP discovery on loopback with every individual toolset and selected combinations. The output records names, safety hints, resource reads, invalid selectors, one approved synthetic `user_*` call, and the server's `listChanged` capability. Each listener exits before the next fixture starts.

The baseline fixture has no permissions or local data publications. The approved fixture publishes synthetic metadata and enables owner callbacks for catalog inspection. Measure callback behavior separately with the SDK tests. The audit works with an in-memory synthetic project and sends checks through its own loopback listeners. The local-model inventory fixture reports a missing runtime and missing models when the platform supports that tool.

`--strict` fails for scope, safety, resource or dynamic registration inconsistencies. Absent pinned names remain visible in the JSON.

## Compare published tool contracts

Build the exporter with .NET 10 against a clean checkout of the pinned Nota revision. Use a local NuGet package cache containing the dependencies of `Nota.Mcp` for the offline build.

```sh
dotnet build tools/reference/mcp/pinned_catalog/PinnedCatalog.csproj -c Release -m:1 \
    -p:NotaCheckout=/absolute/path/to/pinned-nota -p:NuGetAudit=false \
    --source /absolute/path/to/local/nuget-packages --artifacts-path "$PWD/target/mcp-reference"
dotnet target/mcp-reference/bin/PinnedCatalog/release/PinnedCatalog.dll > pinned-contracts.json
python3 tools/reference/mcp/inventory.py /absolute/path/to/pinned-nota \
    target/debug/examples/catalog_probe --pinned-contracts pinned-contracts.json --strict > inventory.json
```

The exporter reads the protocol definitions produced by Nota's MCP SDK registration and safety annotation code. It opens no listener and invokes no tool. The inventory checks the export revision and declared tool coverage, then compares these definitions with `tools/list` in the approved synthetic NDMS fixture.

Read `static_contracts` for counts and the pinned and NDMS values behind each difference. An omitted side in a field difference means that schema field is absent. The comparison treats omitted `additionalProperties` as `true`, ignores schema descriptions and other documentation text, and normalizes the order of `required`, `type`, and `enum` arrays. It retains defaults, nullability, nested constraints, tool annotations, and output schemas. With `--pinned-contracts`, `--strict` also fails for missing or differing published contracts. Tool execution, result payloads, approvals, Undo, and host behavior require call-level checks.

Run the comparison unit tests with `python3 -m unittest discover -s tools/reference/mcp`.

## Run MCP behavior checks

```sh
CARGO_BUILD_JOBS=1 cargo test --locked --offline -p ndms-mcp --features local-models --test loopback
CARGO_BUILD_JOBS=1 cargo build --locked --offline -p ndms-mcp --example sdk_probe --example host_sdk_probe
python3 crates/mcp/tests/sdk_probe.py target/debug/examples/sdk_probe /path/to/pinned-nota --approved-data --playback
python3 crates/mcp/tests/sdk_probe.py target/debug/examples/host_sdk_probe /path/to/pinned-nota --host-requests
```
