# App Bridge Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `hwacha mcp` gains `app_*` tools that drive the open Hwacha window (every user action, screenshots, clicks), as the old Python MCP's app bridge did.

**Architecture:** The app runs a localhost TCP listener on a background thread; requests are queued and executed on the UI thread in `poll` through the same `Action`s and state a click uses; replies go back when the work finishes. `hwacha mcp` reads `<bridge dir>/bridge.json` (`{port, key}`), connects per call, and forwards. Screenshots reuse `request_screenshot`; clicks inject pointer events through `eframe::App::raw_input_hook` at a widget rect found by label.

**Tech Stack:** Rust, std::net (no new crates), egui 0.37 / eframe, egui_kittest (tests), serde_json, base64 0.22 (already a dep).

**Spec:** `docs/superpowers/specs/2026-12-08-app-bridge-design.md`

## Global Constraints

- Pure Rust, std-only transport. No new crates outside Cargo.lock (getrandom 0.3 and base64 0.22 are already in it).
- Bind `127.0.0.1` port 0 only. Write `{"port": N, "key": "<32 hex chars from OS randomness>"}` to `<bridge dir>/bridge.json`, 0600 on Unix; delete on app exit.
- `<bridge dir>` = env `HWACHA_BRIDGE_DIR` if set, else `directories::ProjectDirs::from("", "", "Hwacha").data_dir()`.
- Wire: one JSON object per line. Request `{"key","id","action","args"}`; reply `{"id","ok":true,"result":{..}}` or `{"id","ok":false,"error":".."}`; optional `{"id","progress":{..}}`; cancel `{"key","cancel":<id>}`.
- Wrong key → reply `{"ok":false,"error":"Bad bridge key."}` and close. Never block the UI thread on I/O.
- App-not-open error text, verbatim: `The Hwacha app is not open. Open Hwacha and try again. The headless tools work without it but do not show in the window.`
- Tool names: `app_<action>` with `.` → `_`, camelCase → snake_case; `app.status` → `app_status`. Descriptions end with ` Runs in the open Hwacha window; the user sees it happen.`
- Every `app_*` tool goes in `mcp::UNSAFE` (hidden from `--safe`). Deletes require `confirm: true`.
- Default call timeout 120 s (`timeoutSec` arg). MCP cancel → bridge cancel → `Action::Stop` for runs.
- Image results use the existing `_png` key (base64) so `mcp.rs` emits an MCP image block.
- Commits as `gshinkim <333659602+gshinkim@users.noreply.github.com>`, no co-author trailers.

## Review Focus

- App quits mid-call: client gets "connection closed" error, not a hang (Task 1 test `client_errors_when_server_drops`).
- Stale `bridge.json` from a crashed app (port refused): treated as app not open (Task 1 test `stale_file_is_not_open`).
- Two MCP clients at once: both served, replies routed by connection (Task 1 test `two_clients`).
- Action arrives while a run is in progress: it queues behind the run, never panics on `self.project == None` (Task 2 test `sim_while_running_and_no_project`).
- `app_click` label not found / ambiguous: error lists the closest labels found (Task 3 test `click_unknown_label`).

---

### Task 1: Transport (`app/src/bridge.rs`)

**Files:**
- Create: `app/src/bridge.rs` (pub mod in `app/src/lib.rs`)
- Test: in-file `#[cfg(test)] mod tests`

**Interfaces:**
- Produces:
  - `pub fn bridge_dir() -> PathBuf`
  - `pub struct Server` with `pub fn start(dir: &Path) -> io::Result<Server>`, `pub fn try_next(&self) -> Option<Call>`, `Drop` removes `bridge.json`.
  - `pub struct Call { pub id: u64, pub action: String, pub args: serde_json::Value }` with `pub fn reply(self, r: Result<Value, String>)`, `pub fn progress(&self, v: Value)`, `pub fn cancelled(&self) -> bool`.
  - `pub fn call(dir: &Path, action: &str, args: &Value, timeout: Duration, on_progress: &mut dyn FnMut(Value), cancel: &AtomicBool) -> Result<Value, String>`
  - `pub const NOT_OPEN: &str` (the verbatim text above).

- [ ] **Step 1: Failing tests** `roundtrip` (server thread answers `{"echo": args}`; `call` returns it), `bad_key_refused` (hand-written line with wrong key → error "Bad bridge key."), `stale_file_is_not_open` (write bridge.json with a closed port → `Err(NOT_OPEN)`), `missing_file_is_not_open`, `client_errors_when_server_drops` (server drops `Call` unreplied → `Err` containing "closed"), `two_clients`, `cancel_reaches_call` (client sets cancel flag → `Call::cancelled()` true within 1 s).
- [ ] **Step 2:** `cargo test --release --lib bridge` → FAIL (module missing).
- [ ] **Step 3:** Implement: acceptor thread + one reader thread per connection, an `mpsc` channel of `Call` to the UI side; each `Call` holds the connection's writer (`Arc<Mutex<TcpStream>>`) and an `Arc<AtomicBool>` cancel flag. Key: 16 bytes from `getrandom` 0.3 (already in Cargo.lock; add `getrandom = "0.3"` to app/Cargo.toml), hex-encoded. File perms via `std::os::unix::fs::PermissionsExt`.
- [ ] **Step 4:** Tests PASS.
- [ ] **Step 5:** Commit `Bridge transport: localhost listener, key file, client`.

### Task 2: App dispatcher and core actions

**Files:**
- Create: `app/src/bridge_actions.rs` (dispatcher: `fn handle(app: &mut State, layout: &mut DockLayout<Tab>, ctx, call: Call)`)
- Modify: `app/src/app.rs` (`State` gets `bridge: Option<Server>`, `waiting: Vec<(Call, Wait)>`; start server in `HwachaApp::new` when `bridge_dir` is writable and not in tests unless `HWACHA_BRIDGE_DIR` set; drain in `poll`)
- Test: `app/tests/bridge.rs`

**Interfaces:**
- Consumes: Task 1 `Server`, `Call`, `call`.
- Produces: `enum Wait { Run, Load }` — a call that replies after the current run / model load finishes. Action names and result shapes below are final (Task 5 builds schemas from them).

Actions (args → result):
`app.status {}` → `{project:{id,name}|null, task, tabs:[active tab names], theme, running:bool, model_status}`;
`projects.list` → `{projects:[{id,name,updated}]}`; `projects.create {name?, antimony?, sbml?, example?, biomodelsId?, simulate?:true}` → `{id,name}`; `projects.open {id?|name?}`; `projects.rename {name}`; `projects.delete {id, confirm:true}` → `{deleted}`; `projects.close` → `{closed:{id,name}}`;
`model.get` → `{antimony}`; `model.set {antimony}` → `{ok, errors?}` (Wait::Load); `model.undo {redo?}`;
`examples.list` / `examples.load {name}`; `biomodels.search {query}` / `biomodels.open {id}`;
`ui.show {task?: "TimeCourse"|"Steady"|"Stochastic"|"Scan"|"History", tab?: any Tab display name, sliders?:bool, theme?: "light"|"dark"}` → app.status;
`sim.timeCourse {start?,end?,points?,selections?}` / `sim.steadyState {}` / `sim.scan {parameter,min,max,count,log?,steady?}` / `sim.stochastic {start?,end?,points?,repeats?,seed?}` → `{columns, rows (≤2000, downsampled flag), plotted:true}` (Wait::Run);
`sliders.set {values:{id:number}}` / `sliders.reset {ids?}` / `sliders.copyToModel {}`;
`history.list` → `{runs:[{index,kind,time}]}` / `history.restore {index, run?:bool}` / `history.delete {index, confirm:true}`;
`export {kind:"sbml"|"antimony"|"python"|"sedml"|"omex"|"csv"|"png"|"pdf"}` → `{filename, text|base64}` (png → `_png`), no file dialog.

- [ ] **Step 1: Failing tests** in `tests/bridge.rs` using an egui_kittest harness with `HWACHA_BRIDGE_DIR` = temp dir and a client thread calling `hwacha::bridge::call`: `status_and_examples` (load "Lorenz Attractor", status shows project), `sim_time_course_plots` (columns contain `u`), `model_set_bad_text_reports_errors`, `sliders_set_reruns`, `history_restore`, `projects_create_rename_delete_requires_confirm`, `export_csv_and_antimony`, `sim_while_running_and_no_project` (close project then `sim.timeCourse` → error "No project is open.").
- [ ] **Step 2:** Run `cargo test --release --test bridge` → FAIL.
- [ ] **Step 3:** Implement each action by pushing the existing `Action` or mutating `Project` as the panels do; Wait calls are re-checked each `poll` and replied when `run.is_none()` / `status != Loading`.
- [ ] **Step 4:** PASS, plus full `cargo test --release` green.
- [ ] **Step 5:** Commit `Bridge: core app actions`.

### Task 3: Screenshot and click

**Files:**
- Modify: `app/src/bridge_actions.rs`, `app/src/app.rs` (`impl eframe::App for HwachaApp::raw_input_hook` appends queued events; record widget labels+rects)
- Test: `app/tests/bridge.rs`

**Interfaces:**
- Produces: `ui.screenshot {view?: "window"|"plot"|"3d"|<Tab display name>}` → `{_png, width, height}`; `ui.click {label, index?:0, kind?:"click"|"double"|"right"}` → `{clicked:label, rect}`; `ui.labels {}` → `{labels:[{label, rect}]}`.

- [ ] **Step 1: Failing tests** `screenshot_window_and_plot` (decoded PNG size > 100×100; plot crop smaller than window), `click_tab_by_label` (click "Steady" then status task == "Steady"), `click_unknown_label` (error contains up to 5 closest labels).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Labels from the AccessKit tree: call `ctx.enable_accesskit()` at startup; read the last frame's `platform_output.accesskit_update` nodes (label + bounds). Click = queue `PointerMoved`, `PointerButton{pressed:true}`, `PointerButton{pressed:false}` at rect center over the next frames; reply after two frames. Screenshot uses `request_screenshot`, crop by tab rect (record each dock tab's rect when drawn).
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `Bridge: screenshot, click, labels`.

### Task 4: Workspace actions

**Files:**
- Modify: `app/src/bridge_actions.rs`, workspace files as needed for small `pub(crate)` entry points (`app/src/workspaces/{calibration,validation,pathway,bifurcation,annotate}.rs`, `interaction.rs`, `plot3d.rs`, `panels.rs` graph options)
- Test: `app/tests/bridge.rs`

**Interfaces:** actions →
`calibrate.import {csv,name?}`, `calibrate.data {...as old catalogue}`, `calibrate.parameters {parameters?, reset?}`, `calibrate.run {preset?}` (Wait::Run), `calibrate.apply {run?}`, `calibrate.export {kind:"json"|"trajectories"|"script"}`;
`validate.run {tools?, csv?}` → `{reports}`;
`pathway.graph` / `pathway.edit {ops}` / `pathway.apply` / `pathway.discard`;
`bifurcation.run {parameter, min, max, ...as bifurcation_run}` (shown in Bifurcation tab);
`analyze.run {kind}` (the Analyze workspace's choices); `annotate.run {}` / `annotate.apply {ids?}`;
`plot3d.set {mode:"series"|"trajectory", axes?:[x,y,z]}`;
`graph.options {lineWidth?, series?:{name:{color?:"#rrggbb", dash?:"solid"|"dashed"|"dotted", width?}}, logX?, logY?, grid?, yRange?:[lo,hi]|null}`.

- [ ] **Step 1: Failing tests**, one per workspace: `calibrate_import_run_apply`, `validate_runs`, `pathway_edit_apply`, `bifurcation_runs`, `graph_options_apply` (project line_width == 3.0 after `{lineWidth:3}`), `plot3d_trajectory_axes`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implement through each workspace's existing button handlers (extract a `pub(crate) fn` where the handler is inline in UI code; no behaviour change).
- [ ] **Step 4:** PASS; full suite green.
- [ ] **Step 5:** Commit `Bridge: workspace actions`.

### Task 5: MCP tools and docs

**Files:**
- Modify: `app/src/mcp.rs` (register every action as `app_*`, add to `UNSAFE`; forward progress and cancel), `docs/MCP.md` (App bridge section with the action table), `app/tests/mcp.rs`
- Test: `app/tests/mcp.rs`

**Interfaces:**
- Consumes: Task 1 `call`, `NOT_OPEN`; action list from Tasks 2-4.

- [ ] **Step 1: Failing tests** `app_tools_listed` (every action has its `app_*` tool, none visible with `--safe`), `app_tools_say_not_open` (`HWACHA_BRIDGE_DIR` empty temp dir → isError, text == NOT_OPEN), `app_screenshot_is_image_block` (kittest app with bridge + spawned `hwacha mcp` → content has `type:"image"`).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implement: a table `(action, description, schema)` and one closure calling `bridge::call`. Tool descriptions per Global Constraints.
- [ ] **Step 4:** PASS; full `cargo test --release` green (snapshots run on Gio's Mac, not in Codex).
- [ ] **Step 5:** Commit `MCP: app_* tools drive the open window`.
