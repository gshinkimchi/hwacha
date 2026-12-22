# Calibration engine (`engine/features/calibration`, crate `hwacha-calibration`)

Handlers: `calib.validate`, `calib.suggestParameters`, `calib.fit`, `calib.script`, `calib.importPetab`. Problem and
result shapes are in `docs/CONTRACTS.md`. `calib.parseData` and `calib.suggestMapping` are in `src/data.rs`.
Check: `cargo test -p hwacha-calibration --release`.

## Engine fitting core
Every method runs on `roadrunner_nitro::fit`, in `src/nitro.rs`. That core gives exact forward sensitivities, its
own trf, Levenberg-Marquardt, Nelder-Mead, L-BFGS-B, DE, PSO and SHADE, a Latin hypercube, Fisher intervals,
information criteria, a residual table and simulated measurements. `src/opt.rs` holds only Hwacha's Sobol and
random samplers. `dual_annealing` was removed (the engine has none); validation refuses it.

The mapping (`nitro::map`):
- The Antimony model is converted to SBML.
- Each experiment becomes a condition. `init([S1])` and `S1` set the initial value; a parameter id sets the value.
- Each (experiment, observable) becomes an engine observable. The formula is printed in engine syntax: `**` is
  `^`, and `log` is `ln`. The noise is `1` for `sse` and the given sd for `wlsq` and `gauss_nll`. For `gauss_nll`
  without sd, the noise is an estimated parameter (log10, bounds [1e-8, 10] × the largest |value|, start = the
  residual RMS at the start values).
- Fitted parameters are table rows with their bounds and scale. Fixed parameters are rows with their value.

Species that have only substance units are fitted with `[S]` read as amount / compartment; a condition or dose
on such a species is refused (it would set the amount). Not expressible, so refused with the reason: delays, algebraic rules, events with a delay or assigning
parameters or compartments, and estimated compartment sizes that hold species. These problems cannot be fitted.

Simulation accuracy: the engine integrates at rtol 1e-8 and atol 1e-12, where RoadRunner's default is rtol 1e-6.
Fits therefore reproduce data made at the default accuracy only to about 1e-6 relative.

Progress and cancel: the local and multistart loops call the engine's `trf`, `lbfgsb` and `global::minimize`
directly. Their `cancel` hooks send the progress frames and read the cancel flag, every iteration or generation.
`fit::fit` reports progress only when a whole start ends. Once its callback fires per evaluation (engine PR #5),
these loops can become one `fit::fit` call.

## Simulation
- Each fit uses `ctx.fresh_model()`, so the editor's model stays responsive.
- For each experiment and each evaluation, the engine runs `resetAll()`, then applies the conditions
  (`setValue`, e.g. `init([S1])` or a parameter id), then the fixed parameters, then the fitted parameters.
  It then calls `simulate(times=...)` at the experiment's exact data times. No interpolation is used.
  If the first time point is after 0, the engine prepends t = 0 and drops it from the output.
- Observables are arithmetic expressions over model ids. They are parsed with `ast` against a whitelist:
  numbers, `+ - * / **`, unary minus, and `exp log ln log10 sqrt abs sin cos tanh min max pow`.
  A species name means its concentration (`S1` and `[S1]` are the same). Any other syntax is rejected.
- Missing data values (`null`) are masked out.
- Engine methods: a point whose simulation fails, or whose observable or likelihood is undefined, is rejected by the
  optimizer and counted in `nFailures`. Hwacha's own methods instead give every point of that experiment residual
  `1e5`. Either way the message reports the count.

## Parameters
- `scale: "log10"` means the optimizer works in log10 space. Bounds must then be > 0.
- Parameters with `fit: false` are held at `value`.
- A start value outside the bounds is clipped to them, with a validation warning.
- `calib.suggestParameters` lists the global parameters that have no rule. A positive value v gets the box
  [v/100, v*100] on log10 scale. Zero or negative values are set to `fit: false` on a linear box.
  All suggested bounds are labeled `boundSource: "heuristic"`.

## Objectives
| objective | cost | assumption |
|---|---|---|
| `sse` | Σ r² | equal, unknown Gaussian noise on every point |
| `wlsq` | Σ (r/sd)² | independent Gaussian noise with the known per-point sd (sd required) |
| `gauss_nll` | −log L | Gaussian noise. With known sd the likelihood is exact. Without sd, the engine methods estimate one sigma per experiment and observable jointly with the parameters (reported in `sigma`). Hwacha's own methods profile it at its MLE. At the optimum the two give the same value. |

`gauss_nll` without sd is not a sum of squares, so it cannot be used with `trf` or `lm`. Validation rejects
that combination, and multistart/hybrid then use `lbfgsb` for their local step.

## Methods
| method | runs on | notes |
|---|---|---|
| `trf` | engine `fit::trf::trf` | trust-region reflective least squares, bounded, exact Jacobian |
| `lbfgsb` | engine `fit::lbfgsb::lbfgsb` | exact gradient; scipy's stopping rules (ftol 2.2e-9, pgtol 1e-5), as before |
| `de` | engine `fit::global::minimize(De)` | DE/rand/1/bin, F 0.5, CR 0.9 (the old one was scipy's best/1/bin) |
| `pso` | engine `minimize(Pso)` | SPSO-2011 |
| `shade` | engine `minimize(Shade)` | SHADE |
| `multistart` | engine local method per start | start 0 is the user's values. The rest come from the engine's Latin hypercube (`sampler: "lhs"`) or Hwacha's Sobol / random samplers. `local` may be trf, lbfgsb, lm or nelder. |
| `hybrid` | engine DE, then the engine local method (trf, lbfgsb or lm) | |
| `ultra` | engine DE + k Sobol starts and the top 5 refined with the engine local method (trf, lbfgsb or lm) | |
| `lm` | engine `fit::lm::lm` | Levenberg-Marquardt with bounds, exact Jacobian |
| `nelder` | engine `fit::nm::nelder_mead` | adaptive Nelder-Mead with bounds and restarts |

`options.maxiter` is the evaluation budget for trf, lm and nelder and the iteration limit for L-BFGS-B. For the global
methods it is the generation limit (the evaluation budget is the population times maxiter).

The engine never claims to have found the global optimum. Global methods and multistart say
"global optimality not guaranteed".

## Uncertainty and statistics
- **Jacobian.** Engine methods: the exact sensitivity Jacobian of the residuals divided by sigma, in scaled
  (log10 or linear) space. Intervals come from `fit::fisher` (z = 1.95996). For `sse` they are scaled by the
  pooled sigma √(SSE/(n−p)). For `gauss_nll` without sd, sigma is held at its estimate.
- **Covariance.** Cov = (JᵀJ)⁻¹. `conditionNumber` = cond(JᵀJ).
- **When CIs are reported.** `ci95` is θ ± 1.96·se, transformed back to the original scale, so it is
  asymmetric on log10 scale. It is reported only when all of these hold:
  - cond < 1e8;
  - n > p;
  - no simulation failed during the differencing.
- **When CIs are null.** Otherwise `ci95` is `null` and the message says why. For example, two parameters
  that appear only as a product give cond ≈ 1e16 and null CIs.
- **Validity.** These are local, linearized (Wald) intervals. They do not replace profile likelihood.
- **atBound.** True when the estimate is within 0.1% of the box width from a bound.
- **rmse.** Computed on the raw, unweighted residuals.
- **AIC, AICc and BIC.** Computed with the engine's `information_criteria` from the Gaussian log-likelihood
  above. k counts the fitted parameters plus every sigma that was estimated (one pooled sigma for `sse`). AICc is
  `null` when n ≤ k + 1.
- **Trajectories.** Each experiment is simulated on 201 points from 0 to its last time, merged with the data
  times. Engine methods use `simulate_measurements` on these points. Residuals (sim − data) are reported at the data times, with `null` where a value is missing.
- **Fitted model.** `antimony` is the editor text with the top-level `id = value` statements of the fitted
  parameters replaced, and of the fixed parameters whose value is not the model's, so the text gives the fit again. Comments, `/* */` blocks and `:=` rules are left unchanged. Ids with no such statement
  are added before the final `end`, or at the end of a flat model.

## Progress and cancel
- Progress `{iter, best, evals, start?}` is sent at most every 0.2 s. `iter` is the count of objective
  evaluations.
- `ctx.cancelled` is checked on every evaluation by Hwacha's own methods. The engine methods check it on every
  iteration or generation. On cancel, the result has status `"cancelled"` and
  `cancelled: true`, with the best parameters evaluated so far and the starts completed so far.

## `calib.importPetab`
`{path}` names a PEtab problem YAML (v1 or v2). The engine's `fit::petab::load` reads it, and the SBML becomes
Antimony through `hwacha_sbml_import::sbml_to_antimony`. The result is `{problem, antimony, notes}` with
objective `gauss_nll`, which is the PEtab likelihood. Each simulation condition becomes an experiment.
Replicates of the same observable and time become `<condition>_rep<n>`. Noise given as a number or a fixed
parameter becomes `sd`. Noise given by an estimated parameter becomes `sd: null`, so sigma is estimated per
experiment and observable; a note says so. Refused, with the reasons: pre-equilibration, steady-state times,
observable parameters, log transformations, Laplace noise, priors, estimated parameters that are not model ids,
and conditions set by estimated parameters or formulas.

## `calib.script`
Returns a standalone Python file (refused for `pso` and `shade`, which scipy does not have). Its scipy
reproduction uses finite differences and RoadRunner's default accuracy, so engine fits can differ from it at about
1e-6 relative. It contains this module's source verbatim, plus the model text and the
problem JSON, and a `__main__` block that validates, fits and prints the result. It needs only numpy, scipy
and tellurium_nitro.

## Not done
- **Not exposed yet.** The engine's `fit::profile` (profile likelihood), `fit::bootstrap`, prediction bands,
  Laplace noise and priors. They are left for a later decision.
- **Old estimator not reused.** `tellurium_nitro/analysis/parameterestimation.py` has an inverted `func is not None`
  check, zero-order-hold data matching, and returns √SSE.
