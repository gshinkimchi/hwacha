# Hwacha handler contracts

The app and `hwacha mcp` call the engine through named handlers. A handler is a Rust function
`fn(&Ctx, &Value) -> Result<Value, Error>` that takes a JSON payload and returns JSON. Each crate exports
`handlers()`, and `app/src/registry.rs` collects them. Names must be unique; the registry panics on a duplicate.
`engine/src/lib.rs` has a worked example.

- `Ctx` gives `source()` (the current Antimony text), `with_model(|rr| ..)` (the shared model, hold it briefly),
  `fresh_model()` (a private copy for long jobs), `progress(json)` (streams to the caller) and `cancelled()`.
  On cancel a handler stops and returns its partial result with `"cancelled": true`.
- Errors carry a kind and a message and print as `ValueError: ...`, `RuntimeError: ...` or `KeyError: ...`.
  An unknown handler name is a `KeyError`.
- To add a feature: a crate in `engine/features/<name>/`, one dependency line in `app/Cargo.toml`, one
  `handlers()` line in `app/src/registry.rs`. A tab for it goes in `app/src/workspaces/`. `hwacha mcp` lists the
  new handlers without further changes.

## Handlers

### Core (`engine/src/lib.rs`)
- `core.ping` {any} → {pong:true, echo}
- `model.info` {} → {floating, boundary, parameters, reactions} (id lists)

### Export (`export.*`, crate `engine/features/export`)
Time-course fields, all optional: `startTime` (0), `endTime` (20), `numberOfPoints` (200), `selections`.
- `export.antimony` {} → {antimony}
- `export.sbml` {} → {sbml}, with the current model's Layout and Render.
- `export.sedml` {time course fields} → {sedml}. Solver settings that differ from the defaults are written as KiSAO algorithm parameters.
- `export.omex` {time course fields} → {omex: base64 zip, files:["manifest.xml","model.xml","simulation.sedml"]}.
  `model.xml` carries the same drawing as `export.sbml`.
- `export.python` {time course fields} → {python}: a `tellurium_nitro` script that reproduces the time course.
  Hwacha does not run it.
- `export.csv` {columnNames, rows} → {csv}. `null` cells become `NaN`.
- `export.metadataParse` {text?} → the `@simulate`, `@scan`, `@plot`, `@meta`, `@output` and `@steadystate`
  comments of the model text (default: the current model).
- `pathway.suggestAnnotations` is registered here; `pathway.searchAnnotation` is in the pathway crate.

### Calibration (`calib.*`, crate `engine/features/calibration`)
Problem (sent by UI, also the JSON export format):
```json
{"experiments":[{"id":"exp1","conditions":{"init([S1])":5},"time":[0,1,2],
   "weighting":"uniform"|"mean"|"meansq"|"sd"|"estimate","multiplier":1,"kind":"time"|"dose","dose":"X",
   "observables":{"S1":{"expr":"S1","values":[..],"sd":[..]|null}}}],
 "parameters":[{"id":"k1","value":0.3,"lower":1e-3,"upper":10,"scale":"log10"|"lin","fit":true,"boundSource":"heuristic"|"user"}],
 "objective":"sse"|"wlsq"|"gauss_nll","method":"trf"|"lm"|"lbfgsb"|"nelder"|"de"|"multistart"|"hybrid"|"ultra"|"pso"|"shade",
 "options":{"starts":20,"sampler":"lhs"|"sobol"|"random","seed":0,"maxiter":null,"local":"trf","global":"de"|"pso"|"shade","tol":null,"population":null}}
```
- Options: `global` is hybrid's first stage (default `de`; FMX "Particle Swarm, polished with Levenberg-Marquardt" is
  `method:"hybrid", global:"pso", local:"lm"`). `tol` sets the local methods' ftol and xtol (trf, lm, nelder; null: the
  engine's 1e-8). `population` sets the members of de, pso, shade and hybrid's global stage (null: the method's default).
- Start: a parameter's `value` (null: the model's value) on its scale, clamped into [lower, upper]; on a log10 parameter a
  start ≤ 0 (log10 -inf or NaN) starts at the lower bound.
- Weighting (per experiment, default `mean`): each observable's sigma is its imported `sd` if given, else `mean` |y|,
  `meansq` sqrt(mean y²), `sd` the SD of y (over the observed values; a zero mean or SD gives 1), `uniform` 1, or
  `estimate` one fitted sigma (as `gauss_nll`); then divided by sqrt(`multiplier`, default 1). With `weighting` absent,
  the old top-level `objective` maps: `sse` → uniform (imported sd ignored, as before), `wlsq` → the imported sd (required), `gauss_nll` → estimate.
  A null entry in `sd` takes the weighting's sigma for that point (and counts as relative); an explicit sd ≤ 0 is an error, and so is a null sd under `estimate` or `wlsq`
  (`estimate` with sd on some points only: `<exp>/<obs>: Estimate noise needs every point's sd or none`).
  Relative sigmas (not imported, not estimated) are multiplied by the noise scale sqrt(weighted SSR / (N − k)) before the
  intervals, where the SSR and N count the relative measurements only and k is the number of fitted model parameters. The scale is 1 when N ≤ k.
- Kind (per experiment, default `time`): `dose` makes a dose-response experiment. `dose` names the boundary species or
  parameter it sweeps and `time` holds the dose values (finite, any order). Each row is one engine condition (the
  experiment's `conditions` plus `{dose: value}`) measured at steady state (time `inf`). A row without a steady state at
  the start values fails the fit with `<exp>: no steady state at <dose> = <value>`. Weighting applies unchanged.
  Experiment ids containing `__dose` or `__curve` are refused (`experiment id '<id>' contains '__dose' or '__curve', reserved
  for dose-response rows`): the engine names dose rows `<exp>__dose<i>` and curve points `<exp>__curve<i>`.
- Condition parameters (FMX level 3, an unknown condition): a `conditions` value may be a string naming a parameter in
  `parameters` (e.g. `{"init([S1])":"b_S1"}`). That parameter need not be in the model; it needs `fit: true` or a numeric
  `value`, and bounds like any parameter. A fitted one is estimated per condition (engine `Par`) and listed in the result like
  any other (estimate, se, ci95); a fixed one acts as its value. It is left out of `antimony`. A string naming no problem
  parameter is `<exp>: condition <key> = '<v>' is not a number or a problem parameter`; a problem parameter not in the model
  that no condition names stays `parameter '<id>' is not in the model`. `calib.script` refuses condition parameters.
- Species with only substance units: an observable's `[S]` is still the concentration (the engine's amount / compartment).
  A condition or dose on such a species is refused: `<exp>: <S> has only substance units; a condition or dose on it would
  set its amount, not its concentration`.
- `calib.parseData` {text, filename?, format?:"csv"|"tsv"|"json"} → {columns, rows, cells, errors, layout:"wide"|"long", timeColumn, notes[]}
  (`rows` hold numbers or null; a cell `v +/- e` or `v±e` reads as v; `cells` [[string]] are the raw body texts, row-major, aligned
  with `rows`; `errors` [{row, column, message:"not a number: '<text>'"}] list unreadable cells in columns that also hold numbers)
- `calib.suggestMapping` {columns} → {mappings:[{column, target|null, confidence:0..1, reason}]}
- `calib.suggestParameters` {} → {parameters:[...as above with boundSource]}
- `calib.validate` {problem} → {ok, errors[], warnings[]}
- `calib.fit` {problem} → progress {iter, best, evals, start?} → result:
  `{status:"converged"|"maxiter"|"failed"|"cancelled", message, parameters:[{id,estimate,initial,se|null,ci95:[lo,hi]|null,identifiable|null,atBound}],
    cost, rmse, aic, aicc?, bic, nEvals, nFailures, runtimeSec, conditionNumber, starts:[{cost,status}],
    trajectories:{expId:{time:[...], obsId:[...]}} (dose experiments: {dose:[200 doses over the data's range, log-spaced when the lowest dose > 0 and the range spans ≥ 100x, else linear], obsId:[steady states]}), residuals:{expId:{obsId:[...]}}, antimony:"<model with estimates>", modelValues:{id:value} (what that text sets: the estimates, and the fixed values that differ from the model),
    sigma?:{expId:{obsId:σ}} (estimated sigmas), noise?:"how sigma was obtained", derivatives?:"sensitivities",
    noiseScale?:number (the scale above), share?:{expId:percent} (each experiment's weighted SSR / total × 100, relative residuals divided by the noise scale first so every experiment is on the same footing), objective:"sse"|"wlsq"|"gauss_nll" (what the weights
    amount to: relative weights, only imported sds, or an estimated sigma); cost is the weighted SSR, or the nllh for gauss_nll,
    ssr (weighted SSR), chi2 (sum of squared sd-weighted residuals over the imported-sd measurements only, a true chi-square; null when no
    measurement has an imported sd), r2, byObservable:{expId:{obsId:{r2,rmse}}}
    (r2 and rmse on raw residuals; overall r2 pools every measurement), ssr_aic (N ln(SSR/N) + 2K, K = fitted parameters + 1,
    N = measurements; null when SSR = 0 or for gauss_nll, where the weighted SSR is N at the sigma estimates: use aic, aicc,
    bic there), ssr_aicc (ssr_aic + 2K(K+1)/(N-K-1); null when N ≤ K+1, SSR = 0 or for gauss_nll),
    iterations (of the run that returned the estimate; global: generations, hybrid: generations + local iterations), converged:bool,
    cov, corr (row-major over the fitted ids, on the fit scales (log10 for log parameters), from the engine's fisher with the
    relative sigmas rescaled; null when the Jacobian or fisher fails; entries null in the row and column of a parameter fisher finds
    not identifiable), se (model units: sd, or value ln(10) sd_log10 for log10; null where not identifiable), identifiable (false where
    J^T J is numerically singular along the parameter, from fisher; null without fisher)}`
  (the optional fields come from engine methods; `aicc` comes from every method and is null when n ≤ k+1)
- `calib.profile` {problem, estimate:{id:value}, params?:[id] (default every fitted parameter), level?:0.95} → progress
  {done, total, param, threshold, fOpt, partial?} → result `{status:"done"|"cancelled", threshold, fOpt, params:[{id, points:[[value, objective]],
  lower|null, upper|null, endLower, endUpper, identifiable}], better?:{objective, estimate:{id:value}}}`. Engine profile likelihood
  (`fit::profile`) from the estimate, one call per parameter; each finished parameter arrives as progress `partial` (its `params`
  entry). Relative sigmas are rescaled by the noise scale at the estimate, imported sds kept, estimated sigmas re-fitted with
  the others. objective and fOpt are the engine's nllh; threshold = chi2_1(level)/2 (1.92 at 0.95). Values in model units.
  end*: "threshold" (closed), "bound", "maxPoints", "failed" (open sides; identifiable only when both are "threshold").
  better: a profile point below fOpt (the estimate was not the optimum). Cancelled: the parameters finished so far.
- `calib.bootstrap` {problem, estimate:{id:value}, n?:200, kind?:"nonparametric"|"parametric", seed?:0, level?:0.95} → progress
  {done, total} → result `{status:"done"|"cancelled", params:[{id, lower, upper, median, values:[...]}], nFailed}`. Engine
  bootstrap (`fit::bootstrap`, same sigma rescaling as calib.profile), each replicate a local fit warm-started at the estimate.
  values: the estimates of the replicates that ended at a minimum (model units); lower / upper / median their percentiles
  (null when none). nFailed: replicates that failed or ran out of evaluations. Cancelled: the replicates finished so far.
- `calib.importPetab` {path} → {problem, antimony, notes[]} (PEtab YAML via the engine's PEtab reader; refused with reasons where Hwacha's problem cannot hold it)
- `calib.script` {problem} → {python:"..."} (standalone `tellurium_nitro` + scipy reproduction for the user to run; not for pso/shade;
  refused with `the Python script cannot express relative weighting` unless every experiment's weighting is what `objective` means to the script and its multiplier is 1;
  refused with `the Python script cannot express dose-response data` when any experiment has `kind:"dose"`)

### Validation (`val.*`, crate `engine/features/validation`)
Each check is a module with a `TOOL {id, name, question, inputs:["model"|"data"], status:"prototype"|"proposed"|"port", help:["one line per check"]}`
and a handler `val.<id>.run`. Registered: `modelmri`, `ratelaws`, `structure`. What each check does: `docs/VALIDATION.md`.
Every `run` returns a Report:
```json
{"tool":"structure","verdict":"pass"|"fail"|"inconclusive"|"error","summary":"one sentence",
 "findings":[{"severity":"error"|"warning"|"info","message":"...","where":"reaction J1"|null,"evidence":{}}],
 "limitations":["..."],"runtimeSec":0.1}
```
`val.tools` {} → {tools:[TOOL...]}. `val.runAll` {tools?:[ids], data?} → {reports:[Report]}.

### Pathway (`pathway.*`, crate `engine/features/pathway`)
- `pathway.graph` {} → {nodes:[{id,kind:"species"|"boundary"|"reaction",label,compartment,annotations:[{qualifier,uri}],x,y}], edges:[{source,target,role:"reactant"|"product"|"modifier",stoich}]}
- SBML import stores the original Layout and Render as a base64 `/* @sbml-layout … */` comment in the Antimony.
  `/* @layout … */` comments override node centres.
- `pathway.edit` {ops:[{op:"addSpecies"|"removeSpecies"|"renameSpecies"|"addReaction"|"removeReaction"|"setRateLaw"|"setValue"|"annotate"|"unannotate"|"setLayout", ...}]} → {antimony, diff, validation:Report}.
  It never changes the model. The caller shows the diff and the user applies it.
- `pathway.validateEdit` {antimony} → Report
- `pathway.searchAnnotation` {query, db?:"chebi"|"uniprot"|"go"} → {results:[{uri,label,db}], offline:bool}

### AI (`ai.*`, crate `engine/features/ai`, only with the `assistant` feature)
- `ai.providers` {apiKey?, scanLocal?:true} → {providers:[{id:"claude-code"|"codex"|"anthropic-key"|"openai-key"|"local",name,available,path?,detail}], default}
  The default is the first available: Claude Code CLI, Codex CLI, an API key provider, a local server.
- `ai.skills` {} → {skills:[{name,description}], agent, layla:{ready,home,missing}}
- `ai.layla_install` {} → progress {done,total} → {layla, cancelled?}. Downloads about 840 MB. Called only when the
  user asks.
- `ai.router_test` {router:{provider:"layla"|"jev",key?}} → {ok,provider,ms?,p?,error?}. Fixed request, 10 s limit.
- `ai.chat` {provider, messages:[{role,content}], context:{antimony?,selection?,calibration?,validation?,pathway?}, apiKey?, model?, baseUrl?, conversationId?, session?, allowEdits?, router?:{enabled,provider,key?,auto}, maxEffort?, loadedSkills?}
  → progress {router}, {phase}, {tool}, {delta} → {text, proposals:[{kind:"antimony",content,source?}], provider, skills, session?, cancelled?}

Claude Code and Codex run in a temporary directory with `model.ant`, `CONTEXT.md` and the skills, and are killed on
cancel. HTTP providers get the model and context in the system prompt, and the
same Hwacha tools: Hwacha runs `hwacha mcp --safe` in a temporary directory, sends the tool list with the request,
runs the calls of the reply ({tool} gives each name) and sends the results back, for 40 rounds at most. `read_skill`
reads the Skill files. When a server or model refuses tools, the turn goes on without them and the reply says so. Max
Effort stages get no tools; the final answer does. API keys stay in the payload and the request
header and are never logged or written.

Router: off by default. Auto-load adds up to three skills at probability 0.85 or more; 0.5 or more gives a hint.
Layla runs in process with a 20 s limit. Jev (`https://api.typesafe.ai/v1/systemone`) has a 2 s limit and receives
the latest message (up to 2,000 characters), loaded skill names, recent message roles, whether a model is present,
the step number and skill descriptions. A failing router leaves the prompt unchanged.

AI output never applies itself. The app shows proposals with a diff and **Apply to model**.

### Bifurcation (`bifurcation.*`, crate `engine/features/bifurcation`, panel `app/src/workspaces/bifurcation.rs`)
Equilibrium continuation by bifurcata (https://github.com/sys-bio/bifurcata-rs, the copy in the pinned engine repository) over a private RoadRunner. State = independent floating species (concentrations) and rate-rule targets; models with conserved moieties run on the reduced system, full values are rebuilt per point. A model's `[bifurcation]` comment block (bifurcata/websim) supplies defaults for parameter, range, ds, dsMax, maxSteps; request fields override it. Every other setting is bifurcata's default.
- `bifurcation.setup` `{}` → `{parameters:[{id, value}] (global parameters then boundary species; rule-set ones left out), species:[floating ids], block:{parameter|null, range:[min,max]|null}}` for the setup form.
- `bifurcation.run` `{parameter, min, max, direction?:"both"|"+"|"-" (both), maxPoints?:int (1000), switch?:bool (false), maxStep?:number (0.1)}`. Starts at the model's steady state at its own value of `parameter`, which must lie in [min, max].
- progress, one frame per accepted point: `{branch, parentId, points:[Point], special:[Special]}` (only what is new since the last frame of that branch).
- result `{parameter, species:[names], start, range:[min,max], branches:[{id, parentId, originId, stop, stopDetail, points:[Point]}], special:[Special], switchFailures:[text], message, cancelled, bifurcata:<bifurcata/1 document>}`.
  - Point `{p, u:[value per species, in species order], unstable:int, stable:bool, eig:[[re,im]]}` (eigenvalues of the reduced Jacobian).
  - Special `{id, branch, kind:"fold"|"branchPoint"|"hopf"|"neutralSaddle", label:"LP"|"BP"|"H"|"NS0", p, u, eig, stable:bool, classification:"supercritical"|"subcritical"|"degenerate"|"unknown", detail}`; Hopf adds `omega, l1` (Kuznetsov), `l1MatCont` (= l1·ω), null when unavailable; fold adds `a`, `cuspSuspected`.
  - `stop`: bifurcata's termination names (`parameterBound`, `maxPoints`, `stepTooSmall`, `correctorFailed`, `stateBound`, `closedCurve`, `userAborted`). `switch:true` continues the crossing branch both ways at each BP (one level, as bifurcata), children carry `parentId`/`originId`.
  - Cancel: the branch being followed ends `userAborted`, nothing further starts, the partial result returns with `cancelled:true`.
- Errors (ValueError): unknown parameter; parameter set by an assignment rule or a rate rule; no floating species; start value outside the range; empty range; no steady state at the start; singular start (a conservation the reactions do not show, or the corrector cannot start).
