# P24 MCP inventory

Build the Rust fixture and point the audit at an existing local checkout of Nota `ea4778c2d0b1048340542d955fdaec28642636e7`.

```sh
CARGO_BUILD_JOBS=1 cargo build --locked --offline -p ndms-mcp --features local-models --example catalog_probe
python3 tools/reference/mcp/inventory.py /path/to/pinned-nota target/debug/examples/catalog_probe --strict > inventory.json
```

The audit reads the 339 pinned tool annotations, the 15 toolset definitions and their explicit name overrides, and the two resource declarations. It checks runtime MCP discovery on loopback with every individual toolset and selected combinations. The output records names, safety hints, resource reads, invalid selectors, one approved synthetic `user_*` call, and the server's `listChanged` capability. Each listener exits before the next fixture starts.

The baseline fixture has no permissions or local data publications. The approved fixture publishes synthetic metadata and enables owner callbacks for catalog inspection. Measure callback behavior separately with the SDK tests. The audit works with an in-memory synthetic project and sends checks through its own loopback listeners. With `local-models` enabled, the approved fixture reports synthetic `Verified` statuses for the runtime, Basic Pitch and HT Demucs. This checks the inventory response without loading models or running inference.

`--strict` fails when the approved `all` fixture omits a pinned tool or the audit finds scope, safety, resource or dynamic registration inconsistencies. The baseline fixture's grant-dependent absences are reported separately in the JSON.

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

## Inventory observed editing behavior

Use Python 3.11 or later and the same `catalog_probe` binary as the discovery audit.

```sh
python3 tools/reference/mcp/behavior.py /path/to/pinned-nota \
    target/debug/examples/catalog_probe > behavior.json
```

The inventory runs each case with a new in-memory project and an ephemeral loopback listener. Cases check returned values, read back changed state, and check Undo or Redo where the tool exposes relevant history. The approved fixture publishes synthetic metadata and a stopped Session view with no active slots. Its stamp follows project edits. Playback, recording, script drafts and host actions that require a desktop owner are checked for rejection when that owner is absent. The download check reads a synthetic catalog entry and verifies that a refresh request is refused. It does not start an installation.

Additional cases run with synthetic audio and a private temporary project scope. The fixture exercises project edits and Undo with approved generated WAV, SFZ and SF2 assets, factory kits, and a built-in preset. A separate stock-only render fixture checks the transport, Session slot states, scene capture, a built-in MIDI effect action, and the headers of actual offline WAV exports. All output stays in disposable directories, and the renderer opens no audio or MIDI hardware.

Each pinned name has its own evidence row. `success` means a call succeeded in a passing scenario. `refused` means passing scenarios observed only rejections. This includes structured replies that explicitly decline an operation, such as a theme with `saved: false` or an unknown preset warning. `failed_case` means the tool was called in a failing scenario without evidence from another passing scenario. `not_run` means this program made no call for that name. `listed_approved` records discovery independently. Existing Rust and SDK tests remain separate from these counts. The narrow scenarios do not establish parity for the rest of the catalog or verify desktop, hardware, or host-service behavior.

To compare with the original, use the compiled `PinnedCatalog` above, the original library from a pinned capture, and the capture's JSON manifest. Use a private scratch directory for the runtime home, .NET state, and temporary files. The reference command checks the original library's digest against the capture before loading it. It invokes the pinned tool classes in process, without starting their HTTP server. Tempo reads process a short silent offline block. The comparison covers selected result fields, track order, and Undo and Redo observations. Arrangement and Session cases include section edits with synthetic MIDI content, note replacement and clearing, scene metadata and ordering, and Session slot metadata and copying. Track identifiers in the reorder scenario use fixture labels.

The rack device case compares a two-parameter edit on one built-in instrument and reads a sibling in the same rack. Both versions reject a batch containing an out-of-range value and preserve the sibling. NDMS restores both changed parameters in one Undo and reapplies them in one Redo. Pinned Nota keeps the edited values and reports no history step for either call. The differential reports this under `set_device_params`. Older transcripts still use their original set of comparisons.

```sh
scratch=$(mktemp -d)
mkdir "$scratch/home" "$scratch/dotnet" "$scratch/tmp" "$scratch/data"
HOME="$scratch/home" CFFIXED_USER_HOME="$scratch/home" TMPDIR="$scratch/tmp" \
    DOTNET_CLI_HOME="$scratch/dotnet" DOTNET_GENERATE_ASPNET_CERTIFICATE=false \
    DOTNET_CLI_TELEMETRY_OPTOUT=1 dotnet /path/to/PinnedCatalog.dll editing \
    /path/to/original/libnota_engine.dylib /path/to/capture.json "$scratch/data" \
    > "$scratch/pinned-editing.json"
python3 tools/reference/mcp/behavior.py /path/to/pinned-nota \
    target/debug/examples/catalog_probe --pinned-editing "$scratch/pinned-editing.json" \
    > "$scratch/behavior.json"
```

A failed case or a differential mismatch gives exit code 1. The report retains both sides of every mismatch, including differences from NDMS's shared Undo behavior. If the transcript is omitted, the differential is recorded as `not_run`.

## Check filter and resource consistency

```sh
python3 tools/reference/mcp/filtering.py /path/to/pinned-nota \
    target/debug/examples/catalog_probe > filtering.json
```

Run the filter audit with the same `local-models` build as the inventory. It
checks the selected names and published definitions for each toolset and
combination in both fixture profiles. It sends invalid top-level arguments
to every built-in name, so the wire response distinguishes a disclosed name
reaching argument validation from a disabled name rejected by dispatch.
It calls the synthetic user tool with valid arguments. The audit also reads
both URI forms of every pinned bundled skill for every selection, checks
that their contents stay consistent, and reports source body differences
by digest. NDMS's adapted genre documents are described in the bundled
skills notice.

A disclosure, validation, or resource inconsistency exits with status 1.
For valid built-in arguments and operation effects, run `behavior.py`.
The Rust loopback test
`external_toolsets_leave_internal_help_and_bundled_resource_reads_unchanged`
also compares valid help calls against the local bundled-reference API.
