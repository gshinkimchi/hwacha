# Hwacha: the window and its tabs

What each part of the app does. For downloads and building see [README.md](../README.md) and [RUN.md](RUN.md).

## The window

- **Menu bar.** File (New Project, Import File, Open from BioModels, Examples, Download as Antimony or SBML, Close Project), View (the analyses of the toolbar, Sliders, Light Theme), Run (Simulate Time Course, Compute Steady State, Run Parameter Scan, Run Current Panel, Cancel Run), Export (Antimony, SBML, SED-ML, COMBINE archive, Python script) and Help (Antimony Reference, About).
- **Toolbar.** Under the menus: New, Open, Save, the analysis buttons Time Course, Steady, Stochastic, Scan, History, Bifurcation, Calibrate, Validate, Pathway, Analyze and Annotate, and Preferences (editor font size, simulate examples on load). The toolbar is the one place in the window to choose an analysis; the View menu mirrors it. In a narrow window the toolbar wraps to a second row.

Below the toolbar the window keeps Iridium's three columns, left to right, for every analysis: control panel, model, output.

- **Control panel (left).** The settings and run buttons of the analysis chosen on the toolbar: Time Course, Steady State, Stochastic, Parameter Scan, History, or a workspace (Bifurcation, Calibrate, Validate, Pathway, Analyze, Annotate).
- **Model (middle).** The **Model** tab with the Antimony editor and sliders. It stays in view whatever analysis is chosen. The assistant is the chat bar at the bottom.
- **Output (right).** Results: **Plotting**, **Text View**, **3D** and **Steady State**. While a workspace is the chosen analysis, one more tab shows its plot or report. A workspace keeps its state and any running job when another analysis is chosen. The 3D view draws a time course or scan as lines; drag to rotate, scroll to zoom. Choosing an analysis on the toolbar brings its output tab to the front. Clicking an output tab does not change the analysis. When the model text changes after a run, its result stays in view with a note that it is out of date and the button that updates it. Loading an example, or restoring a run of another model from History, removes the results of the old model.

Shortcuts (⌘ is Ctrl on Windows and Linux): ⌘↵ runs the current panel (also a workspace), ⌘. cancels its run, ⌘N new project, ⌘O import a file, ⌘S download as Antimony. In the editor, ⌘Z undoes and ⌘⇧Z or ⌘Y redoes.

## Projects

With no project open, **My Projects** lists your projects to open, rename or delete. A project is saved about once a second after a change. It keeps the model text, time course and scan settings, the plotted variables and X axis, the sliders and the run history. It also keeps the Calibrate tab (the data, the parameters and the last fit) and the Analyze settings. The Pathway, Validate, Bifurcation and Assistant tabs are not saved with it.

**Import File** reads Antimony or SBML. SBML is converted to Antimony; a Layout and Render drawing in it is kept for the Pathway tab. **Open from BioModels** searches BioModels by name, author or number and opens the model as a new project. It needs an internet connection.

## Simulating

- **Time Course.** Start, end and number of points. **Always reset initial conditions** starts each run from the model's values. The time axis shows the unit of time when the model declares one (`unit time_unit = 60 second` gives "time (min)"). The value axis has no unit.
- **Steady State.** Concentrations, eigenvalues, the Jacobian, scaled elasticities, and flux and concentration control coefficients. The 3D tab draws a control or Jacobian matrix as bars.
- **Parameter Scan.** One parameter over a range (linear or log) or a list of numbers, as time courses or steady states. Choosing a parameter sets the range from a tenth of its model value to ten times that value.
- **Sliders.** Add a slider for a parameter or initial value. Moving it re-runs the simulation. **Copy Slider Values to Model** writes the values into the model text. SBML, SED-ML, COMBINE archive and Python exports carry the moved sliders' values, as the runs do; Antimony is the editor text.
- **History.** Earlier runs. Choosing one restores its model text and result.

Results can be saved as CSV (**Export CSV**) and the plot as PNG (**Export PNG**) or vector PDF (**Export PDF**), or copied with **Copy PNG**.

## Pathway

PathwayDesigner runs in the Pathway output tab and shows the model as a diagram, with its own tools beside the canvas. Edits stay in the diagram until **Apply to model** in the control panel, which shows them as a diff to accept. **Reload diagram**, also in the control panel, redraws it from the model text.

## Calibrate

Four steps in the control panel. The output tab shows the cost while a fit runs, then the result.

1. **Data.** Import CSV, TSV or JSON files, paste a table, or import a PEtab problem. Map columns to model ids and set conditions per experiment. Spreadsheet files are not read; save them as CSV first.
2. **Parameters.** Choose which values to fit, with bounds and a linear or log scale. **Reset to suggested** restores the suggested bounds, which are a heuristic.
3. **Run.** A preset (Quick, Balanced, Thorough, Ultra) or a method and objective by hand. **Stop** keeps the best parameters found so far.
4. **Results.** The output tab shows fitted curves over the data, estimates with 95% intervals when available, cost, RMSE, AIC, AICc and BIC. In the control panel, **Apply to model** proposes the estimates as a diff, and **Export JSON**, **Export CSV** and **Export Python script** save the result.

Methods and their limits are in [CALIBRATION.md](CALIBRATION.md).

## Validate

The checks are listed in the control panel: press **Run all** or a check's **Run**. Checks that need data use the file you choose with **Choose data file**. The report opens in the output tab. Each report has a verdict (pass, fail, inconclusive or error), findings with evidence, and limitations. **Export JSON** saves every report.

| Check | What it looks at |
|---|---|
| ModelMRI | Patterns in residuals between model and data. |
| Check rate laws | Whether rate laws match known kinetic forms. |
| Structural checks | Dead species and reactions, unused parameters, negative values, stiffness. |

## Bifurcation

In the control panel, choose a parameter and a range, then **Run bifurcation**. The run starts at the model's steady state and follows equilibria both ways or one way. The diagram in the output tab marks stable and unstable branches and special points: folds, branch points, Hopf points and neutral saddles. **Switch at branch points** follows the crossing branch. **Export CSV** and **Export JSON** save the run. The contract is in [CONTRACTS.md](CONTRACTS.md).

## Assistant

Built only with the default `assistant` feature. Choose a provider: Claude Code, Codex, an Anthropic or OpenAI-compatible API key, or a local server on 127.0.0.1 (Atomic Chat, Ollama, LM Studio, llama-server or vLLM on its usual port). If the local server asks for an API key, as Atomic Chat does, enter the key under the provider. Hwacha asks before the first message to each provider in a session. A message sends the conversation and, if **Include current model** is ticked, the model text. Each provider can run Hwacha's tools, which can also open your saved projects; the results go to the provider. The chat shows which tool runs. A model without tool support still answers, and the reply says that the tools were off. API keys stay in memory.

A changed model comes back as a proposal with a diff and **Apply to model**. Nothing is applied by itself. **Max Effort** plans, checks and audits an answer in several provider calls.

The **Skill router** recommends skills for each message. Layla runs on your computer after a one-time download of about 840 MB. Jev is hosted and needs a key. The router is off by default.

## Outside AI tools

`hwacha mcp` serves the engine to an outside AI client over stdio. Its `app_*` tools work in the open Hwacha window. See [MCP.md](MCP.md).
