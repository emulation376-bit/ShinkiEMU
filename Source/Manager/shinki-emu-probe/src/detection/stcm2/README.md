# STCM2 directory recognition

The Manager scanner reports candidate family `stcm2` (display label `STCM2`) with format `stcm2l.cpk`. The candidate path is the export root. This module is part of `shinki-emu-probe`; it uses the existing read-only `DetectionTree` and `Scan` budgets, without a native core, external format library, or new dependency.

## Inputs and rule

- Select a readable export root containing a regular 16 KiB `control.nacp` and a direct `romfs` directory. The scanner does not interpret the title or release metadata.
- The conventional `romfs/script.cpk` and `romfs/STORY_01.CPK` paths select the script-bank candidates; names alone never establish a match. The plain CPK and TOC `@UTF` tables must have valid structure, bounded offsets and member extents.
- At least two nonoverlapping members in the first eight TOC rows of the same bank must have STCM2L v2 headers with consistent export-table and collection-link boundaries. The scanner reads raw headers or the verbatim prefix stored in a CRILAYLA member. No bulk archive reads, decompression, or key handling.
- The additional per-bank limits are 4 KiB for the CPK header table, 128 KiB for the TOC, and 8 MiB for each member's declared stored and expanded spans. The shared scanner still enforces its existing I/O, enumeration, cancellation and read limits.

## Run the tests

From the repository root:

```sh
cargo test --locked -p shinki-emu-probe --lib detection::stcm2::tests
```

`--locked` preserves the workspace lockfile, `-p` selects the probe crate, `--lib` limits the run to library tests, and the last argument filters for this module. The tests create synthetic inputs under temporary directories and report their results through Cargo; they leave no output files in the game library.

A match identifies a candidate family, not a supported release or a playable installation. The selected core owns release and resource verification. Loose scripts, other export layouts, packed ROM images, masked tables, and script banks outside the bounded rule are not recognized by this module.
