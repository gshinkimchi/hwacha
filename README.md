# Hwacha <img width="150" height="100" alt="Crimson Triangle Sunburst Emblem" src="https://github.com/user-attachments/assets/315b9fe7-a5f5-4c71-9ff5-b3f74c57bc84" />

## Tutorial video

[![Hwacha tutorial: a silent walk through every feature](docs/media/hwacha-tutorial-poster.png)](docs/media/hwacha-tutorial.mp4)

A silent video of about 3.2 minutes, with captions: projects, the toolbar and examples, the editor, the time course and plot, Y Axis choices, plot style, Reset, sliders, PDF and PNG export, steady state, parameter scan, history, Text View with its Python script, 3D, the Stochastic tab, Bifurcation, Calibrate, Validate, Pathway, export, BioModels, themes and the assistant. Click the picture to watch it, or open [`hwacha-tutorial.mp4`](docs/media/hwacha-tutorial.mp4).

The app draws every frame itself, headless, in a test that drives the real window with a moving pointer. The assistant scene talks to a fake endpoint on your own computer, so nothing goes over the network. To make the video again:

```sh
brew install ffmpeg   # once; it only encodes the frames and is not part of the app
cargo test --release --manifest-path app/Cargo.toml --test tutorial -- --ignored --nocapture
```

The test writes `docs/media/hwacha-tutorial.mp4` and its poster image. Without ffmpeg it keeps the frames and prints the ffmpeg command to run.

Hwacha is a desktop app for building and testing mathematical models of biological systems, such as chemical reactions, gene circuits and metabolic pathways. You write a model, simulate it, fit it to lab data and check it.

Hwacha is one program written in Rust. The simulation engine, [RoadRunner Nitro](https://github.com/gshinkimchi/libroadrunner_nitro), runs inside it. There is no server, no web page and no Python. Hwacha follows the layout of [Iridium](https://github.com/sys-bio/IridiumSimulator) from the Sauro Lab at the University of Washington: control panel on the left, model in the middle, output on the right, for every analysis on the toolbar.

## Features

- **Models.** Write Antimony in the editor, or import SBML or Antimony with **File > Import File**. Search BioModels with **File > Open from BioModels** to open a published model as a new project. 30 example models are built in.
- **Time course.** Deterministic simulation. **Reset** runs once from the initial conditions. The **Stochastic** tab runs Gillespie with a seed, one run or an ensemble with its mean and sd.
- **Steady state.** Concentrations, eigenvalues, Jacobian, elasticities, and flux and concentration control coefficients.
- **Parameter scan.** Vary one value over a linear, log or listed range, as time courses or steady states.
- **Plots.** 2D plots, a table view, and a 3D view. Sliders change parameters and initial values and re-run. **History** restores earlier runs.
- **Calibrate.** Fit parameters to CSV, TSV or JSON data, or to a PEtab problem. Local, multistart and global methods run on the engine's fitting core. See [docs/CALIBRATION.md](docs/CALIBRATION.md).
- **Validate.** Three checks: ModelMRI (residual patterns), rate law checks and structural checks.
- **Bifurcation.** Equilibrium continuation with fold, branch point and Hopf detection, by [bifurcata-rs](https://github.com/sys-bio/bifurcata-rs).
- **Pathway.** [PathwayDesigner](https://github.com/sys-bio/PathwayDesigner-rs) runs in its own tab. Diagram edits reach the model only after **Apply to model**, as a diff you review.
- **Export.** Antimony, SBML (with the diagram as SBML Layout and Render), SED-ML, COMBINE archive (.omex), results as CSV, the plot as PNG or vector PDF (or copied as PNG), and a Python script. Calibrate also exports its result as JSON, trajectories as CSV and a reproduction script.
- **Assistant.** A chat bar that floats at the bottom of the window (there is no Assistant tab). It uses Claude Code, Codex, an Anthropic or OpenAI-compatible API key, or a local model server, chosen under its **+** button. Replies render as Markdown. Chats are saved in `<data dir>/chats/`, one file each. Reopen a past chat and the AI gets its whole saved history again, or delete it with the trash icon (press it twice). The chevron folds the conversation away so the plot stays in view. It has three skills (`tellurium`, `pathway-modeling`, `mca`) and an optional skill router, Layla, that runs on your computer. Layla's weights (about 840 MB) download only when you press **Download Layla**. Model changes from the assistant come back as a diff you apply.
- **MCP.** `hwacha mcp` lets an outside AI client such as Claude Code or Codex load a model, simulate, fit, validate and export through Hwacha's engine. See [docs/MCP.md](docs/MCP.md).

Hwacha never runs, finds or installs Python. The exported Python scripts are for you to run in your own Python with `tellurium_nitro`.

## Download

Choose one file for your computer from the [latest GitHub Release](https://github.com/gshinkimchi/hwacha/releases/latest). Each download is the whole app: one program with the Nitro engine built in. There is no installer. Hwacha does not use Python, does not install anything outside the place you put it, and does not touch any Python or other software already on your computer. Your projects are saved in your user data folder. To remove the app, delete it.

- **macOS 14 or newer (Apple Silicon)**: `Hwacha-<version>-macos-arm64.dmg`
- **macOS 14 or newer (Intel)**: `Hwacha-<version>-macos-x86_64.dmg`
- **Windows (x64)**: `Hwacha-<version>-windows-x64.zip`
- **Linux (x86_64)**: `Hwacha-<version>-linux-x86_64.tar.gz`

To try the newest code, use the [dev build](https://github.com/gshinkimchi/hwacha/releases/tag/dev). It is rebuilt from `main` on every push, with the same four files named `Hwacha-<version>-dev-...`. It is a prerelease, so it may be less stable than the latest release.

The downloads are not signed by Apple or Microsoft, so the system asks once before the first open.

**macOS**

1. Open the `.dmg`, drag **Hwacha** onto the **Applications** folder, and wait for the copy to finish.
2. Open **Hwacha** from **Applications**. When macOS says it cannot be opened, click **Done**.
3. Open **System Settings → Privacy & Security**, scroll down, and click **Open Anyway** next to Hwacha. Confirm with your password.

Or paste this into Terminal once, then open Hwacha normally: `xattr -dr com.apple.quarantine /Applications/Hwacha.app`

**Windows**

1. Right-click the `.zip` and choose **Extract All**. Put `Hwacha.exe` wherever you like.
2. Double-click `Hwacha.exe`. If SmartScreen says "Windows protected your PC", click **More info → Run anyway**.

**Linux**

1. Extract the archive: `tar -xzf Hwacha-<version>-linux-x86_64.tar.gz`
2. Run `Hwacha/hwacha`. It needs a desktop session with OpenGL, which normal desktop installs have.

See [Build from source](#build-from-source) to build it yourself.

## Your first five minutes

On first launch, Hwacha creates a project called "Starter Project" with this model. Later launches open the project you used last.

```
A -> B; k1*A
B -> C; k2*B
k1 = 0.35; k2 = 0.2
B = 0; C = 0
A = 10
```

A turns into B at rate `k1*A`, and B turns into C at rate `k2*B`. A starts at 10.

1. Press **Simulate** (⌘↵, Ctrl+Enter on Windows and Linux). The plot shows A falling, B rising then falling, and C rising.
2. Turn on **View > Sliders** and drag `k1` or `k2`. **Copy Slider Values to Model** writes the values into the model text.
3. Choose **Steady State** on the left and press **Compute**.
4. Pick another model from **File > Examples**, or open one with **File > Open from BioModels**.

Projects save themselves about once a second after a change. A project keeps the model, the simulation and scan settings, the plotted variables, the sliders and the run history. It is a JSON file in your user data folder (on macOS, `~/Library/Application Support/Hwacha/projects`). The Pathway, Calibrate, Validate and Bifurcation tabs are not saved with the project. Assistant chats are saved on their own, in the `chats` folder of the same data folder.

## Build from source

You need Rust 1.95 or newer ([rustup](https://rustup.rs)) and git. Cargo fetches the engine, bifurcata-rs and PathwayDesigner by git.

```sh
git clone https://github.com/gshinkimchi/hwacha.git
cd hwacha
scripts/dev.sh                                         # build and run (release mode)
cargo build --release --manifest-path app/Cargo.toml   # binary at app/target/release/hwacha
```

Build without the assistant (no assistant chat bar, no `ai.*` handlers, no Layla):

```sh
cargo build --release --no-default-features --manifest-path app/Cargo.toml
```

Command-line options of the binary: `hwacha --version`, `hwacha --smoke` (simulates a built-in example without a window), and `hwacha mcp [--root DIR]`.

Tests:

```sh
cargo test --manifest-path app/Cargo.toml
cargo test --workspace --manifest-path engine/Cargo.toml
```

Packages: `scripts/package-mac.sh [VERSION]` builds `build/Hwacha.app` and a `.dmg` for the Mac it runs on (Apple Silicon or Intel). Pushing a tag such as `v0.1.0` runs [.github/workflows/release.yml](.github/workflows/release.yml), which builds the macOS (Apple Silicon and Intel), Windows and Linux downloads and checks each with `scripts/smoke.sh`. A push to `main` does the same for the `dev` prerelease. See [docs/RUN.md](docs/RUN.md) for details.

## Architecture

`app/` is the desktop app (crate `hwacha`): eframe 0.37 with glow, and the egui-elegance widgets. It calls the engine in the same process. `engine/` is the crate `hwacha-engine`, which holds the model session and a registry of named handlers such as `calib.fit` or `export.sbml`. Each feature is its own crate in `engine/features/` (`ai`, `bifurcation`, `calibration`, `export`, `layla`, `pathway`, `sbmlimport`, `validation`) and adds its handlers in `app/src/registry.rs`. The app's tabs and `hwacha mcp` call the same handlers. Handler payloads are in [docs/CONTRACTS.md](docs/CONTRACTS.md). PathwayDesigner's `pd-app` is vendored in `vendor/pathway-designer` with `hwacha.patch` applied.

## Documents

- [docs/SPEC.md](docs/SPEC.md): the window and each tab.
- [docs/RUN.md](docs/RUN.md): building, packaging and data folders.
- [docs/CALIBRATION.md](docs/CALIBRATION.md): the fitting methods.
- [docs/MCP.md](docs/MCP.md): connecting an outside AI client.
- [docs/CONTRACTS.md](docs/CONTRACTS.md): handler payloads.
- **Help > Antimony Reference** in the app: the model language.

## Credits and licence

- [libroadrunner_nitro](https://github.com/gshinkimchi/libroadrunner_nitro): the RoadRunner Nitro engine, antimony-rs and sbml-io, by gshinkimchi.
- [bifurcata-rs](https://github.com/sys-bio/bifurcata-rs) and [PathwayDesigner-rs](https://github.com/sys-bio/PathwayDesigner-rs) from sys-bio.
- [Iridium](https://github.com/sys-bio/IridiumSimulator) by the Sauro Lab, University of Washington. Upstream work was supported by NIH/NIBIB grant P41EB023912. Hwacha is independent and is not endorsed by the upstream authors or funders.
- [egui](https://github.com/emilk/egui) and egui-elegance for the interface.
- The assistant's agent definition and skills are adapted from the SB Modeling Agent.

Hwacha is released under the [MIT License](LICENSE.md). Third-party material in this repository keeps its own terms and is not covered by that licence:

- `vendor/pathway-designer`: MIT, copyright Herbert Sauro. See its [LICENSE](vendor/pathway-designer/LICENSE).
- `app/assets/annotate`: BiGG Models, ChEBI and BioModels data. The BiGG Models licence limits legacy content to educational, research and non-profit use. See [DATA-SOURCES.md](app/assets/annotate/DATA-SOURCES.md).
- `engine/features/ai/assistant/skills`: includes text from Herbert M. Sauro's *Systems Biology* books, copyright Herbert M. Sauro, all rights reserved.
