# Hwacha <img width="150" height="100" alt="Crimson Triangle Sunburst Emblem" src="https://github.com/user-attachments/assets/315b9fe7-a5f5-4c71-9ff5-b3f74c57bc84" />

## Tutorial video

[![Hwacha tutorial: a silent walk through every feature](docs/media/hwacha-tutorial-poster.png)](docs/media/hwacha-tutorial.mp4)

The video has captions and no sound. Its length is approximately 3.6 minutes. To see the video, click the picture or open [`hwacha-tutorial.mp4`](docs/media/hwacha-tutorial.mp4). The video shows these items:

- Projects, the toolbar, the examples and the editor
- The time course and its plot, the Y Axis selections, the plot style, Reset and the sliders
- PDF and PNG export
- Steady state, parameter scan and history
- Text View with its Python script, and the 3D view
- The Stochastic tab, Bifurcation, Calibrate, Validate, Analyze, Annotate and Pathway
- Model export, BioModels, the themes and the assistant

A test makes the video. The test operates the real app window with a pointer that moves, and the app draws each frame headless. The assistant scene shows a prepared reply from a test server on your computer. Thus, it is not the output of a real AI model, and no data goes through the network.

To make the video again, use these commands:

```sh
brew install ffmpeg   # once; it only encodes the frames and is not part of the app
cargo test --release --manifest-path app/Cargo.toml --test tutorial -- --ignored --nocapture
```

The test writes `docs/media/hwacha-tutorial.mp4` and its poster image. If ffmpeg is not installed, the test keeps the frames and prints the applicable ffmpeg command.

Hwacha is a desktop app for mathematical models of biological systems. Examples of these systems are chemical reactions, gene circuits and metabolic pathways. You write a model and simulate it. Then you fit the model to lab data and do checks on it.

Hwacha is one program, and its language is Rust. The simulation engine, [RoadRunner Nitro](https://github.com/gshinkimchi/libroadrunner_nitro), runs in the program. Hwacha has no server, no web page and no Python.

Hwacha uses the layout of [Iridium](https://github.com/sys-bio/IridiumSimulator) from the Sauro Lab at the University of Washington. The control panel is on the left, the model is in the middle, and the output is on the right. This layout is the same for each analysis on the toolbar.

## Features

- **Models.** Write Antimony in the editor, or import SBML or Antimony with **File > Import File**. To find a published model in BioModels and open it as a new project, use **File > Open from BioModels**. The app contains 30 example models.
- **Time course.** This is a deterministic simulation. **Reset** runs the simulation one time from the initial conditions. The **Stochastic** tab runs the Gillespie method with a seed. It does one run, or an ensemble with its mean and sd.
- **Steady state.** Hwacha calculates concentrations, eigenvalues, the Jacobian and elasticities. It also calculates flux control coefficients and concentration control coefficients. If the solver finds no steady state, Hwacha simulates the model until it settles, and a note tells you this.
- **Parameter scan.** Change one value through a linear range, a log range or a list. The results are time courses or steady states.
- **Plots.** Hwacha has 2D plots, a table view and a 3D view. The sliders change parameters and initial values, and then the simulation runs again. The SBML, SED-ML, COMBINE archive and Python exports use the slider values. The Antimony export is the model text and does not include them. **History** restores earlier runs.
- **Calibrate.** Fit parameters to CSV, TSV or JSON data, or to a PEtab problem. The local, multistart and global methods run on the fitting core of the engine. Refer to [docs/CALIBRATION.md](docs/CALIBRATION.md).
- **Validate.** There are three checks: ModelMRI (residual patterns), rate law checks and structural checks.
- **Bifurcation.** [bifurcata-rs](https://github.com/sys-bio/bifurcata-rs) does equilibrium continuation. Hwacha uses the copy that ships with the engine. It finds folds, branch points and Hopf points.
- **Analyze.** The interaction map shows which species activates or inhibits which species, and it lists the feedback loops. The frequency response (Bode plot) shows the gain and the phase from a parameter to a species.
- **Annotate.** Hwacha suggests database terms for the molecules, reactions and compartments. You accept or reject each term. The accepted terms go into the model text and the SBML export.
- **Pathway.** [PathwayDesigner](https://github.com/sys-bio/PathwayDesigner-rs) runs in its own tab. Diagram edits go to the model only after you click **Apply to model**. Hwacha shows the edits as a diff for your review.
- **Export.** Hwacha exports these items:
  - The model as Antimony or SBML. The SBML file includes the diagram as SBML Layout and Render.
  - SED-ML and a COMBINE archive (.omex).
  - The results as CSV.
  - The plot as PNG or vector PDF. You can also copy the plot as PNG.
  - A Python script.
  - From Calibrate: the result as JSON, the trajectories as CSV, and a reproduction script.
- **Assistant.** The assistant is a chat bar at the bottom of the window. There is no Assistant tab.
  - **AI source.** Click the **+** button to select Claude Code, Codex, an API key or a local model server. The API key can be for Anthropic or for an OpenAI-compatible service.
  - **Tools.** Each AI source can use the Hwacha tools: it can simulate, fit, validate and make figures. A local model must support tool calls. If it does not, the reply tells you that the tools are off.
  - **Chats.** Replies show as Markdown. Hwacha saves each chat as one file in `<data dir>/chats/`. When you open an old chat again, the AI gets the full saved history. To delete a chat, click the trash icon two times.
  - **View.** Click the chevron to hide the conversation and keep the plot in view.
  - **Skills.** The assistant has three skills: `tellurium`, `pathway-modeling` and `mca`. Layla is an optional skill router that runs on your computer. The Layla weights (approximately 840 MB) download only when you click **Download Layla**.
  - **Model changes.** The assistant shows each model change as a diff, and you apply it.
- **MCP.** `hwacha mcp` connects an external AI client, such as Claude Code or Codex, to the Hwacha engine. The client can load a model, simulate, fit, validate and export. Refer to [docs/MCP.md](docs/MCP.md).

Hwacha does not run, find or install Python at any time. You run the exported Python scripts in your own Python with `tellurium_nitro`.

## Download

Download the file for your computer from the [latest GitHub Release](https://github.com/gshinkimchi/hwacha/releases/latest). Each file contains the full app, which is one program that includes the Nitro engine. There is no installer.

Hwacha does not use Python. It does not install files outside the folder where you put it. It does not change Python or other software on your computer. Hwacha saves your projects in your user data folder. To remove the app, delete it.

- **macOS 14 or newer (Apple Silicon)**: `Hwacha-<version>-macos-arm64.dmg`
- **macOS 14 or newer (Intel)**: `Hwacha-<version>-macos-x86_64.dmg`
- **Windows (x64)**: `Hwacha-<version>-windows-x64.zip`
- **Linux (x86_64)**: `Hwacha-<version>-linux-x86_64.tar.gz`

For the newest code, use the [dev build](https://github.com/gshinkimchi/hwacha/releases/tag/dev). Each push to `main` builds it again. It has the same four files, with names that start with `Hwacha-<version>-dev-...`. The dev build is a prerelease. Thus, it can be less stable than the latest release.

Apple and Microsoft did not sign these files. Thus, the system asks for your approval one time, before you open the app for the first time.

**macOS**

1. Open the `.dmg` file.
2. Drag **Hwacha** onto the **Applications** folder, and wait until the copy is complete.
3. Open **Hwacha** from **Applications**.
4. When macOS tells you that it cannot open the app, click **Done**.
5. Open **System Settings → Privacy & Security**.
6. Scroll down, and click **Open Anyway** adjacent to Hwacha.
7. Enter your password to approve.

As an alternative to steps 3 through 7, run this command one time in Terminal. Then open Hwacha.

`xattr -dr com.apple.quarantine /Applications/Hwacha.app`

**Windows**

1. Right-click the `.zip` file and select **Extract All**.
2. Put `Hwacha.exe` in a folder of your choice.
3. Double-click `Hwacha.exe`.
4. If SmartScreen shows "Windows protected your PC", click **More info → Run anyway**.

**Linux**

1. Extract the archive: `tar -xzf Hwacha-<version>-linux-x86_64.tar.gz`
2. Run `Hwacha/hwacha`.

On Linux, the app must have a desktop session with OpenGL. Usual desktop installations include OpenGL.

To build the app yourself, refer to [Build from source](#build-from-source).

## Your first five minutes

When you start Hwacha for the first time, it makes a project with the name "Starter Project". The project contains the model below. After that, Hwacha opens the last project that you used.

```
A -> B; k1*A
B -> C; k2*B
k1 = 0.35; k2 = 0.2
B = 0; C = 0
A = 10
```

A changes into B at the rate `k1*A`. B changes into C at the rate `k2*B`. The initial value of A is 10.

1. Click **Simulate** (⌘↵, or Ctrl+Enter on Windows and Linux). In the plot, A decreases, B increases and then decreases, and C increases.
2. Select **View > Sliders**.
3. Drag `k1` or `k2`.
4. To write the slider values into the model text, click **Copy Slider Values to Model**.
5. Select **Steady** on the toolbar.
6. Click **Compute**.
7. Select a different model from **File > Examples**, or open one with **File > Open from BioModels**.

Hwacha saves a project automatically, approximately one second after a change. A project contains the model, the simulation settings, the scan settings, the plotted variables, the sliders and the run history. The project is a JSON file in your user data folder. On macOS, this folder is `~/Library/Application Support/Hwacha/projects`.

The project also contains the Calibrate tab with your measured data, the parameters and the last fit. If you share the project file, you share that data.

The project does not include the Pathway, Validate and Bifurcation tabs. Hwacha saves the assistant chats separately, in the `chats` folder of the same data folder.

## Build from source

You must have git and Rust 1.99 or newer ([rustup](https://rustup.rs)). Cargo uses git to get the engine and PathwayDesigner.

```sh
git clone https://github.com/gshinkimchi/hwacha.git
cd hwacha
scripts/dev.sh                                         # build and run (release mode)
cargo build --release --manifest-path app/Cargo.toml   # binary at app/target/release/hwacha
```

To build the app without the assistant, use this command. This build has no chat bar, no `ai.*` handlers and no Layla.

```sh
cargo build --release --no-default-features --manifest-path app/Cargo.toml
```

The binary has these command-line options:

- `hwacha --version` shows the version.
- `hwacha --smoke` simulates a built-in example without a window.
- `hwacha mcp [--root DIR]` starts the MCP server.

To run the tests, use these commands:

```sh
cargo test --manifest-path app/Cargo.toml
cargo test --workspace --manifest-path engine/Cargo.toml
```

To make a package on a Mac, run `scripts/package-mac.sh [VERSION]`. The script builds `build/Hwacha.app` and a `.dmg` for the type of that Mac (Apple Silicon or Intel).

When you push a tag such as `v0.1.0`, GitHub runs [.github/workflows/release.yml](.github/workflows/release.yml). This workflow builds the downloads for macOS (Apple Silicon and Intel), Windows and Linux. Then it does a check of each download with `scripts/smoke.sh`. A push to `main` does the same for the `dev` prerelease. For more data, refer to [docs/RUN.md](docs/RUN.md).

## Architecture

- `app/` is the desktop app (crate `hwacha`). It uses eframe 0.37 with glow, and the egui-elegance widgets. It calls the engine in the same process.
- `engine/` is the crate `hwacha-engine`. It contains the model session and a registry of named handlers, such as `calib.fit` or `export.sbml`.
- `engine/features/` contains one crate for each feature: `ai`, `bifurcation`, `calibration`, `export`, `layla`, `pathway`, `sbmlimport` and `validation`. Each feature adds its handlers in `app/src/registry.rs`.
- `vendor/pathway-designer` contains a copy of `pd-app` from PathwayDesigner, with `hwacha.patch` applied.

The app tabs and `hwacha mcp` call the same handlers. For the handler payloads, refer to [docs/CONTRACTS.md](docs/CONTRACTS.md).

## Documents

- [docs/SPEC.md](docs/SPEC.md): the window and each tab.
- [docs/RUN.md](docs/RUN.md): how to build and package the app, and the data folders.
- [docs/CALIBRATION.md](docs/CALIBRATION.md): the methods that fit a model to data.
- [docs/MCP.md](docs/MCP.md): how to connect an external AI client.
- [docs/CONTRACTS.md](docs/CONTRACTS.md): the handler payloads.
- **Help > Antimony Reference** in the app: the model language.

## Credits and license

- [libroadrunner_nitro](https://github.com/gshinkimchi/libroadrunner_nitro): the RoadRunner Nitro engine, antimony-rs and sbml-io, by gshinkimchi.
- [bifurcata-rs](https://github.com/sys-bio/bifurcata-rs) and [PathwayDesigner-rs](https://github.com/sys-bio/PathwayDesigner-rs) from sys-bio.
- [Iridium](https://github.com/sys-bio/IridiumSimulator) by the Sauro Lab, University of Washington. NIH/NIBIB grant P41EB023912 supported the upstream work. Hwacha is independent. The upstream authors and funders do not endorse it.
- [egui](https://github.com/emilk/egui) and egui-elegance for the interface.
- The SB Modeling Agent is the source of the agent definition and the skills of the assistant. Hwacha uses adapted versions.

The license of Hwacha is the [MIT License](LICENSE.md). This license does not apply to the third-party material in this repository. That material keeps its own terms:

- `vendor/pathway-designer`: MIT, copyright Herbert Sauro. See its [LICENSE](vendor/pathway-designer/LICENSE).
- `app/assets/annotate`: data from BiGG Models, ChEBI and BioModels. The BiGG Models license permits only educational, research and non-profit use of the legacy content. See [DATA-SOURCES.md](app/assets/annotate/DATA-SOURCES.md).
- `engine/features/ai/assistant/skills`: this folder includes text from Herbert M. Sauro's *Systems Biology* books, copyright Herbert M. Sauro, all rights reserved.
