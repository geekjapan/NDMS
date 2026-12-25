# Distribution catalogs

Open **Downloads…** from the desktop tools menu. Choose an index JSON file or enter an HTTP URL with a numeric loopback address. Search by title, author, tag or type. Select up to 16 entries, review their publisher, license, size, source and SHA-256, then type `INSTALL`. To remove packages, select them in **Installed** and type `REMOVE`.

The index follows the schema-1 `plugins`, `packs`, `themes` and `skills` arrays in Nota at `ea4778c2d0b1048340542d955fdaec28642636e7`. One index can contain several arrays. Plug-in entries list the current build's asset metadata and platform alternatives. Sample packs use ZIP files with WAV, FLAC or MP3 samples and selected documentation. For skills, use a ZIP with matching front matter in a root-level `SKILL.md` plus optional UTF-8 Markdown, JSON or text files. A theme embeds its JSON under `theme`. To acquire a theme, the entry needs an explicit publisher (`author`), `source` and supported SPDX `license`.

A local asset must resolve inside the index folder. A loopback asset must use the index's HTTP origin. Every transferred archive must match the exact byte count and SHA-256 declared in the catalog. The index digest records the source of its metadata. It does not authenticate the publisher's identity.

Installs, updates and removals publish a single receipt file in the NDMS catalog folder. Each receipt records the package's license, attribution, publisher, index and asset source. On validation failure or cancellation before publication, the active receipts and files stay in place. Downloaded skills can replace a built-in preview when the installed skill is newer. Removing the added copy restores the built-in preview. Theme previews show the installed palette in Downloads.

The acquisition limit per sample ZIP is 64 MiB, with at most 256 MiB expanded. Skills are limited to 2 MiB transferred, 1 MiB expanded and 256 KiB for each file. Inline themes are limited to 256 KiB. Total transferred bytes per selection are capped at 512 MiB. Binary plug-in assets and sample TAR archives appear as information in the catalog. The application never runs an installer or a skill script. Catalog access is local and loopback. Public registry access and theme submission are outside this workflow.

Run the distribution checks with `cargo test -p ndms-catalog`. The tests use generated PCM samples, local archives and an isolated loopback server.
