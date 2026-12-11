# Development

[← Back to the README](../README.md) · **English** · [Español](development.es.md) · [Português](development.pt.md)

- [Setup](#setup)
- [Tests](#tests)
- [Code layout](#code-layout)
- [Adding a log format](#adding-a-log-format)
- [Portable packaging](#portable-packaging)
- [CI builds and releases](#ci-builds-and-releases)
- [Design](#design)

## Setup

Needs Rust (`rustup`) and, on Windows, the Visual Studio Build Tools with the
"Desktop development with C++" workload. The frontend is plain HTML/CSS/JS in
`ui/` with no build step: no Node or npm needed.

```sh
cargo install tauri-cli --version "^2.0.0" --locked   # once
cd src-tauri
cargo tauri dev     # development window, reloads the Rust side when it recompiles
```

## Tests

```sh
cd src-tauri
cargo test          # engine.rs, formats/, shapefile.rs, rx/
cargo clippy
```

Tests against real data don't run by default; the files are not part of the
repo:

```sh
# Searches and validates everything in a folder; with BONCONVERTER_OUT_DIR it also converts.
BONCONVERTER_SAMPLES=<folder> cargo test --release scan_real_folder -- --ignored --nocapture
# Reads a prescription and exports it for every monitor.
BONCONVERTER_RX=<file-or-folder> BONCONVERTER_RX_OUT=<folder> cargo test rx_real_file -- --ignored --nocapture
# Reads (and rewrites) every native prescription file (.sfv, .srm, .pre, Vcom, ISOXML, .cn1) found in a folder.
BONCONVERTER_SAMPLES=<folder> cargo test -- --ignored --nocapture rx::import rx::native
```

## Code layout

| Path | What it holds |
|---|---|
| `src-tauri/src/formats/` | One module per log format (`detect()`, `check()`, `parse()`), registered in `formats::registry()`. |
| `src-tauri/src/engine.rs`, `shapefile.rs` | Generic conversion and the SHP/SHX/DBF/PRJ writer. |
| `src-tauri/src/rx/` | Prescriptions: reading (`read.rs`, `import/`), monitor profiles (`profiles.rs`), native writers (`native/`) and export (`mod.rs`). |
| `src-tauri/src/commands.rs` | The Tauri commands the interface calls. |
| `ui/` | The interface (`app.js`, `rx.js`, translations in `i18n.js`). |

Edge smoothing comes from an external crate pinned by git tag in
`src-tauri/Cargo.toml`; fixes to the smoothing engine go to that repository.

## Adding a log format

1. Create `src-tauri/src/formats/<brand>_<format>.rs` with:
   - `detect()`: finds the candidates (a file or a field folder, depending on
     the format) by filtering the file index built once per search. It has to
     be cheap and silently skip what only shares the extension (any `.csv`).
   - `parse()`: decodes each unit into generic `Feature`s.
   - `check()`, if needed: what does belong to the monitor but is empty or
     damaged is rejected here and listed as not convertible. By default it
     parses the whole thing; `empty_reason()` gives the reason.
2. Register it in `formats::registry()`.
3. If one file yields several outputs (like Raven: one layer per product),
   `detect()` returns one group per output, told apart by `sub_unit`.
4. If the rate columns aren't named as such (ControlAgro uses `DS`, `DF`),
   declare them in `dose_fields()` so the preview colors the map by them.
5. Document the output columns in [log-formats.md](log-formats.md).

There's no need to touch `shapefile.rs` (the writer is generic, for points,
polygons and lines) or the UI.

## Portable packaging

```sh
cargo tauri build
```

- **Windows**: the standalone `.exe` in `src-tauri/target/release/bonconverter.exe`
  (runs without installing; WebView2 ships with Windows 10/11), renamed to
  `BonConverter_vX.Y.Z.exe` (CI does it). The NSIS/MSI installer that
  `cargo tauri build` also produces is not needed.
- **Linux**: the `.AppImage` in `src-tauri/target/release/bundle/appimage/`, a
  single executable file.
- **macOS**: zip the `.app` in `src-tauri/target/release/bundle/macos/`.
  Without an Apple Developer certificate it can't be signed or notarized, so
  Gatekeeper warns the first time it is opened (right click → Open).

Each OS can only build its own package (Tauri compiles natively): Linux and
macOS builds have to be made on that OS, or in CI.

## CI builds and releases

`.github/workflows/build.yml` builds Windows/Linux/macOS in parallel on GitHub
runners.

- **Manually, without a release**: *Actions* tab → "Build" → *Run workflow*.
  The three builds are kept as downloadable artifacts of that run (deleted
  after 90 days).
- **Tagging a version** builds the three and creates a GitHub Release with the
  files attached:
  ```sh
  git tag vX.Y.Z
  git push origin vX.Y.Z
  ```
  Bump the version in `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json`
  first (and `APP_RELEASE_DATE` in `commands.rs`): the build fails if those
  two versions don't match each other or the tag.

## Design

Theme inspired by VS Code "Dark Modern": background `#1f1f1f`/`#181818`,
Segoe UI / Consolas fonts (see `ui/styles.css`), with the icon's green/teal as
accent. A single dark theme, no light mode.

The icon (`src-tauri/icons/source-icon-1024.png`) is a navy tile with the teal
"sync_alt" glyph from Material Icons (Apache-2.0), with no Google or
third-party logo. To regenerate it after changing the source:

```sh
cargo tauri icon src-tauri/icons/source-icon-1024.png
```

The screenshots in `docs/images/` are taken from the app with synthetic data
(made-up fields and rates), not from real farms.
