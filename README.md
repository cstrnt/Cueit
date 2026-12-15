# CueIt

**The free, open-source Mixed In Key.** CueIt analyses your tracks, auto-places
hot cues, and exports them to Rekordbox, Traktor, Mixxx and Serato.

> ### Alpha 2 — full Rust rewrite
>
> CueIt is now a single **Rust** project. One shared core powers a native desktop
> app (Linux, macOS and **Windows**), a CLI, and a **WebAssembly** build for the
> browser — from the same code. The previous Python version is **deprecated**
> (see [below](#why-the-python-version-is-deprecated)).

**▶ Try the web demo:** **https://cureportal.github.io/Cueit/** — the **same UI as
the desktop app**, running entirely in your browser (analysis via the pure-Rust
DSP engine compiled to WebAssembly). Nothing is uploaded. Neural models are
desktop-only.

```
tempo + key (Camelot)     -> pure-Rust DSP  (optionally Deezer S-KEY model)
beat + downbeat grid      -> pure-Rust DSP
structure (intro / drop)  -> MFCC self-similarity segmentation
cue inference             -> DJ-style heuristics (intro / drop / breakdown / outro)
```

## Why the Python version is deprecated

The first CueIt was Python. Its analysis depended on **Essentia**, and Essentia
publishes Python wheels **only for Linux and macOS** — there are **no Windows
wheels at all**, and no source distribution for current releases. On Windows the
only way to run Essentia was inside **WSL2**, which is a poor prerequisite for a
desktop DJ tool: a full Linux VM, a display server (WSLg), audio plumbing, and
`/mnt/c` file paths.

Rather than ask Windows users to install WSL, CueIt was rewritten in Rust:

- a **pure-Rust DSP engine** replaces Essentia (no native blobs, no WSL),
- the **same code** runs natively on Windows, macOS and Linux, and
- it **compiles to WebAssembly** for the browser build.

The old Python tree (`cueit/`, `pyproject.toml`) is kept only for reference and
is no longer maintained.

## Features

- Tempo, musical key, Camelot code and loudness analysis
- Beat grid + downbeat detection
- Structural segmentation: intro / verse / drop / breakdown / outro
- Automatic hot-cue inference, snapped to the downbeat grid
- Waveform GUI with draggable cue handles, undo/redo, playback and zoom
- **Batch jobs**: files, folders, or an entire DJ library; queue and analyse many
  tracks in parallel across all CPU cores, with a **CPU-limit** control so the
  machine stays responsive
- Import track lists from **Mixxx**, **Rekordbox** and **Traktor**, or a folder
- **Exporters**: Rekordbox (`rekordbox.xml`), Traktor (`collection.nml`),
  **Mixxx** (direct SQLite), **Serato** (ID3 tags), JSON, CSV
- Optional **neural models** (ONNX Runtime): Deezer **S-KEY** for key detection
  (and Beat This! for beats, currently disabled pending tuning)

## Install

Requires **ffmpeg** on your `PATH`.

### Download (desktop)

Prebuilt desktop builds are attached to the
[Releases](https://github.com/CurePortal/Cueit/releases) page
(Linux `.deb`/`.rpm`/AppImage, macOS `.dmg`, Windows `.msi`/`.exe`).

### Build from source

Requires a Rust toolchain (1.75+), Node 18+ and pnpm.

```bash
git clone https://github.com/CurePortal/Cueit
cd Cueit

# CLI only
cargo build --release -p cueit

# Desktop app (Tauri)
cd crates/cueit-tauri && pnpm install
pnpm tauri dev            # develop
pnpm tauri build          # release bundles / installers
```

> **Manual release build note:** Tauri decides dev vs. production from the
> `custom-protocol` feature. `pnpm tauri build` sets it; a plain
> `cargo build --release` must pass it too, or the window will try to load the
> dev-server URL:
> `cargo build --release -p cueit-tauri --features custom-protocol`.

### Web (WebAssembly)

```bash
wasm-pack build crates/cueit-wasm --target web --release --out-dir web/pkg
# then serve web/ (e.g. python3 -m http.server) or deploy to GitHub Pages
```

The web build runs the pure-Rust DSP engine in the browser; the neural models
are desktop-only.

### Neural models (optional, desktop)

Two open, MIT-licensed models via ONNX Runtime:
**Beat This!** (CPJKU, ISMIR 2024) and Deezer **S-KEY** (ICASSP 2025).

Weights download on first use to `~/.local/share/CueIt/models` (S-KEY is ~0.3 MB).
Disable with `cueit analyze --no-models`, or toggle in the app with the
**AI models** button. When unavailable, the pure-Rust DSP engine is used.

## CLI

```bash
cueit analyze ~/Music/albums
cueit analyze ~/Music/albums --export rekordbox --out ~/exports --workers 12 --cpu-limit 75
cueit analyze --library mixxx --export mixxx
cueit analyze track.flac --export serato
cueit libraries
```

## Desktop app

- Queue tracks (files / folder / DJ library), set **Threads** and **CPU** limit,
  run the batch (resumable, cancellable).
- Inspect each track: waveform with section shading and **draggable cue handles**
  (arrows top/bottom), edit or **double-click the waveform to add a cue**,
  undo/redo, playback (native via `rodio`), zoom with the wheel.
- Export the whole session to Rekordbox / Traktor / Mixxx / Serato / JSON / CSV.

Keyboard shortcuts: `Space` play/pause, `←/→` seek, `C` cue at playhead, wheel
zoom, `Ctrl+Z`/`Ctrl+Shift+Z` undo/redo, `Ctrl+R` run, `F1` for all.

## Workspace layout

| crate | role |
| --- | --- |
| `crates/cueit-core` | domain model, pure-Rust DSP, cue inference, exporters, importers, session, batch runner. Compiles native **and** `wasm32`. |
| `crates/cueit-cli` | `cueit` CLI |
| `crates/cueit-tauri` | desktop app (Tauri v2) |
| `crates/cueit-wasm` | `wasm-bindgen` bindings for the web build |
| `frontend/` | React + TypeScript + Vite UI |
| `web/` | static WASM web app (GitHub Pages) |

## Status

Alpha 2. Working: DSP engine, cue inference, all exporters/importers, session
persistence, parallel batch with CPU limiting, CLI, desktop app (waveform, cues,
playback, undo/redo), web build, and the S-KEY key model.

Known limitations: Beat This! beats are disabled pending log-mel front-end
validation (the DSP beat grid is used instead); cue selection heuristics are still
being tuned against labelled tracks.

## License

MIT. Bundled/optional models: Beat This! and S-KEY are MIT.


## Engine DJ export

On CueIt Desktop select **Engine DJ (rekordbox XML import)**, choose an output directory, and click **Export all**. With the CLI:

```sh
cueit analyze /path/to/music --export engine-dj --out ./exports
```

Both write `cueit-engine-dj.xml` with a **CueIt for Engine DJ** playlist, up to eight hot cues per track, musical-key metadata, and a constant-tempo 4/4 grid anchored to the first detected downbeat (omitted if no valid downbeat was detected).

In Engine DJ Desktop, go to **Settings → Library**, enable **rekordbox**, and set **Cue/Loop Type** to **Hot Cues/Loops**. In the rekordbox collection pane, click **Update Rekordbox Library**, select the exported XML, then click **Import** next to **CueIt for Engine DJ**. Use Engine DJ's Sync Manager to export it to your device. See [Engine DJ's import instructions](https://support.enginedj.com/support/solutions/articles/69000798942-importieren-einer-rekordbox-sammlung-in-engine-dj-playlists-hot-cues-loops-beat-grid-).

This uses Engine DJ's rekordbox XML importer; it does not edit your Engine database or audio files or produce a ready-to-play USB. Keep the referenced files at the same local paths during import. The browser build cannot resolve real local file paths, so this option is desktop/CLI only. Test a few tracks on a spare playlist or drive before importing a full collection. Check the first downbeat, key and hot-cue placement in Engine DJ; reanalysis in Engine DJ may replace key/tempo information. Variable-tempo grids are not exported.

## CueIt native desktop (GPUI preview)

The standalone package in `desktop/` offers a native track-preparation deck built with [GPUI Kit](https://gpui-kit.com/). It keeps the existing Tauri app, browser build and CLI available unchanged.

```sh
cargo run --locked --manifest-path desktop/Cargo.toml --release
# Open with local tracks already queued, and optionally analyze them:
cargo run --locked --manifest-path desktop/Cargo.toml --release -- --analyze-on-open "/path/to/track.wav"
```

Use a current stable Rust toolchain for the GPUI dependencies (the original application's toolchain guidance is separate). Install FFmpeg and make `ffmpeg` and `ffplay` available on PATH. Linux also needs the GPUI platform libraries (X11, fontconfig and a working Vulkan driver; the file chooser requires an XDG Desktop Portal).

1. **Add files** or **Add folders**; a folder adds supported audio files directly inside it, not nested folders.
2. Select **Analyze** for local DSP analysis, then select a track. The deck shows BPM, musical key, Camelot code, and waveform.
3. Click the waveform or use **Jump** to move the playhead. **Play / Pause** previews the track. Use **Add cue at playhead** or **Remove** to edit the cues.
4. Save **Export Engine DJ** as XML, then use the Engine DJ instructions above. This exports analyzed tracks only.

This preview uses the existing DSP engine without neural model downloads. Session persistence, drag-and-drop, and other export formats remain in the existing desktop application or CLI; GPUI cue edits stay in the current session until exported.

### Optional CUE-DETR suggestion lane

CUE-DETR is a separate, local experimental second opinion for already analyzed tracks, not a replacement for the existing DSP hot cues. Choose **CUE-DETR → Generate locally** in the inspector. Purple markers and rows are unlabelled proposals: **Jump** to audition using the transport, **Accept** to append one hot cue, or **Dismiss** to remove a proposal. Nothing enters your Engine DJ export until you accept it. Existing hot cues keep their names and slots; a proposal within 350 ms of an existing hot cue or beyond the eight-pad limit cannot be accepted. Near-duplicate proposals and points less than 250 ms from the end are filtered. The displayed `Rel.` score is normalized within the track, not a probability that a cue is correct.

The GPUI build does not install Python, bundle weights, or download anything when you generate proposals. Use a trusted local Python installation and the checked assets. Below is a reproducible Linux x86-64 CPU setup (Python 3.12); on macOS, get the matching `torch` / `torchvision` builds via [PyTorch's official installation instructions](https://pytorch.org/get-started/locally/) instead of the Linux CPU index. Continue with the same project dependencies.

```sh
root="$HOME/.local/share/cueit-cue-detr"
mkdir -p "$root/assets/model" "$root/assets/processor"
python3.12 -m venv "$root/venv"
"$root/venv/bin/python" -m pip install --index-url https://download.pytorch.org/whl/cpu torch==2.8.0 torchvision==0.23.0
"$root/venv/bin/python" -m pip install transformers==4.42.3 timm==1.0.7 librosa==0.10.2.post1 numpy==1.26.4 scipy==1.14.0 matplotlib==3.9.4 pillow==10.4.0 soundfile==0.13.1
model=https://huggingface.co/disco-eth/cue-detr/resolve/caca89ab48f3187a98beb0fdf782e7f0626dcad2
curl -fL "$model/config.json" -o "$root/assets/model/config.json"
curl -fL "$model/model.safetensors" -o "$root/assets/model/model.safetensors"
curl -fL https://huggingface.co/facebook/detr-resnet-50/resolve/1d5f47bd3bdd2c4bbfa585418ffe6da5028b4c0b/preprocessor_config.json -o "$root/assets/processor/preprocessor_config.json"

export CUEIT_CUE_DETR_PYTHON="$root/venv/bin/python"
export CUEIT_CUE_DETR_ASSETS="$root/assets"
cargo run --locked --manifest-path desktop/Cargo.toml --release
```

The runner validates SHA-256 for all three files, uses `model.safetensors` only (~166 MB), invokes Hugging Face in offline mode with local paths, and blocks ordinary Python socket connections. It is not a security sandbox for an untrusted Python interpreter or native library. Inference uses only the local file; neither the audio nor the result is uploaded. Up to 15-minute tracks are supported, subject to a 120-second local CPU timeout. If setup is missing or inference fails, the existing DSP cues stay intact. The implementation is adapted from [ETH DISCO's CUE-DETR example](https://github.com/ETH-DISCO/cue-detr/tree/d0462856ed2f59a1fb65267cfbe87340a65ad1bb) under the included MIT license.

For a quick local check on one explicit track, add `-- --analyze-on-open --suggest-on-open "/path/to/track.wav"` to the launch command. This only displays proposals, never accepts or exports them. CUE-DETR was trained on DJ cues and may suggest useful points or miss them; check each point by ear.
