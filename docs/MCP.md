# Hwacha MCP server

`hwacha mcp` turns the Hwacha binary into a Model Context Protocol server. An AI client you already use (Claude Code, Codex, any MCP client) can then load a model, simulate, scan, compute steady state and MCA, run bifurcation, validation, calibration and exports through Hwacha's own Rust engine.

- It speaks JSON-RPC 2.0 over stdio, one JSON message per line. There are no sockets and no ports.
- It calls the same feature registry as the app (`app/src/registry.rs`) in process, so results match the GUI.
- It opens no window and needs no Python.
- The code is in `app/src/mcp.rs` and the test is in `app/tests/mcp.rs`.

```sh
hwacha mcp [--root DIR] [--safe]
```

`DIR` is the project folder that the server may read and write. The default is the current directory, which is where an MCP client starts the server. Logs go to stderr. stdout carries only protocol messages.

`--safe` is how the in-app assistant runs the server: no file is ever overwritten (every write must be a new file), and `save_project` and `calib_import_petab` are not offered.

Where the binary is:

- macOS: `/Applications/Hwacha.app/Contents/MacOS/hwacha`
- Windows: `hwacha.exe`
- Linux: `hwacha`
- Built from source: `app/target/release/hwacha`

## Add to Claude Code

```sh
claude mcp add hwacha -- /Applications/Hwacha.app/Contents/MacOS/hwacha mcp --root ~/models/glycolysis
```

Add `--scope user` to make it available in every project. Check it with `claude mcp list`, or with `/mcp` inside Claude Code. For a one-off run without changing any configuration, put this in a file and pass it with `claude --mcp-config <file> --strict-mcp-config`:

```json
{"mcpServers": {"hwacha": {"command": "/Applications/Hwacha.app/Contents/MacOS/hwacha", "args": ["mcp"]}}}
```

If `/mcp` shows `hwacha` failed with `Connection closed` on macOS, check that the binary runs: `/Applications/Hwacha.app/Contents/MacOS/hwacha --version`. Exit status 137 with no output means Gatekeeper killed it: an ad-hoc signed app downloaded with a browser carries `com.apple.quarantine`, and a quarantined binary started from a terminal or an MCP client is killed before it prints anything. Clear it once with `xattr -dr com.apple.quarantine /Applications/Hwacha.app`.

## Add to Codex

Put this in `~/.codex/config.toml`:

```toml
[mcp_servers.hwacha]
command = "/Applications/Hwacha.app/Contents/MacOS/hwacha"
args = ["mcp", "--root", "/path/to/project"]
```

Or run `codex mcp add hwacha -- /Applications/Hwacha.app/Contents/MacOS/hwacha mcp --root /path/to/project`.

## Any other client

Set `command` to the path of the `hwacha` binary and `args` to `["mcp"]`. Add `"--root", "<dir>"` if the client does not start the server in the project folder.

## Tools

The server holds one model session. Load a model first (`load_model`, `load_example`, `load_biomodel` or `open_project`); the other tools then run against it. These four run in request order on the reader thread, so a `simulate` sent right after a load always sees the new model. A load always starts from the model's initial values.

The server lists exactly these 51 tools (the `<area>_<verb>` rows come from `registry::build()`, so a feature crate added there shows up without changes here).

| Tool | What it does | App action |
|---|---|---|
| `load_model` | Load Antimony text (`antimony`), SBML text (`sbml`), or an Antimony or SBML file under the root (`path`; `.xml`/`.sbml` or text starting with `<` is SBML). SBML is converted as File > Import does; conversion notes come back in `importNotes`. Returns species, reactions and parameter values. | Import File, edit Antimony text |
| `list_examples`, `load_example` | The 30 bundled examples with their time-course presets; load one by `name`. The result has `preset` (`start`, `end`, `points`) and `xAxis` to pass to `simulate`. | File > Examples |
| `biomodels_search`, `load_biomodel` | Search BioModels (digits alone are a model number); download a model's SBML by `id`, convert and load it. `path` also saves the SBML under the root. Needs the internet. | Open from BioModels |
| `list_projects`, `open_project`, `save_project` | The app's saved projects. `open_project` loads one and returns its time-course, scan, selection and slider settings. `save_project` saves the loaded model as a new project (`name`), or into an existing one (`id`). | Start screen, New Project, autosave |
| `get_model`, `inspect_model` | Current source with its ids and values. `inspect_model` also returns compartments, the stoichiometry matrix, the plottable variables by group (`variables`, the Y Axis list) and the ids sliders and scans can set (`settable`). | Model tab, Y Axis list, sliders |
| `simulate` | Time course with `start`, `end`, `points`, `selections`, `values` (slider overrides, e.g. `k1` or `init([S1])`) and `reset`. `stochastic: true` runs Gillespie with `replicates` and `seed`; more than one replicate returns mean and mean ± sd columns. `csv` also writes the full result as CSV under the root. More than 2000 rows are downsampled to 2000 evenly spaced rows, and `note` says so. | Time Course, sliders, Export CSV |
| `export_file` | Write the loaded model under the root: `kind` `antimony`, `sbml` (with the diagram's Layout/Render), `sedml`, `omex` or `python` (script reproducing the time course; `startTime`, `endTime`, `numberOfPoints`, `selections`). Returns `written`. | File > Export / Download |
| `export_png` | Draw a PNG and return it in the reply as an MCP `image` block (one call: it runs the model itself). With `path`, also write it to a new file under the root (never over an existing one). `kind` `plot` (default): a line chart of given `x` and `series` (`xLabel`, `yLabel`, `title`), or without `series` a time course of the loaded model (`start`, `end`, `points`, `selections`, `values`). `kind` `pathway`: the reaction network diagram, laid out as the designer does. `kind` `interaction`: the signed interaction map (`values`, `point`, `orbit` as in `interaction_graph`). Returns the image, and `written` when `path` is given. | Export PNG, Pathway export |
| `steady_state`, `mca` | Steady state, eigenvalues, Jacobian, and scaled control coefficients and elasticities (the matrices the 3D steady-state view draws). | Steady State, 3D view |
| `interaction_graph` | Signed interaction map from the engine's reduced Jacobian (`jacobian` says which). `point`: `"steady_state"` (default), `"initial"` or `{"time": t}`; `values` as in `simulate`; `orbit` `{start, end, points}` also classifies each edge's sign along that time course. Returns `nodes`, `edges` `{source, target, value, scaled, sign, contributingReactions, signConstancy}` (self-loops have source = target) and `loops` `{species, sign, gainProduct}`. No symbolic expressions. | Analyze > Make Interaction Map |
| `parameter_scan` | Vary one id over `values`, or over `start`/`stop`/`steps` (`log` is optional). Runs in steady-state or time-course mode. It reports progress and can be cancelled; a cancelled scan returns the points done. A scan whose result would pass the 4 MB reply limit stops there and returns the points done with `truncated: true` and a note. | Parameter Scan, 3D view |
| `import_dataset` | Parse a CSV/TSV/JSON file under the root (or `text`). Adds suggested column mappings. | Calibration: load data |
| `validate_calibration_problem` | Errors and warnings for a calibration problem. | Calibration |
| `run_local_fit`, `run_multistart_fit`, `run_global_fit`, `run_hybrid_fit` | `calib.fit` with the matching default method. | Calibration: Fit |
| `get_fit_results` | Any fit from this session, by `fit_id` (default: the latest). | Calibration results |
| `propose_parameter_update` | New Antimony and a diff, with the given values or a fit's estimates. Writes a file only with `write: true`. | Apply fitted values |
| `bifurcation_setup`, `bifurcation_run` | Parameters (boundary species included) and species a run can use; equilibrium continuation in one parameter (`maxStep` sets the step size) with stability and fold/Hopf/branch points. | Bifurcation |
| `calib_fit`, `calib_import_petab`, `calib_parse_data`, `calib_script`, `calib_suggest_mapping`, `calib_suggest_parameters`, `calib_validate` | The calibration handlers by name. `calib_script` is the reproduction script. | Calibration |
| `val_tools`, `val_run_all`, `val_ratelaws_run`, `val_structure_run`, `val_modelmri_run` | Validation: list the tools, run all, or run one (rate laws, structure, ModelMRI). Each returns a report with a `verdict` and its checks. | Validation |
| `pathway_graph`, `pathway_edit`, `pathway_validate_edit`, `pathway_search_annotation`, `pathway_suggest_annotations` | The pathway diagram graph (species, reactions, layout), edit proposals (never applied), annotation search and suggestions. | Pathway |
| `export_antimony`, `export_sbml`, `export_sedml`, `export_omex`, `export_python`, `export_csv`, `export_metadata_parse` | The export handlers by name; they return the text (OMEX as base64) instead of writing a file. `export_csv` turns `columnNames` and `rows` into CSV. | Export |
| `model_info`, `core_ping` | Ids in the loaded model; liveness check. | |

The calibration problem format and every handler payload are the ones in `docs/CONTRACTS.md`.

## Safety

- There is no shell tool and no script tool. Handlers named `script.*` and `ai.*` are never exposed. Hwacha's own assistant is not needed by an outside AI.
- File reads and writes stay inside the root. Paths that resolve outside it are refused, including `..` and symlinks. The one exception is `save_project`, which writes the app's own project store (the OS data folder; `HWACHA_DATA` overrides it), only when called.
- Model edits come back as proposals. `propose_parameter_update` and `pathway_edit` never change the loaded model. A file is written only when the call asks for it (`write: true`, `path`, `csv`), and only under the root.
- Tool failures return `isError: true` with the engine's message. The server never returns a made-up value in place of a failure.

## Not available

- Plot PNG export. The app crops a screenshot of its window; with no window there is nothing to capture. `simulate` with `csv`, or the returned rows, carry the same data.
- The open window. The server is its own process with its own session: it does not see unsaved edits in a running app, and the app does not see the server's model until it is saved with `save_project` and opened there.
- The Scripts tab and the assistant (`script.*`, `ai.*`), by design.

## Protocol notes

- `initialize` answers with `2025-06-18`. If the client asks for `2025-03-26` or `2024-11-05`, it answers with that version.
- The supported methods are `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call` and `notifications/cancelled`.
- Each `tools/call` runs on its own thread, so `ping` and cancellation still work during a long fit or scan. Engine access to the shared model is serialized.
- When the client sends `_meta.progressToken`, long tools send `notifications/progress`. These are fits, scans, validation and bifurcation. The handler's progress object is in `message` as JSON.
- Results come back as JSON text content. With protocol `2025-06-18`, object results also come back as `structuredContent`.
- A result over 4 MB is returned as an error that asks for less data. Clients drop a server that writes a very long line.
- On Windows, the binary is a GUI-subsystem program. Stdio works when the client starts it with pipes, which is what MCP clients do.

Test: `cargo test --manifest-path app/Cargo.toml --test mcp`.
