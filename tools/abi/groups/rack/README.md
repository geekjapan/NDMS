# Instrument and Drum Rack ABI probes

The C probe uses the public header from Nota revision
`ea4778c2d0b1048340542d955fdaec28642636e7`. It covers rack and chain controls,
macro routing, insert reordering, instrument state and undo, and embedded Sampler
metadata. It creates its own mono impulse WAV. The managed probe uses the original
`Nota.Engine.dll` to edit a rack and renders two isolated notes on opposite sides
of its key-zone boundary.

`crates/instruments/src/instrument-names.tsv`, `crates/ffi/src/rack/effect-names.tsv`,
and `sampler-init.bin` come from that revision's built-in DeviceRegistry. The name
tables contain instrument display names, positional instrument parameter names,
and effect display names. The Sampler fixture contains its factory parameter and
program state with no audio assets.

```sh
python3 tools/abi/groups.py --source "$NOTA_SOURCE" --library "$RUST_DYLIB" \
	--managed "$ORIGINAL_NOTA_ENGINE_DLL" --output "$(mktemp -d)" --group rack
```
