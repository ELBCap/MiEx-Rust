# MiEx-rs

An optimized Rust port of [MiEx](https://github.com/BramStoutProductions/MiEx) by Bram Stout Productions. It exports worlds from Minecraft Java Edition, Minecraft Bedrock Edition, and Hytale to USD, including blocks from mods.

> [!IMPORTANT]
> **AI-Assisted Port Disclaimer**
>
> Most of this Rust port was written with AI assistance due to time constraints. I built it because I actually needed to use MiEx without running into the bugs, stalls, and unjustified performance overhead of the original Java version.
>
> While I use it in practice and it includes unit tests and GUI tests, the codebase has not been hand-written line by line. Expect occasional edge cases with uncommon mods or world formats. Bug reports and pull requests are welcome. Full credit for the original design, formats, and built-in pack data goes to [Bram Stout Productions](https://github.com/BramStoutProductions/MiEx).

## Why a Rust port

This port keeps compatibility with the Java version's resource packs, configuration files, environment variables, export settings, and CLI commands, while replacing the runtime and core pipeline:

- **Single native binary:** compiles to a standalone executable with the default built-in data embedded. No JVM, Java installation, or installer required.
- **Parallel, bounded-memory exports:** exports chunks across worker threads with `rayon` and writes intermediate `.miex` chunk files so only a limited number of chunks stay in memory at once.
- **Low-overhead internals:** uses `mimalloc` as the global allocator, fast hashing (`rustc-hash`), native Rust compression (`zlib-rs`, `lz4_flex`, `zstd`), and a pure Rust LevelDB reader for Bedrock worlds.
- **Native interface:** replaces the Java UI with a lightweight `eframe`/`egui` desktop interface.
- **Mod block extraction:** reads modded assets and includes a bytecode extractor for blocks rendered in Java code.

## Building

Install [Rust](https://rustup.rs) (MSRV 1.95) and run:

```sh
cargo build --release
```

This produces two binaries in `target/release/`:

- `miex` (`miex.exe` on Windows): the GUI application (also supports `-cli`).
- `miex-cli` (`miex-cli.exe` on Windows): console-attached CLI binary, useful on Windows where a GUI subsystem executable cannot print to the parent terminal.

## First start

MiEx pulls base textures and models from an installed copy of Minecraft. If no base pack is present, a top bar prompts you to pick the version to extract from.

Packs are stored in a `resources` folder inside the directory MiEx is launched from. Set `MIEX_RESOURCEPACK_DIR` (or configure `miex.env`) to point to another folder, such as an existing folder from the Java version.

For modded worlds, open the world and click *Install...* in the banner that appears, or use *Menu > Install packs and mods...* to pick mods manually. Once installed, reopening that world loads its packs automatically.

## Usage

- **Left-drag** on the map to select an export area. Drag edges, corners, or the interior to adjust it.
- **Right-drag** to pan the map and **scroll** to zoom.
- **Full detail** marks areas that keep full geometry detail, **Skip chunks** excludes chunks, and **Foreground** marks foreground chunks.
- **Shortcuts:** `Ctrl+O` opens a world, `Ctrl+E` exports, `Ctrl+Z` / `Ctrl+Y` undo and redo.

### Notes and current limitations

- Light blocks, barriers, structure voids, and invisible bedrock are treated as air. They do not appear on the map and are not exported.
- Entities (animals, item frames, paintings, armor stands, etc.) are not exported yet.
- If `MIEX_USDCAT_EXE` points to `usdcat` (or `./usdcat/usdcat.exe` exists), exports are converted to binary USD (`.usdc`). Otherwise they are written as ASCII USD, which USD-compatible tools can also open directly.

## Headless / CLI mode

`miex-cli` (or `miex -cli`) accepts the same JSON commands as the Java version via `-command`, `-commandfile`, or `-commandstdin`.

## License and credits

Licensed under the **BSD 3-Clause License**, matching the original project. See [LICENSE](LICENSE).

Original MiEx and built-in data files are Copyright (c) 2024 Bram Stout Productions ([BramStoutProductions/MiEx](https://github.com/BramStoutProductions/MiEx)).
