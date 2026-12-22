# Hwacha MCP server

`hwacha mcp` turns the Hwacha binary into a Model Context Protocol server. An AI client you already use (Claude Code, Codex, any MCP client) can then load a model, simulate, scan, compute steady state and MCA, run bifurcation, validation, calibration and exports through Hwacha's own Rust engine.

- It speaks JSON-RPC 2.0 over stdio, one JSON message per line. The app bridge connects to the open window on localhost.
- It calls the same feature registry as the app (`app/src/registry.rs`) in process, so results match the GUI.
- It opens no window and needs no Python.
- The code is in `app/src/mcp.rs` (protocol and calls), `app/src/mcp/tools.rs` (the tool table) and `app/src/mcp/app_bridge.rs` (the `app_*` tools), and the test is in `app/tests/mcp.rs`.

```sh
hwacha mcp [--root DIR] [--safe]
```

`DIR` is the project folder that the server may read and write. The default is the current directory, which is where an MCP client starts the server. Logs go to stderr. stdout carries only protocol messages.

The in-app assistant runs the server with `--safe`. This mode permits only new file writes and excludes `save_project`, `calib_import_petab` and every `app_*` tool.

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

The headless tools below use the server’s own session. Feature tools come from `registry::build()`.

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

Use `export_png` with `kind: "bifurcation"` to run continuation and draw the Bifurcation diagram with solid stable branches, dashed unstable branches and labelled special points. It accepts `parameter`, `min`, `max`, `direction`, `maxPoints`, `switch` and `maxStep` as in `bifurcation_run`, plus an optional `title` and `y` (defaults to the first state variable). The text reply includes `parameter`, `y`, the `special` points with their label, kind, coordinates and `stable` flag, and the branch IDs and stop reasons.

The calibration problem format and every handler payload are the ones in `docs/CONTRACTS.md`.

## App bridge

Open Hwacha and call `app_status` to see the active project, task, visible dock tabs, theme and model status. App actions use the running window’s project and settings. The user can see model edits, runs and view changes as they happen.

Hwacha listens on an OS-assigned port on `127.0.0.1`. It stores the port and a random connection key in `bridge.json` under its OS data directory, with Unix permissions `0600`. Set `HWACHA_BRIDGE_DIR` in both processes to use a different discovery directory. Hwacha removes its discovery file when it exits normally. Every call authenticates with the key.

When the window is closed, app tools report “The Hwacha app is not open. Open Hwacha and try again. The headless tools work without it but do not show in the window.” App calls accept `timeoutSec` from 1 to 3,600 seconds and default to 120 seconds. MCP cancellation reaches the active run through the bridge.

| Tool | Arguments and result |
|---|---|
| `app_status` | Return the active project or null, task, visible tabs, theme, run state and model status. |
| `app_projects_list`, `app_projects_create`, `app_projects_open` | List saved projects, create and open one, or open by `id` or `name`. Create accepts `name`, one of `antimony`, `sbml`, `example` or `biomodelsId`, and `simulate`. |
| `app_projects_rename`, `app_projects_delete`, `app_projects_close` | Rename the active project, delete a project by `id` with `confirm: true`, or save and close the active project. |
| `app_model_get`, `app_model_set`, `app_model_undo` | Read or replace the editor’s `antimony`. Undo or redo by setting `redo`. Edits report whether the model compiles. |
| `app_examples_list`, `app_examples_load` | List example names or load one by `name`. |
| `app_biomodels_search`, `app_biomodels_open` | Search by `query` or download a model by `id` and open it as a project. |
| `app_ui_show` | Select `task`, a named dock `tab`, show or hide `sliders`, or set the `theme` to `light` or `dark`. Returns status. |
| `app_ui_labels`, `app_click` | List visible clickable controls and their rectangles, or click by `label`. For repeated labels, use a zero-based `index` in the order listed. `kind` can be `click`, `double` or `right`. `app_ui_click` accepts the same arguments. |
| `app_screenshot` | Capture the real window as an MCP PNG image block. Set `view` to `window`, `plot` or a dock tab label such as `3D`, `Pathway`, `Bifurcation` or `Steady State`. `app_ui_screenshot` accepts the same arguments. |
| `app_sim_time_course`, `app_sim_stochastic` | Run and plot with optional `start`, `end` and `points`. Time course also accepts `selections`, and stochastic accepts `repeats` and `seed`. Returns columns, up to 2,000 rows and a downsampled flag. |
| `app_sim_steady_state`, `app_sim_scan` | Display the steady-state report with a concentration table and matching `rowNames`, or scan `parameter` from `min` to `max` across `count` values. Scan also accepts `log` and `steady`. |
| `app_sliders_set`, `app_sliders_reset`, `app_sliders_copy_to_model` | Set a `values` map or reset `ids` and rerun. Copy writes the changed slider values into the model text. |
| `app_history_list`, `app_history_restore`, `app_history_delete` | List runs, restore a run by `index` with optional `run`, or delete it by `index` with `confirm: true`. |
| `app_calibrate_import`, `app_calibrate_data` | Import `csv` with optional `name`, or list and edit experiments by `id`. Edit mapping, conditions, excluded rows and missing values. Removing an experiment requires `confirm: true`. |
| `app_calibrate_parameters`, `app_calibrate_run` | Edit the fitted parameters or reset to suggested values. Run with optional `preset`, `method` and `objective`. |
| `app_calibrate_apply`, `app_calibrate_export` | Apply the latest fit to the editor or export it as `json`, `trajectories` or a Python `script`. |
| `app_validate_run` | Run validation and return its reports. Accepts optional validation `tools` and measurement `csv`. |
| `app_pathway_graph`, `app_pathway_edit`, `app_pathway_apply`, `app_pathway_discard` | Read the graph, stage `ops` with a diff and validation, apply the edit or discard it. Species and reaction removals require `confirm: true`. |
| `app_bifurcation_run` | Run continuation with `parameter`, `min`, `max` and optional `direction`, `switch`, `maxPoints` and `maxStep`. |
| `app_analyze_run` | Run the Analyze workspace with `kind` set to `map` or `frequencyResponse`. |
| `app_annotate_run`, `app_annotate_apply` | List suggested annotations or apply the first identity suggestion to the specified `ids` or to all eligible elements. |
| `app_plot3d_set`, `app_graph_options` | Select `series` or `trajectory` and optional `axes`. Set `lineWidth`, styles by `series` name, `logX`, `logY`, `grid` and `yRange`. A null `yRange` restores autoscaling. |
| `app_export` | Export `sbml`, `antimony`, `python`, `sedml`, `omex`, `csv`, `png` or `pdf`. Returns a filename and text, base64 or an MCP image block. |

## Safety

- `--safe` hides the app bridge. Normal app tools can make changes in the open project, including to the editor and saved project list.
- Headless tools resolve file arguments under `--root`, including symlinks. `save_project` writes to the app’s own project store, which `HWACHA_DATA` can override. The window uses the same variable.
- The headless `propose_parameter_update` and `pathway_edit` tools return proposals. Headless file exports write when the call specifies an output using `write`, `path` or `csv`.
- Tool failures return `isError: true` with the error message. Shell, Scripts tab and assistant handlers are outside this interface.

## Protocol notes

- `initialize` answers with `2025-06-18`. If the client asks for `2025-03-26` or `2024-11-05`, it answers with that version.
- The supported methods are `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call` and `notifications/cancelled`.
- Each `tools/call` runs on its own thread, so `ping` and cancellation still work during a long fit or scan. Engine access to the shared model is serialized.
- When the client sends `_meta.progressToken`, long tools send `notifications/progress`. These are fits, scans, validation and bifurcation. The handler's progress object is in `message` as JSON.
- Results come back as JSON text content. With protocol `2025-06-18`, object results also come back as `structuredContent`.
- A result over 4 MB is returned as an error that asks for less data. Clients drop a server that writes a very long line.
- On Windows, the binary is a GUI-subsystem program. Stdio works when the client starts it with pipes, which is what MCP clients do.

Run `cargo test --release --test mcp --test bridge` from `app/` to exercise both interfaces.
