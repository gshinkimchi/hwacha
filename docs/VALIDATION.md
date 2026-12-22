# Validation checks

The Validate workspace runs three tools. Each returns a report: a verdict (`pass`, `fail`,
`inconclusive` or `error`), a one-line summary, findings (error, warning or note), and the
tool's limitations. The code is in `engine/features/validation/src/`. The app shows a short
form of this page under **What this checks** in each tool's report.

| Tool | Name in the app | Needs | Code |
|---|---|---|---|
| `structure` | Structural checks | the model | `structure.rs` |
| `ratelaws` | Check rate laws | the model | `ratelaws.rs`, `ratelaws/*.json` |
| `modelmri` | Data residuals (described as "ModelMRI residual tests") | the model and a data file | `modelmri.rs` |

## Structural checks (`structure`)

Six fast screens of the model as written. They are heuristics, not proofs. Each finding says
what it measured. All six run on a fresh copy of the model, reset to its initial state.

The verdict is `fail` only when the negative-value check finds an error. Every other finding
is a warning or a note, so a model with warnings still passes.

### 1. Stoichiometry

What it tests: for each floating species, the sign of its entries in the stoichiometry matrix.
Species set by a rule are skipped. A reaction that can run backwards counts both ways: its rate is
negative when its reactants are at 0 and the other species are present.

| Finding | Severity | Meaning |
|---|---|---|
| "X takes part in no reaction (net stoichiometry 0); it stays constant." | note | Every entry in X's row is 0. |
| "X is consumed but never produced; it can only deplete." | note | X has negative entries and no positive ones. |
| "X is produced but never consumed; it can only accumulate." | warning | X has positive entries and no negative ones. |

Limits: it reads net stoichiometry. A species that appears on both sides of a reaction with
the same coefficient (a catalyst written as `E + S -> E + P`) nets to 0 there. Modifiers are
not in the matrix and are not counted.

### 2. Reachability

What it tests: which species can ever appear, starting from the initial state.

1. Mark as present every floating species with an initial concentration above 0, and every
   boundary species.
2. A reaction can fire when all its reactants (negative net stoichiometry) are present. When it
   fires, its products become present. A reaction that can run backwards also fires from its
   products and makes its reactants.
3. Repeat until nothing changes.

| Finding | Severity | Meaning |
|---|---|---|
| "X starts at 0 and no reaction chain from the initial state can produce it." | warning | X is never marked present. Species set by a rule are skipped. |
| "Reaction J can never fire: a reactant is unreachable." | warning | J never fires in the loop above. |

Limits: apart from that sign, rate laws and modifiers are ignored, so a reaction whose
rate is zero because a modifier is 0 counts as able to fire. The zero-flux check (6) catches
that case.

### 3. Unused parameters

What it tests: whether each global parameter's id appears inside a `<ci>` element anywhere in
the model's current SBML (rate laws, rules, events, initial assignments).

| Finding | Severity | Meaning |
|---|---|---|
| "Parameter p is not used in any rate law, rule or event." | note | No `<ci>p</ci>` in the SBML. The evidence gives its value. |

Limits: it is a text search of the SBML math. A parameter used only in a plot, a comment or a
script counts as unused. Local (reaction) parameters are not checked.

### 4. Negative values

What it tests: a time course from 0 to `timeEnd` (100 in the app) with 200 output points.
For each floating species concentration, the minimum over the output points.

| Finding | Severity | Meaning |
|---|---|---|
| "X goes negative (min m at t=t)." | error | min < -1e-8 x max(1, largest absolute value of X). The evidence gives the minimum and its time. |

Limits: only the 200 output points are inspected. A dip between points, or after `timeEnd`,
is not seen. A negative value can come from the model (a rate law that does not go to zero
when its substrate does) or from solver error.

### 5. Stiffness

What it tests: the eigenvalues of the full Jacobian at the initial state. It keeps the
absolute real parts above 1e-12 or 1e-14 of the largest eigenvalue, whichever is greater, and if at least two remain, takes largest / smallest.

| Finding | Severity | Meaning |
|---|---|---|
| "Stiff at t=0 (heuristic): eigenvalue real-part ratio r. Use an implicit solver (CVODE)." | warning | r > 1000. The evidence lists every eigenvalue. |

Limits: only the initial state is used, so a model that becomes stiff later is not flagged.
The ratio is a common rule of thumb, not a test. Skipped when the model has no floating
species.

### 6. Zero flux

What it tests: the reaction rates at a steady state. If the steady-state solver fails (common
when a species can only deplete), the model is simulated to 10 x `timeEnd` (1000 in the app)
and the rates are read there instead, with a note saying so.

| Finding | Severity | Meaning |
|---|---|---|
| "Steady-state solver failed, flux read at t=1000 instead." | note | The solver error is in the evidence. |
| "Reaction rates at ... are not finite." | warning | A rate is NaN or infinite. The check stops. |
| "Reaction J carries zero flux at ...." | note | abs(v) <= 1e-12 x max(1, largest abs(v)). |

Limits: one state only. At a steady state many reactions legitimately carry zero flux (for
example everything upstream of a depleted substrate), so read these notes as information.

## Check rate laws (`ratelaws`)

### Where it comes from

`ratelaws.rs` is a Rust port of `server/features/val_ratelaws.py`, the Python checker of the
earlier Hwacha server. That Python file was itself a port of the Sauro lab's Delphi library
ModelCheckerLib (`https://github.com/sys-bio/ModelCheckerLib`, MIT, copyright 2022 UW Sauro
Lab), the rate-law checker inside Iridium. The design and the finding codes are
ModelCheckerLib's (`RATE_LAW_MANUAL.md` section 9 for R codes, `RateLaw.Static.pas` and
`RateLaw.Associate.pas` for S codes, the manual section 6 for D codes). The Python file was
removed in commit `2e270ce` and is still in git history. `tests/golden/python.json` holds the
reports it produced, and `tests/parity.rs` checks the Rust port against them.

Nothing in the code or its history refers to the sys-bio `ratesb` / `ratesb_python` project;
the checker is not derived from it.

### What it does

The laws are data: 18 JSON files in `engine/features/validation/ratelaws/`, the 18 laws of
ModelCheckerLib's `RateLaw.BuiltInLaws.pas`, then any
`*.json` in `<app data folder>/ratelaws/` (a user law with the same id replaces a built-in).
Every law is validated when it loads. A law that fails is not used and is reported as a
warning with an R code.

For each reaction the checker

1. reads the kinetic law from the model's SBML, with the model's function definitions written out,
2. checks the symbols it uses,
3. finds which registered law it is meant to follow (by tree shape, or by a
   `# @ratelaw <id>` comment on or above the reaction),
4. compares it with that law and classifies each difference (S codes),
5. optionally samples it over a grid and tests the law's declared properties (D codes).

Step 5, the behavioural pass, runs only when the payload sets `behavioural: true`. **The app
does not set it, so the Validate workspace runs the structural pass only.**

The verdict is `inconclusive` if the model has no reactions; otherwise `fail` if any finding is
an error; otherwise `inconclusive` if no reaction matched a law; otherwise `pass`.

### Finding codes

Each finding message starts with its code. Every example below is a test in `tests/rules.rs`,
with a clean model that does not raise the code. Examples are for `J1: S -> P`, or
`A + B -> C` where the rate uses A and B.

| Code | Severity | Raised when | Example that raises it |
|---|---|---|---|
| S001 | note | No registered law matches the rate law. Nothing is checked. | `k*exp(-S)*sin(S)` |
| S002 | warning | Two laws fit equally well. Nothing is checked; add `# @ratelaw <id>`. | `Vmax*S/(Km + S)` with a user law identical to the built-in one |
| S003 | error | The right quantities, combined with a different operator. | `Vmax*S/(Km - S)` |
| S004 | error | An operand appears twice where two different ones were expected. | `Vmax*S/(Km + Km)` |
| S005 | error | A part of the law is missing, or the law needs a role nothing can fill. | `k*A` for `A + B -> C` |
| S006 | warning | A term that is not part of the law. | `Vmax*E*S/(Km + S)` |
| S007 | error | A symbol where another was expected, or names that look transposed. | `Km*S/(Vmax + S)` |
| S008 | error | The exponent differs from the law's. | `Vmax*S/(Km + S^2)` |
| S010 | error | The law's quantities, bracketed or grouped differently. | `Vmax*S/(Km*S + S)` |
| S011 | note | A parameter fills a role but is not one of the law's conventional names. | `Vmax*S/(K + S)` |
| S012 | warning | A number where the law expects a different value. | `(Vmax*S/Km - Vr*P/Kp)/(2 + S/Km + P/Kp)` |
| S013 | error | The `# @ratelaw` annotation names a law that is missing or does not apply. | `# @ratelaw no_such_law` |
| S014 | error | The rate law uses a name that is not a species, parameter, compartment or local parameter. | `k*J1`, where `J1` is a reaction id |
| S015 | error | The reaction has no kinetic law. | `J1: S -> P;` |
| S016 | note | The checker cannot parse the rate law (the engine can). Not checked. | `piecewise(k*S, time > 1, 0)` |
| S017 | warning | A reactant that is not boundary or constant is consumed but the rate does not depend on it. | `k*A` for `A + B -> C` |
| D000 | note | Behaviour not tested: the rate uses a symbol the law has no role for. | `Vmax*E*S/(Km + S)` |
| D001 | error | The rate cannot be evaluated where a claim must be tested, or a claim could not be tested. | `Vmax*S/(Km*S + S)` |
| D002 | error | The rate goes negative (`nonnegative` claim). | `Vmax*S/(Km - S)` |
| D003 | error | The rate moves the wrong way (`monotonic` claim). | `Vmax*S/(Km - S)` |
| D004 | error | Wrong limit, or above a stated ceiling (`limit`, `bounded_above`). | `Vmax*S/(Km + Km)` |
| D005 | error | Not the stated value at a stated point (`zero_at`, `value_at`, `zero_at_any_zero`). | `k*A` for `A + B -> C` |
| D006 | error | The rate and the law differ numerically; gives how far and where. | `Vmax*S/(Km + Km)` |
| D007 | error | A shape claim fails (`sigmoidal`, `symmetric`, `homogeneous`). No built-in law makes one, so only user laws can raise it. | `k*A*B^2` against a user law `k*A*B` declared symmetric in A and B |
| D008 | note | Numerically identical to the law over the sampled range; any difference is form only. | `Vmax*S/Km/(1 + S/Km)` annotated `# @ratelaw michaelis_menten_irrev` |
| D101 | error | The rate is NaN or infinite at the model's starting values. | `Vmax*S/(Km + S)` with `S = 0; Km = 0` |

Law files that fail to load are reported with R codes: R001 not valid JSON, R002 a required
field missing, R003 `roles` empty or not an object, R005 `expression` does not parse, R006 a
symbol in the expression has no role, R007 a role is not in the expression, R009 an invariant
names a non-role, R010 an invariant expression does not parse, R011 unknown invariant type,
R012 `sampling` for a non-role, R013 an applicability count that is not a count, R015 the law
fails its own invariants. ModelCheckerLib's R004 (role declared twice) is not implemented:
JSON object keys are unique once parsed.

### Limits

- Canonical form normalises writing, not algebra. An equivalent rewrite of a law can be reported
  as a regrouping (S010); only the behavioural pass then says D008 (form only) or D006 (different).
- Inhibitor and activator roles bind only to modifiers declared with `-|` or `-o`.
- Assignment rules are not resolved: a rate law that uses a rule variable is compared as written.
- The behavioural pass samples a finite grid (species 1e-3 to 1e3, parameters 1e-2 to 1e2 unless
  the law says otherwise). A claim that holds on the grid can still fail elsewhere.
- ModelCheckerLib's D102 to D106 are not ported.
- Seen while writing the tests: a rate law that uses a reaction id (the reaction's rate, valid
  SBML) gets S014. `a*S/(b + S)`, where the names give no hint, gets S007 (transposed) against
  Michaelis-Menten. A competitive-inhibition rate law whose inhibitor is not declared with `-|`
  gets S001.

### Tests

`cargo test` in `engine/features/validation` runs them without the app:

- `tests/rules.rs`: one test per finding code, each with a model that raises it and one that
  does not, plus one test per R code on a broken law file.
- `tests/parity.rs`: field-by-field equality with the old Python checker's reports on 34 cases,
  and the registry and user-layer loading.

## Data residuals, ModelMRI (`modelmri`)

### What it answers

Given measured time courses, does the model as written explain them up to random noise? If not,
what pattern do the residuals show?

It needs a data file. Choose one in the **Data** box: a wide CSV or TSV with a time column, one
column per model id, and optional `X_sd` columns with standard deviations. Without data the
tool reports `inconclusive` and does nothing.

### What it computes

1. Each data column is matched to a floating species, boundary species, global parameter or
   reaction of the model. Columns that match nothing are skipped with a warning. Time must be
   non-negative and strictly increasing.
2. The model is simulated once from its initial state (t = 0) and sampled at the data times.
   **No parameter is fitted.**
3. For each matched series with at least 12 finite points, the residual is `r = data - model`.
   Four tests are run on it:

   | Test | What it detects | Method |
   |---|---|---|
   | `bias` | a constant offset | two-sided z test of mean(r) against 0, standard error sd(r)/sqrt(n) |
   | `runs` | long stretches above or below the model | Wald-Wolfowitz runs test on the signs of r |
   | `autocorrelation` | residuals that follow each other | Ljung-Box Q on n/5 lags (at least 1, at most 10) |
   | `noiseLevel` | residuals larger than the stated noise (only with SD columns) | chi-square of sum((r/sd)^2) on n degrees of freedom |

4. The significance level is 0.05, split by Bonferroni over 4 tests x the number of matched
   series. A series with any test below that level is an error finding, and the verdict is
   `fail`. Otherwise the series is a note, or a warning when a waveform hint (below) fires.
5. The score of a series is its smallest p-value x (4 x matched series), capped at 1. Near 1
   means the residuals look like noise. Near 0 means they clearly do not.

Also reported in each finding's evidence, without a test: NRMSE (RMS residual over the data's
standard deviation), mean residual, residual SD, Durbin-Watson, and the model and residual
series. When the model oscillates (a spectral peak with at least 30% of the power and at least
two cycles in the window), the period, the 5-95% amplitude and the phase lag (cross-correlation)
of data and model are compared. A period difference over 5%, a phase lag over 0.1 cycle, or an
amplitude ratio outside 0.8 to 1.25 is reported as a hint.

### How to read it

- `pass`: no test rejected noise for any series. The model as parameterised is consistent with
  the data at this level.
- `fail`: for the named series the residuals have structure. The message says which: a
  constant offset, too few sign runs, autocorrelation, or residuals larger than the stated SD.
- `inconclusive`: every matched series had fewer than 12 points.

### Where it comes from

The tests are standard textbook residual diagnostics. The tool is named after ModelMRI, a
separate, unpublished Python research project that asked whether topological (persistent
homology) features of a time series can tell a structural model error from noise or parameter
error. Its own benchmark found that they do not beat conventional residual and spectral
diagnostics. Hwacha keeps only the conventional side, and in a simpler form: ModelMRI turns
those diagnostics into scores calibrated by simulation, while Hwacha applies fixed-level
hypothesis tests. The runs test and the chi-square test are not in ModelMRI's code. The Rust code
is a port of the earlier Python adapter `server/features/val_modelmri.py` (removed in commit `2e270ce`);
`tests/fixtures/modelmri/` holds that adapter's frozen outputs, and the unit tests in
`modelmri.rs` check the port against them.

### Limits

- The model is not refitted. A fail means "this parameterisation does not explain the data",
  not "the structure is wrong".
- The tests assume independent measurement noise. Densely sampled data with correlated
  instrument noise or drift fails even for a correct model.
- Residuals alone cannot tell a structural error from a parameter error.
- Data times are on the model's clock, starting at its initial state (t = 0).
