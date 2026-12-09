# App bridge: the AI drives the open Hwacha window

Approved by Gio 2026-12-08 ("then do option A").

## Intent

Through MCP, an AI can do anything a user can do in Hwacha: open every tab and view, click, add, remove, export, and see any
view as a PNG from the real app render. The user watches it happen in their window. This restores the old Python
`server/mcp_server.py` "app bridge" (39 `app_*` tools, docs/CONTRACTS.md "App bridge" at commit `2e270ce^`), which the Rust
port dropped, and extends it to today's features.

## Goals

- `hwacha mcp` keeps every headless tool and gains `app_*` tools that act in the running app, through the same code paths a
  click uses (pending `Action`s, project state, workspace methods), so results and projects appear in the window.
- `app_screenshot`: the real window, or one view (`plot`, `3d`, `pathway`, `bifurcation`, `steady`, any dock tab) cropped,
  returned as an MCP image block (same mechanism as `export_png`'s `_png`).
- `app_click`: press any button, tab, checkbox or menu item by its visible label (AccessKit/egui widget labels), with
  optional `index` when a label repeats. Covers anything without a dedicated tool.
- Dedicated tools (old catalogue, adapted): status, projects list/create/open/rename/delete/close, model get/set/undo,
  examples list/load, biomodels search/open, ui show (task, tab, sliders, theme), sim time course / steady / scan /
  stochastic, sliders set/reset/copy to model, history list/restore/delete, calibrate import/data/parameters/run/apply/export,
  validate run, pathway graph/edit/apply/discard, bifurcation run, analyze, annotate, 3D (series/trajectory, axes),
  graph options (line width, per-series colour/dash, log axes, grid), export (sbml, antimony, python, sedml, omex, csv,
  png, pdf). Delete actions require `confirm: true`.

## Non-goals / anti-goals

- No hidden off-screen app copy inside `hwacha mcp`.
- Scripts tab tools are dropped (the tab no longer exists).
- No change to engine ↔ UI coupling (Herbert's rule: engine in-process). The bridge is MCP process ↔ app only.
- Anti-goal: any local process able to drive the app without the key; any blocking of the UI thread on socket I/O.

## Constraints

- Pure Rust, std only for the transport (no new network crate). egui runs on the UI thread: socket I/O on a background
  thread; requests are queued and executed in `poll`, replies sent when the action finishes (runs may span frames).
- Transport: `127.0.0.1` TCP, newline-delimited JSON. On start the app binds port 0, writes `{port, key}` to
  `<data_dir>/bridge.json` (mode 0600 on Unix), removes it on exit. Every request carries `key`; a wrong key is refused.
- App closed (no file, or connection refused): `app_*` tools return "The Hwacha app is not open. Open Hwacha and try again.
  The headless tools work without it but do not show in the window."
- `--safe` (in-app assistant) must classify each new tool in `hwacha_ai::HWACHA_TOOLS` or `mcp::UNSAFE`. Destructive and
  window-driving tools go to UNSAFE.
- Timeouts per call (default 120 s); MCP `notifications/cancelled` → bridge cancel → `Action::Stop` for runs.

## Approaches

1. **Live window bridge (picked).** Matches the old MCP; user sees everything; needs the app open; one local link.
2. Hidden off-screen app inside `hwacha mcp` (kittest-style). No link, works with app closed, but the user does not see it
   and it is a second app instance. Rejected by Gio.
3. Headless tools only (status quo). Cannot click, screenshot or touch UI state. Not what was asked.

## Decided

- Option 1; old action names kept where the feature still exists (tool name `app_<action>` with `.` → `_`, camelCase →
  snake_case, `app.status` → `app_status`).
- Screenshot via egui `ViewportCommand::Screenshot` (`request_screenshot` already used for Copy PNG), cropped to the view rect.

## Left to the builder

- Module layout (suggest `app/src/bridge.rs` for transport + dispatcher, tool schemas in `app/src/mcp.rs`).
- Exact argument shapes for the new tools, following the old catalogue's style.
- How `app_click` finds widgets (AccessKit tree from `egui::Context` vs. labels recorded during the frame).
- Test: an egui_kittest harness app with the bridge started, a client that connects with the key and calls each tool;
  plus `tests/mcp.rs` coverage of the "app not open" error and the tool list.
