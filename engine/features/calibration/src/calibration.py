"""Calibration fitting engine: calib.validate, calib.suggestParameters, calib.fit, calib.script.

Problem format: docs/CONTRACTS.md (Calibration). Design notes and statistics: docs/CALIBRATION.md.
This file is self-contained (numpy, scipy, tellurium_nitro, stdlib) so calib.script can embed it verbatim
as a standalone reproduction script.
"""
import ast
import json
import math
import os
import re
import threading
import time
import warnings
from concurrent.futures import ThreadPoolExecutor

import numpy as np
from scipy import optimize, stats

PENALTY = 1e5          # residual given to every point of a failed simulation (counted in nFailures)
COND_MAX = 1e8         # J^T J condition number above which CIs are not reported
FINE_POINTS = 201      # trajectory grid size
METHODS = ("trf", "lm", "lbfgsb", "nelder", "de", "dual_annealing", "multistart", "hybrid", "ultra")
OBJECTIVES = ("sse", "wlsq", "gauss_nll")
_FUNCS = {"exp": np.exp, "log": np.log, "ln": np.log, "log10": np.log10, "sqrt": np.sqrt, "abs": np.abs,
          "sin": np.sin, "cos": np.cos, "tanh": np.tanh, "min": np.minimum, "max": np.maximum, "pow": np.power}
_BINOPS = {ast.Add: np.add, ast.Sub: np.subtract, ast.Mult: np.multiply, ast.Div: np.divide, ast.Pow: np.power}


class Cancelled(Exception):
    pass


# ---------------------------------------------------------------- observables (safe arithmetic over model ids)

def parse_expr(expr):
    """Parse an observable expression; returns (ast, names). Raises ValueError on anything outside the whitelist."""
    tree = ast.parse(str(expr).strip(), mode="eval")
    names = set()

    def check(n):
        if isinstance(n, ast.Expression):
            return check(n.body)
        if isinstance(n, ast.Constant) and isinstance(n.value, (int, float)) and not isinstance(n.value, bool):
            return
        if isinstance(n, ast.Name):
            if n.id not in _FUNCS:
                names.add(n.id)
                return
            raise ValueError(f"function name {n.id!r} used as a value")
        if isinstance(n, ast.BinOp) and type(n.op) in _BINOPS:
            return check(n.left) or check(n.right)
        if isinstance(n, ast.UnaryOp) and isinstance(n.op, (ast.UAdd, ast.USub)):
            return check(n.operand)
        if isinstance(n, ast.List) and len(n.elts) == 1 and isinstance(n.elts[0], ast.Name):  # [S1] = concentration
            names.add(n.elts[0].id)
            return
        if isinstance(n, ast.Call) and isinstance(n.func, ast.Name) and n.func.id in _FUNCS and not n.keywords:
            for a in n.args:
                check(a)
            return
        raise ValueError(f"unsupported syntax {type(n).__name__} in {expr!r}")

    check(tree)
    return tree, names


def eval_expr(tree, env):
    def ev(n):
        if isinstance(n, ast.Expression):
            return ev(n.body)
        if isinstance(n, ast.Constant):
            return float(n.value)
        if isinstance(n, ast.Name):
            return env[n.id]
        if isinstance(n, ast.List):
            return env[n.elts[0].id]
        if isinstance(n, ast.BinOp):
            return _BINOPS[type(n.op)](ev(n.left), ev(n.right))
        if isinstance(n, ast.UnaryOp):
            return -ev(n.operand) if isinstance(n.op, ast.USub) else ev(n.operand)
        return _FUNCS[n.func.id](*[ev(a) for a in n.args])

    with np.errstate(all="ignore"):
        return np.asarray(ev(tree), dtype=float)


def model_ids(rr):
    ids = {}
    for s in list(rr.getFloatingSpeciesIds()) + list(rr.getBoundarySpeciesIds()):
        ids[s] = f"[{s}]"
    for getter in ("getGlobalParameterIds", "getCompartmentIds", "getReactionIds"):
        for s in getattr(rr, getter)():
            ids[s] = s
    ids["time"] = "time"
    return ids


# ---------------------------------------------------------------- problem compilation

def _arr(v):
    return np.array([np.nan if x is None else float(x) for x in v], dtype=float)


def validate_problem(problem, rr):
    """Returns (errors, warnings). rr is a scratch RoadRunner (conditions are trial-applied to it)."""
    errors, warnings = [], []
    ids = model_ids(rr)
    exps = problem.get("experiments") or []
    params = problem.get("parameters") or []
    objective, method = problem.get("objective", "sse"), problem.get("method", "trf")
    if objective not in OBJECTIVES:
        errors.append(f"objective {objective!r} is not one of {', '.join(OBJECTIVES)}")
    if method not in METHODS:
        errors.append(f"method {method!r} is not one of {', '.join(METHODS)}")
    if not exps:
        errors.append("no experiments")
    seen = set()
    n_points, missing_sd = 0, False
    defaults = {}  # resetAll keeps init(...) overrides: restore every key we touch so rr stays clean
    for e in exps:
        eid = e.get("id")
        if not eid or eid in seen:
            errors.append(f"experiment id {eid!r} is missing or duplicated")
        seen.add(eid)
        t = _arr(e.get("time") or [])
        if not t.size:
            errors.append(f"{eid}: no time points")
        elif not np.all(np.isfinite(t)) or np.any(np.diff(t) <= 0) or t[0] < 0:
            errors.append(f"{eid}: time must be finite, non-negative and strictly increasing")
        for k, v in (e.get("conditions") or {}).items():
            try:
                rr.resetAll()
                defaults.setdefault(k, float(rr.getValue(k)))
                rr.setValue(k, float(v))
            except Exception as ex:
                errors.append(f"{eid}: condition {k} = {v!r} cannot be applied ({ex})")
        obs = e.get("observables") or {}
        if not obs:
            errors.append(f"{eid}: no observables")
        for oid, o in obs.items():
            try:
                _, names = parse_expr(o.get("expr") or oid)
                bad = sorted(names - set(ids))
                if bad:
                    errors.append(f"{eid}/{oid}: unknown model id(s) {', '.join(bad)}")
            except (SyntaxError, ValueError) as ex:
                errors.append(f"{eid}/{oid}: bad expression ({ex})")
            vals = _arr(o.get("values") or [])
            if vals.size != t.size:
                errors.append(f"{eid}/{oid}: {vals.size} values for {t.size} time points")
                continue
            n_points += int(np.isfinite(vals).sum())
            sd = o.get("sd")
            if sd is None:
                missing_sd = True
            else:
                sd = _arr(sd)
                if sd.size != t.size:
                    errors.append(f"{eid}/{oid}: sd length {sd.size} != {t.size}")
                elif np.any(sd[np.isfinite(vals)] <= 0) or not np.all(np.isfinite(sd[np.isfinite(vals)])):
                    errors.append(f"{eid}/{oid}: sd must be positive wherever a value is given")
    if objective == "wlsq" and missing_sd:
        errors.append("wlsq needs sd for every observable; use sse or gauss_nll (which estimates sigma) otherwise")
    if objective == "gauss_nll" and missing_sd and method in ("trf", "lm"):
        errors.append("gauss_nll with unknown sd is not a sum of squares; choose lbfgsb, nelder, de, dual_annealing "
                      "or multistart/hybrid with local lbfgsb")
    local = (problem.get("options") or {}).get("local")
    if objective == "gauss_nll" and missing_sd and method in ("multistart", "hybrid", "ultra") and local in ("trf", "lm"):
        warnings.append(f"gauss_nll with unknown sd is not a sum of squares; local optimizer {local} replaced by lbfgsb")
    pids = {p.get("id") for p in params if p.get("fit", True) or p.get("value") is not None}
    for e in exps:
        for k in e.get("conditions") or {}:
            if _base_id(k) in pids:
                errors.append(f"{e.get('id')}: condition {k} targets parameter {_base_id(k)}, which is fixed or "
                              "fitted and would overwrite the condition")
    gids = set(rr.getGlobalParameterIds()) | set(ids) - {"time"}
    n_fit = 0
    for p in params:
        pid = p.get("id")
        if pid not in gids:
            errors.append(f"parameter {pid!r} is not in the model")
            continue
        try:
            rr.resetAll()
            rr.setValue(pid, float(p.get("value", rr.getValue(pid))))
        except Exception as ex:
            errors.append(f"parameter {pid}: cannot be set ({ex})")
        if not p.get("fit", True):
            continue
        n_fit += 1
        lo, hi, v = p.get("lower"), p.get("upper"), p.get("value")
        if lo is None or hi is None or not lo < hi:
            errors.append(f"{pid}: need lower < upper")
            continue
        if p.get("scale", "lin") == "log10" and lo <= 0:
            errors.append(f"{pid}: log10 scale needs lower > 0")
        if v is not None and not lo <= v <= hi:
            warnings.append(f"{pid}: start value {v} is outside [{lo}, {hi}] and will be clipped")
        if p.get("boundSource") == "heuristic":
            warnings.append(f"{pid}: bounds [{lo:g}, {hi:g}] are a heuristic guess, not prior knowledge")
    if params and not n_fit:
        errors.append("no parameter has fit: true")
    if not params:
        errors.append("no parameters")
    if n_fit and n_points and n_points <= n_fit:
        errors.append(f"{n_points} data points for {n_fit} fitted parameters: underdetermined")
    if method == "lm":
        warnings.append("lm ignores bounds; estimates may leave them")
    for k, v in defaults.items():
        rr.setValue(k, v)
    rr.resetAll()
    return errors, warnings


def _base_id(key):
    """'init([S1])' / '[S1]' / 'S1' -> 'S1'."""
    m = re.fullmatch(r"\s*(?:init\(\s*)?\[?\s*(\w+)\s*\]?\s*\)?\s*", str(key))
    return m.group(1) if m else key


def _gauss_nll_local(objective, problem, local):
    """trf/lm minimize plain SSE; with unknown sd that is not the profiled NLL being reported."""
    nosd = any(o.get("sd") is None for e in problem["experiments"] for o in e["observables"].values())
    return "lbfgsb" if objective == "gauss_nll" and nosd and local in ("trf", "lm") else local


class Problem:
    """Compiled problem: theta (fitted params in scaled space) -> simulated observables / residuals.

    Evaluations run on the Rust batch model (roadrunner_nitro.Model, one parallel call per experiment for many
    thetas) when it reproduces the per-call RoadRunner path exactly; otherwise on RoadRunner, one call per
    experiment and theta (self.batch_note says why)."""

    def __init__(self, problem, rr, ctx=None):
        self.raw, self.rr, self.ctx = problem, rr, ctx
        ids = model_ids(rr)
        self.objective = problem.get("objective", "sse")
        params = problem["parameters"]
        self.fixed = {p["id"]: float(p["value"]) for p in params if not p.get("fit", True) and p.get("value") is not None}
        self.fit = [p for p in params if p.get("fit", True)]
        self.ids = [p["id"] for p in self.fit]
        self.log = np.array([p.get("scale", "lin") == "log10" for p in self.fit])
        self.lo = self.to_theta(np.array([float(p["lower"]) for p in self.fit]))
        self.hi = self.to_theta(np.array([float(p["upper"]) for p in self.fit]))
        x0 = [float(p["value"]) if p.get("value") is not None else rr.getValue(p["id"]) for p in self.fit]
        self.theta0 = np.clip(self.to_theta(np.array(x0)), self.lo, self.hi)
        self.exps = []
        rr.resetAll()
        self.cond_defaults = {k: float(rr.getValue(k)) for e in problem["experiments"] for k in (e.get("conditions") or {})}
        for e in problem["experiments"]:
            t = _arr(e["time"])
            obs = []
            for oid, o in e["observables"].items():
                tree, names = parse_expr(o.get("expr") or oid)
                y = _arr(o["values"])
                sd = _arr(o["sd"]) if o.get("sd") is not None else None
                obs.append({"id": oid, "tree": tree, "names": sorted(names), "y": y, "sd": sd, "mask": np.isfinite(y)})
            sel = sorted({ids[n] for ob in obs for n in ob["names"]} | {"time"})
            self.exps.append({"id": e["id"], "cond": e.get("conditions") or {}, "t": t, "obs": obs, "sel": sel,
                              "env_keys": {ids[n]: n for ob in obs for n in ob["names"]}})
        self.n = int(sum(ob["mask"].sum() for e in self.exps for ob in e["obs"]))
        self.n_evals = self.n_failures = 0
        self.best = (math.inf, self.theta0.copy())
        self._last_progress = 0.0
        self._lock, self._rr_lock, self._tl = threading.Lock(), threading.Lock(), threading.local()
        self.model, self.batch_note = None, None
        try:
            self.batch_note = self._compile_batch()
        except Exception as ex:  # anything the batch model cannot express: per-call path
            self.batch_note = f"{type(ex).__name__}: {ex}"
        if self.batch_note:
            self.model = None

    # local runs may go in parallel threads: the start index (progress messages) and failure count are per thread
    start = property(lambda s: getattr(s._tl, "start", None), lambda s, v: setattr(s._tl, "start", v))

    def _compile_batch(self):
        """Set up the Rust batch model; returns None, or why it cannot be used (then the per-call path is)."""
        import roadrunner_nitro
        rr = self.rr
        ig = rr.integrator
        if ig.getName() != "cvode" or ig.getValue("variable_step_size"):
            return f"integrator {ig.getName()} is not fixed-grid cvode"
        self.tol = (float(ig.relative_tolerance), float(ig.absolute_tolerance))
        m, info = roadrunner_nitro.from_sbml(rr.getCurrentSBML())  # rr is at resetAll: the model's initial values
        comp_of, amt, states, outputs = info["comp_of"], set(info["amount_params"]), list(m.state_ids), set(m.output_ids)
        for e in self.exps:
            keys = [_base_id(k) for k in e["cond"]] + list(self.fixed) + self.ids
            m.resolve_keys(keys)  # raises on an id the batch model cannot set
            cols, outs = [], []
            for s in e["sel"]:  # selection -> (output, its compartment, x V / / V), as RoadRunner.simulateBatch
                br = s[:1] == "[" and s[-1:] == "]"
                v = s[1:-1] if br else s
                f = 0 if v not in comp_of or br != (v in amt) else (1 if not br else -1)
                cols.append((v if v in comp_of else s, comp_of[v] if f else None, f))
                outs += [cols[-1][0]] + ([comp_of[v]] if f else [])
            outs = list(dict.fromkeys(outs))
            if not set(outs) <= outputs:
                return f"{e['id']}: selection(s) {sorted(set(outs) - outputs)} have no batch output"
            # atol per state x |initial value| (1 if ~0), as RoadRunner's cvode: species from RoadRunner's initial
            # concentrations (init(...) conditions, initial assignments at the start values), other states as loaded
            self._apply(self.theta0, e)
            ic = dict(zip(rr.getFloatingSpeciesIds(), rr.model.getFloatingSpeciesInitConcentrations()))
            ik = [(_base_id(k), float(v)) for k, v in e["cond"].items() if str(k).strip().startswith("init(")]
            s0 = np.abs(m.outputs_at([k for k, _ in ik], [v for _, v in ik], 0.0, states))
            s0 = np.array([abs(ic[s]) if s in ic else x for s, x in zip(states, s0)])
            e["batch"] = {"keys": keys, "cond": [float(v) for v in e["cond"].values()] + list(self.fixed.values()),
                          "outs": outs, "cols": [(outs.index(c), vol and outs.index(vol), f) for c, vol, f in cols],
                          "scale": np.where((s0 < 1e-30) | ~np.isfinite(s0), 1.0, s0).tolist()}
        self.model, self.states = m, states
        # Same numbers or no batch: compare both paths at the start and at a second point inside the bounds
        # (catches conditions, initial assignments or units the batch model treats differently).
        for th in (self.theta0, self.lo + 0.382 * (self.hi - self.lo)):
            for e in self.exps:
                b = self._batch_env([th], e, e["t"])[0]
                try:
                    a = self._env(th, e, e["t"])
                except Exception:
                    a = None
                if a is None or not np.all(np.isfinite(b)):
                    if a is not None or np.all(np.isfinite(b)):
                        return f"{e['id']}: the batch model and RoadRunner disagree on whether the simulation fails"
                elif not np.allclose(a, b, rtol=1e-9, atol=1e-12 * max(1.0, float(np.abs(a).max()))):
                    return f"{e['id']}: the batch model differs from RoadRunner (max |diff| {np.abs(a - b).max():.3g})"
        return None

    def to_theta(self, x):
        x = np.asarray(x, dtype=float)
        with np.errstate(all="ignore"):
            return np.where(self.log, np.log10(x), x)

    def to_x(self, theta):
        return np.where(self.log, 10.0 ** np.asarray(theta, dtype=float), theta)

    # simulation ---------------------------------------------------------------
    def _apply(self, theta, exp):
        rr = self.rr
        for k, v in self.cond_defaults.items():  # resetAll keeps earlier init(...) overrides
            rr.setValue(k, v)
        rr.resetAll()
        for k, v in exp["cond"].items():
            rr.setValue(k, float(v))
        for k, v in self.fixed.items():
            rr.setValue(k, v)
        for k, v in zip(self.ids, self.to_x(theta)):
            rr.setValue(k, float(v))

    def _env(self, theta, exp, t):
        """Per-call path: selections (len(t) x len(sel)) of one experiment on RoadRunner. Raises on failure."""
        rr = self.rr
        with self._rr_lock:  # RoadRunner is not thread-safe
            self._apply(theta, exp)
            rr.timeCourseSelections = exp["sel"]
            grid = t if t[0] == 0 else np.concatenate([[0.0], t])  # always integrate from t = 0
            res = np.asarray(rr.simulate(times=[float(x) for x in grid]), dtype=float)
        return res[1:] if grid is not t else res

    def _batch_env(self, thetas, exp, t):
        """Batch path: selections (n x len(t) x len(sel)) for each theta in one Rust call; NaN rows where it failed."""
        b, (rtol, atol) = exp["batch"], self.tol
        grid = t if t[0] == 0 else np.concatenate([[0.0], t])
        vals = np.array([b["cond"] + list(self.to_x(th)) for th in thetas], dtype=float).reshape(len(thetas), -1)
        Y = np.asarray(self.model.simulate_batch(b["keys"], vals, grid, rtol=rtol, atol=atol, outputs=b["outs"],
                                                 atol_scale=b["scale"]))
        if grid is not t:
            Y = Y[:, 1:]
        return np.stack([Y[:, :, c] * Y[:, :, v] if f == 1 else Y[:, :, c] / Y[:, :, v] if f == -1 else Y[:, :, c]
                         for c, v, f in b["cols"]], axis=2)

    def _observe(self, exp, res, t):
        env = {exp["env_keys"].get(s, s): res[:, i] for i, s in enumerate(exp["sel"])}
        out = {}
        for ob in exp["obs"]:
            v = np.broadcast_to(eval_expr(ob["tree"], env), t.shape)
            if not np.all(np.isfinite(v)):
                raise FloatingPointError(f"observable {ob['id']} is not finite")
            out[ob["id"]] = np.array(v)
        return out

    def simulate(self, theta, exp, times=None):
        """Observables of one experiment at `times` (default: data times), per-call path. Raises on failure."""
        t = exp["t"] if times is None else times
        return self._observe(exp, self._env(theta, exp, t), t)

    def simulate_many(self, thetas, exp):
        """Observables of one experiment at its data times for each theta (an Exception where it failed)."""
        env = self._batch_env(thetas, exp, exp["t"]) if self.model is not None else None
        out = []
        for i, th in enumerate(thetas):
            try:  # a batch row that failed is redone per call, with RoadRunner's tighter-tolerance retry
                ok = env is not None and np.all(np.isfinite(env[i]))
                out.append(self._observe(exp, env[i], exp["t"]) if ok else self.simulate(th, exp))
            except Exception as ex:
                out.append(ex)
        return out

    def raw_residuals_many(self, thetas):
        """raw_residuals for each theta, the simulations batched per experiment."""
        if self.ctx is not None and getattr(self.ctx, "cancelled", False):
            raise Cancelled()
        with self._lock:
            self.n_evals += len(thetas)
        outs = [[] for _ in thetas]
        for e in self.exps:
            for out, sim in zip(outs, self.simulate_many(thetas, e)):
                if isinstance(sim, Exception):
                    with self._lock:
                        self.n_failures += 1
                    self._tl.fails = getattr(self._tl, "fails", 0) + 1
                    for ob in e["obs"]:
                        out.append((e, ob, np.full(int(ob["mask"].sum()), PENALTY)))
                else:
                    for ob in e["obs"]:
                        out.append((e, ob, (sim[ob["id"]] - ob["y"])[ob["mask"]]))
        return outs

    def raw_residuals(self, theta):
        """List of (exp, obs, sim - data at observed points). Failed simulations get PENALTY residuals."""
        return self.raw_residuals_many([theta])[0]

    def _cost_of(self, rr_list):
        o = self.objective
        if o == "sse":
            return float(sum((r ** 2).sum() for _, _, r in rr_list))
        if o == "wlsq":
            return float(sum(((r / ob["sd"][ob["mask"]]) ** 2).sum() for _, ob, r in rr_list))
        nll = 0.0  # gauss_nll: known sd -> exact; unknown sd -> sigma profiled out per observable (its MLE)
        for _, ob, r in rr_list:
            m = r.size
            if not m:
                continue
            if ob["sd"] is not None:
                sd = ob["sd"][ob["mask"]]
                nll += 0.5 * ((r / sd) ** 2).sum() + np.log(sd).sum() + 0.5 * m * math.log(2 * math.pi)
            else:
                nll += 0.5 * m * (math.log(2 * math.pi * max((r ** 2).sum() / m, 1e-300)) + 1)
        return float(nll)

    def _track(self, theta, cost):
        with self._lock:
            if cost < self.best[0]:
                self.best = (cost, np.array(theta, dtype=float))
            now = time.monotonic()
            if self.ctx is not None and now - self._last_progress > 0.2:
                self._last_progress = now
                msg = {"iter": self.n_evals, "best": self.best[0], "evals": self.n_evals}
                if self.start is not None:
                    msg["start"] = self.start
                self.ctx.progress(msg)

    def residual_many(self, thetas):
        """Vector f with sum(f^2) == cost for sse / wlsq / gauss_nll with known sd (up to a constant), per theta."""
        out = []
        for th, rl in zip(thetas, self.raw_residuals_many(thetas)):
            self._track(th, self._cost_of(rl))
            parts = [r if ob["sd"] is None or self.objective == "sse" else r / ob["sd"][ob["mask"]] for _, ob, r in rl]
            out.append(np.concatenate(parts) if parts else np.zeros(0))
        return out

    def residual_vector(self, theta):
        return self.residual_many([theta])[0]

    def cost_many(self, thetas):
        cs = [self._cost_of(rl) for rl in self.raw_residuals_many(thetas)]
        for th, c in zip(thetas, cs):
            self._track(th, c)
        return np.array(cs)

    def cost(self, theta):
        return float(self.cost_many([theta])[0])

    def fd_map(self, many):
        """scipy `workers` map for finite-difference points (scipy picks them): all in one batch; None per call."""
        return None if self.model is None else (lambda f, xs: many(list(xs)))

    def weighted_for_ci(self, theta, p):
        """Residuals divided by their sigma (given sd, else its estimate) — the basis for J^T J covariance."""
        rl = self.raw_residuals(theta)
        out = []
        pooled = [r for _, ob, r in rl if ob["sd"] is None or self.objective == "sse"]  # = summarize's nosd
        sse_all = sum((r ** 2).sum() for r in pooled)
        n_nosd = sum(r.size for r in pooled)
        for _, ob, r in rl:
            if ob["sd"] is not None and self.objective != "sse":
                out.append(r / ob["sd"][ob["mask"]])
            elif self.objective == "gauss_nll":
                out.append(r / max(math.sqrt((r ** 2).sum() / max(r.size, 1)), 1e-300))
            else:  # sse: one pooled sigma^2 = SSE / (n - p)
                out.append(r / max(math.sqrt(sse_all / max(n_nosd - p, 1)), 1e-300))
        return np.concatenate(out)


# ---------------------------------------------------------------- optimizers

def _sample(prob, k, sampler, seed):
    d = len(prob.ids)
    if sampler == "sobol":
        with warnings.catch_warnings():  # balance warning for non power-of-2 n: still a valid low-discrepancy set
            warnings.simplefilter("ignore")
            u = stats.qmc.Sobol(d, scramble=True, seed=seed).random(k)
    elif sampler == "random":
        u = np.random.default_rng(seed).random((k, d))
    else:
        u = stats.qmc.LatinHypercube(d, seed=seed).random(k)
    return prob.lo + u * (prob.hi - prob.lo)


def _checked(prob, theta, status):
    """(cost, status) at theta; a point where any simulation failed is never 'converged'."""
    fails = getattr(prob._tl, "fails", 0)
    c = prob.cost(theta)
    return c, ("failed" if getattr(prob._tl, "fails", 0) > fails and status in ("converged", "maxiter") else status)


def _local(prob, method, x0, maxiter):
    """One local run. Returns (theta, status, message)."""
    bounds = list(zip(prob.lo, prob.hi))
    if method in ("trf", "lm"):
        kw = {"max_nfev": maxiter} if maxiter else {}
        kw["workers"] = prob.fd_map(prob.residual_many)
        if method == "trf":
            r = optimize.least_squares(prob.residual_vector, x0, bounds=(prob.lo, prob.hi), method="trf", **kw)
        else:
            r = optimize.least_squares(prob.residual_vector, x0, method="lm", **kw)
        status = "maxiter" if r.status == 0 else "converged" if r.status > 0 else "failed"
        return r.x, status, r.message
    m = {"lbfgsb": "L-BFGS-B", "nelder": "Nelder-Mead"}[method]
    opts = {"maxiter": maxiter} if maxiter else {}
    if method == "lbfgsb":
        opts["workers"] = prob.fd_map(prob.cost_many)
    r = optimize.minimize(prob.cost, x0, method=m, bounds=bounds, options=opts)
    hit = "iteration" in str(r.message).lower() or "evaluations" in str(r.message).lower()
    return r.x, "converged" if r.success else "maxiter" if hit else "failed", str(r.message)


def _locals(prob, method, pts, maxiter, first):
    """Local runs from each point -> [(theta, cost, status) or None if not run]. With the batch model they run in
    parallel threads (it releases the GIL); each run is the same as alone, so results do not depend on it."""
    out = [None] * len(pts)

    def one(i):
        prob.start = first + i
        th, st, _ = _local(prob, method, pts[i], maxiter)
        out[i] = (th, *_checked(prob, th, st))

    if prob.model is None or len(pts) < 2:
        try:
            for i in range(len(pts)):
                one(i)
        except Cancelled:
            return out, True
        return out, False
    with ThreadPoolExecutor(min(len(pts), os.cpu_count() or 1)) as ex:
        futs = [ex.submit(one, i) for i in range(len(pts))]
    errs = [f.exception() for f in futs]
    for e in errs:
        if e is not None and not isinstance(e, Cancelled):
            raise e
    return out, any(errs)


def _global(prob, method, seed, maxiter):
    bounds = list(zip(prob.lo, prob.hi))
    if method == "de":
        # deferred updating: each generation is one batch (scipy's vectorized mode gets parameters x population)
        r = optimize.differential_evolution(lambda X: prob.cost_many(X.T), bounds, seed=seed, maxiter=maxiter or 1000,
                                            polish=False, x0=prob.theta0, vectorized=True, updating="deferred")
    else:  # scipy's default local search (L-BFGS-B, maxiter as scipy picks it), its gradient points as one batch
        ls = {"method": "L-BFGS-B", "bounds": bounds,
              "options": {"maxiter": min(max(6 * len(bounds), 100), 1000), "workers": prob.fd_map(prob.cost_many)}}
        r = optimize.dual_annealing(prob.cost, bounds, seed=seed, maxiter=maxiter or 1000, x0=prob.theta0,
                                    minimizer_kwargs=ls)
    ok = bool(getattr(r, "success", True))
    hit = "maximum" in str(r.message).lower()  # dual_annealing reports success=True even when it hit maxiter
    return r.x, "maxiter" if hit else "converged" if ok else "failed", str(r.message)


def run_fit(problem, rr, ctx=None):
    """Fit a validated problem on RoadRunner `rr`. Returns the calib.fit result dict without antimony."""
    t0 = time.monotonic()
    prob = Problem(problem, rr, ctx)
    method = problem.get("method", "trf")
    opt = problem.get("options") or {}
    seed, maxiter = int(opt.get("seed") or 0), opt.get("maxiter")
    asked = opt.get("local") or ("lbfgsb" if prob.objective == "gauss_nll" else "trf")
    local = _gauss_nll_local(prob.objective, problem, asked)
    starts, status, message = [], "failed", ""
    try:
        if method in ("trf", "lm", "lbfgsb", "nelder"):
            theta, status, message = _local(prob, method, prob.theta0, maxiter)
            c, st = _checked(prob, theta, status)
            starts.append({"cost": c, "status": st})
        elif method in ("de", "dual_annealing"):
            theta, status, message = _global(prob, method, seed, maxiter)
            c, st = _checked(prob, theta, status)
            starts.append({"cost": c, "status": st})
            message += " (stochastic global search; global optimality not guaranteed)"
        elif method == "multistart":
            k = max(1, int(opt.get("starts") or 20))
            pts = np.vstack([prob.theta0, _sample(prob, k - 1, opt.get("sampler", "lhs"), seed)]) if k > 1 else [prob.theta0]
            res, stop = _locals(prob, local, pts, maxiter, 0)
            starts += [{"cost": r[1], "status": r[2], "start": x0.tolist(), "estimate": r[0].tolist()}
                       for x0, r in zip(pts, res) if r]
            if stop:
                raise Cancelled()
            best = min(range(len(starts)), key=lambda i: starts[i]["cost"])
            theta, status = np.array(starts[best]["estimate"]), starts[best]["status"]
            n_close = sum(abs(s["cost"] - starts[best]["cost"]) <= 1e-6 * max(1.0, abs(starts[best]["cost"])) for s in starts)
            message = (f"best of {len(starts)} {local} starts ({n_close} reached the same cost); "
                       "global optimality not guaranteed")
        elif method == "ultra":
            # Global search always: two different global optimizers plus a space-filling multistart, then local
            # refinement of the best distinct candidates. Every candidate is kept; still no proof of a global optimum.
            cands = []
            for i, gm in enumerate(("de", "dual_annealing")):
                prob.start = i
                g, gst, _ = _global(prob, gm, seed + i, maxiter)
                c, gst = _checked(prob, g, gst)
                starts.append({"cost": c, "status": gst, "stage": gm, "estimate": g.tolist()})
                cands.append(g)
            k = max(8, int(opt.get("starts") or 128))
            pts = _sample(prob, k, "sobol", seed)
            res, stop = _locals(prob, local, pts, maxiter, 2)
            for x0, r in zip(pts, res):
                if r:
                    starts.append({"cost": r[1], "status": r[2], "stage": "sobol", "start": x0.tolist(), "estimate": r[0].tolist()})
                    cands.append(r[0])
            if stop:
                raise Cancelled()
            # refine the 5 best distinct candidates (distinct = more than 1e-3 apart in scaled space)
            order = sorted(range(len(starts)), key=lambda i: starts[i]["cost"])
            picked = []
            for i in order:
                if all(np.linalg.norm(cands[i] - cands[q]) > 1e-3 for q in picked):
                    picked.append(i)
                if len(picked) == 5:
                    break
            res, stop = _locals(prob, local, [cands[q] for q in picked], maxiter, len(starts))
            starts += [{"cost": r[1], "status": r[2], "stage": f"refine {local}", "estimate": r[0].tolist()} for r in res if r]
            if stop:
                raise Cancelled()
            best = min(range(len(starts)), key=lambda i: starts[i]["cost"])
            theta, status = np.array(starts[best]["estimate"]), starts[best]["status"]
            n_close = sum(abs(st["cost"] - starts[best]["cost"]) <= 1e-6 * max(1.0, abs(starts[best]["cost"])) for st in starts)
            message = (f"ultra: differential evolution + dual annealing + {k} Sobol {local} starts, top {len(picked)} "
                       f"refined; best found by {starts[best]['stage']} ({n_close} of {len(starts)} candidates reached it); "
                       "global optimality not guaranteed")
        else:  # hybrid
            prob.start = 0
            g, gst, gmsg = _global(prob, "de", seed, maxiter)
            c, gst = _checked(prob, g, gst)
            starts.append({"cost": c, "status": gst, "stage": "de"})
            prob.start = 1
            theta, status, message = _local(prob, local, g, maxiter)
            c, st = _checked(prob, theta, status)
            starts.append({"cost": c, "status": st, "stage": local})
            message = f"differential evolution then {local}: {message}; global optimality not guaranteed"
    except Cancelled:
        theta, status, message = prob.best[1], "cancelled", "cancelled; returning best parameters evaluated so far"
    if local != asked and method in ("multistart", "hybrid", "ultra"):
        message += f"; local {asked} replaced by lbfgsb (gauss_nll with unknown sd is not a sum of squares)"
    if prob.batch_note:
        message += f"; per-call simulation (batch engine not used: {prob.batch_note})"
    prob.ctx = None  # final evaluations must not be cancelled
    return summarize(prob, np.asarray(theta, dtype=float), status, message, starts, time.monotonic() - t0)


def summarize(prob, theta, status, message, starts, runtime):
    fails0 = prob.n_failures
    rl = prob.raw_residuals(theta)
    failed_here = prob.n_failures - fails0
    if failed_here and status in ("converged", "maxiter"):
        status = "failed"
        message += f"; {failed_here} experiment simulation(s) fail at the returned estimate, so it is not a valid fit"
    cost = prob._cost_of(rl)
    n, p = prob.n, len(prob.ids)
    raw = np.concatenate([r for _, _, r in rl]) if rl else np.zeros(0)
    rmse = float(math.sqrt((raw ** 2).sum() / n)) if n else None
    # log-likelihood under Gaussian noise for AIC/BIC; sigma counted as a parameter when it was estimated
    k = p
    nll = 0.0
    for _, ob, r in rl:
        if ob["sd"] is not None and prob.objective != "sse":
            sd = ob["sd"][ob["mask"]]
            nll += 0.5 * ((r / sd) ** 2).sum() + np.log(sd).sum() + 0.5 * r.size * math.log(2 * math.pi)
    nosd = [r for _, ob, r in rl if ob["sd"] is None or prob.objective == "sse"]
    if nosd:
        if prob.objective == "gauss_nll":
            for r in nosd:
                nll += 0.5 * r.size * (math.log(2 * math.pi * max((r ** 2).sum() / r.size, 1e-300)) + 1)
                k += 1
        else:
            m = sum(r.size for r in nosd)
            nll += 0.5 * m * (math.log(2 * math.pi * max(sum((r ** 2).sum() for r in nosd) / m, 1e-300)) + 1)
            k += 1
    aic = 2 * k + 2 * nll if n else None
    bic = k * math.log(n) + 2 * nll if n else None

    cond, ci = None, [None] * p
    fd_ok, why = True, None
    try:  # central finite-difference Jacobian of sigma-weighted residuals in the scaled (theta) space
        f0 = prob.weighted_for_ci(theta, p)
        J = np.empty((f0.size, p))
        fails = prob.n_failures
        for j in range(p):
            h = 1e-5 * max(1.0, abs(theta[j]))
            tp, tm = theta.copy(), theta.copy()
            tp[j] += h
            tm[j] -= h
            J[:, j] = (prob.weighted_for_ci(tp, p) - prob.weighted_for_ci(tm, p)) / (2 * h)
        fd_ok = prob.n_failures == fails
        JTJ = J.T @ J
        if not np.all(np.isfinite(J)):
            why = "the Jacobian is not finite"
        elif not np.any(J):
            why = "the Jacobian is zero (residuals do not change with any parameter)"
        cond = float(np.linalg.cond(JTJ))
        if fd_ok and math.isfinite(cond) and cond < COND_MAX and n > p:
            se = np.sqrt(np.diag(np.linalg.inv(JTJ)))
            for j in range(p):
                tl, th = theta.copy(), theta.copy()
                tl[j] -= 1.96 * se[j]
                th[j] += 1.96 * se[j]
                ci[j] = [float(prob.to_x(tl)[j]), float(prob.to_x(th)[j])]
    except Exception as ex:
        cond, why = None, f"the Jacobian could not be computed ({type(ex).__name__}: {ex})"
    if cond is not None and not math.isfinite(cond):
        cond, why = None, why or "J^T J is singular (condition number not finite)"
    x = prob.to_x(theta)
    span = prob.hi - prob.lo
    params = [{"id": pid, "estimate": float(x[j]), "ci95": ci[j],
               "atBound": bool(theta[j] - prob.lo[j] <= 1e-3 * span[j] or prob.hi[j] - theta[j] <= 1e-3 * span[j])}
              for j, pid in enumerate(prob.ids)]
    if failed_here:
        message += "; confidence intervals withheld: simulations failed at the estimate"
    elif cond is None:
        message += f"; confidence intervals withheld: {why or 'no condition number'}"
    elif cond >= COND_MAX:
        message += (f"; confidence intervals withheld: J^T J is ill-conditioned (cond {cond:.3g} >= {COND_MAX:g}; "
                    "parameters not locally identifiable)")
    elif not fd_ok:
        message += "; confidence intervals withheld: simulations failed near the estimate"

    traj, resid = {}, {}
    for e in prob.exps:
        tmax = float(e["t"][-1])
        grid = np.unique(np.concatenate([np.linspace(0.0, tmax, FINE_POINTS), e["t"]])) if tmax > 0 else e["t"]
        try:
            sim = prob.simulate(theta, e, grid)
            traj[e["id"]] = {"time": grid.tolist(), **{k_: v.tolist() for k_, v in sim.items()}}
        except Exception as ex:
            traj[e["id"]] = {"time": [], "error": f"{type(ex).__name__}: {ex}"}
        try:
            simd = prob.simulate(theta, e)
            resid[e["id"]] = {ob["id"]: [float(r) if m else None for r, m in zip(simd[ob["id"]] - ob["y"], ob["mask"])]
                              for ob in e["obs"]}
        except Exception:
            resid[e["id"]] = {ob["id"]: [None] * ob["y"].size for ob in e["obs"]}
    if prob.n_failures:
        message += f"; {prob.n_failures} simulation(s) failed and were penalized"
    return {"status": status, "message": message, "parameters": params, "cost": cost, "rmse": rmse,
            "aic": aic, "bic": bic, "nEvals": prob.n_evals, "nFailures": prob.n_failures,
            "runtimeSec": runtime, "conditionNumber": cond, "starts": starts,
            "trajectories": traj, "residuals": resid, "nPoints": n, "objective": prob.objective}


# ---------------------------------------------------------------- antimony substitution

def substitute_antimony(src, values):
    """Replace top-level `id = value` assignments (not `:=` rules, not inside comments) with new values;
    append missing ones before the final `end` (or at the end of a flat model)."""
    values = {k: float(v) for k, v in values.items()}
    done = set()
    out, in_block = [], False
    for line in src.split("\n"):
        code, comment = line, ""
        if in_block:
            if "*/" not in line:
                out.append(line)
                continue
            i = line.index("*/") + 2
            out_prefix, code = line[:i], line[i:]
            in_block = False
        else:
            out_prefix = ""
        m = re.search(r"//|#|/\*", code)
        if m:
            comment, code = code[m.start():], code[:m.start()]
            if m.group() == "/*" and "*/" not in comment:
                in_block = True
        stmts = code.split(";")
        for i, s in enumerate(stmts):
            for pid, v in values.items():
                mm = re.match(r"^(\s*(?:(?:const|var|species|compartment|formula|substanceOnly)\s+)*)" + re.escape(pid) +
                              r"(\s*=)(?!=)\s*(.*?)(\s*)$", s)
                if mm:
                    stmts[i] = f"{mm.group(1)}{pid}{mm.group(2)} {v:.10g}{mm.group(4)}"
                    done.add(pid)
        out.append(out_prefix + ";".join(stmts) + comment)
    missing = [k for k in values if k not in done]
    if missing:
        add = [f"  {k} = {values[k]:.10g};  // fitted" for k in missing]
        for i in range(len(out) - 1, -1, -1):
            if re.match(r"^\s*end\s*$", out[i]):
                out[i:i] = add
                break
        else:
            out += [a.strip() for a in add]
    return "\n".join(out)


# ---------------------------------------------------------------- handlers

def _problem(payload):
    p = payload.get("problem")
    if not isinstance(p, dict):
        raise ValueError("payload.problem must be an object")
    return p


def h_validate(ctx, payload):
    errors, warnings = validate_problem(_problem(payload), ctx.fresh_model())
    return {"ok": not errors, "errors": errors, "warnings": warnings}


def suggest_parameters(rr):
    rules = set(rr.getAssignmentRuleIds()) if hasattr(rr, "getAssignmentRuleIds") else set()
    try:
        rules |= set(rr.getRateRuleIds())
    except Exception:
        pass
    out = []
    for pid in rr.getGlobalParameterIds():
        if pid in rules:
            continue
        v = float(rr.getValue(pid))
        if v > 0:
            out.append({"id": pid, "value": v, "lower": float(f"{v / 100:.4g}"), "upper": float(f"{v * 100:.4g}"),  # rounded: 0.0035, not 0.0034999999
                         "scale": "log10", "fit": True,
                        "boundSource": "heuristic"})
        else:  # zero or negative: log scale impossible, a sign-preserving linear box is only a guess
            w = abs(v) * 10 or 1.0
            out.append({"id": pid, "value": v, "lower": min(v, 0.0) - (w if v < 0 else 0), "upper": max(v, 0.0) + (w if v == 0 else 0),
                        "scale": "lin", "fit": False, "boundSource": "heuristic"})
    return out


def h_suggest(ctx, payload):
    return {"parameters": suggest_parameters(ctx.fresh_model()),
            "note": "Bounds are heuristic (value/100 .. value*100 on log10); replace with prior knowledge where you have it."}


def h_fit(ctx, payload):
    problem = _problem(payload)
    # Snapshot the text with the model: ctx.source is live and a later nitroCall can swap it mid-fit.
    # ponytail: two reads, not atomic; move the snapshot into Ctx if a microsecond race ever matters.
    src, rr = ctx.source or "", ctx.fresh_model()
    errors, _ = validate_problem(problem, rr)
    if errors:
        raise ValueError("invalid calibration problem: " + "; ".join(errors))
    res = run_fit(problem, rr, ctx)
    if res["status"] == "cancelled":
        res["cancelled"] = True
    res["antimony"] = substitute_antimony(src, {p["id"]: p["estimate"] for p in res["parameters"]})
    return res


_SCRIPT_MAIN = '''

# ---------------------------------------------------------------- reproduction run (generated by calib.script)
if __name__ == "__main__":
    import tellurium_nitro as te
    ANTIMONY = {antimony!r}
    PROBLEM = json.loads({problem!r})
    rr = te.loada(ANTIMONY)
    errors, warnings = validate_problem(PROBLEM, rr)
    for w in warnings:
        print("warning:", w)
    if errors:
        raise SystemExit("invalid problem: " + "; ".join(errors))
    result = run_fit(PROBLEM, rr)
    print(result["status"], "-", result["message"])
    print(f"cost={{result['cost']:.6g}} rmse={{result['rmse']:.6g}} aic={{result['aic']:.6g}} bic={{result['bic']:.6g}} "
          f"evals={{result['nEvals']}} failures={{result['nFailures']}} cond={{result['conditionNumber']}}")
    for p in result["parameters"]:
        print(f"  {{p['id']:>12}} = {{p['estimate']:.6g}}  ci95={{p['ci95']}}  atBound={{p['atBound']}}")
    print(substitute_antimony(ANTIMONY, {{**{{p["id"]: p["value"] for p in PROBLEM["parameters"] if not p.get("fit", True) and p.get("value") is not None}}, **{{p["id"]: p["estimate"] for p in result["parameters"]}}}}))
'''


def h_script(ctx, payload):
    import inspect
    import sys
    problem = _problem(payload)
    src = inspect.getsource(sys.modules[__name__])
    head = ("#!/usr/bin/env python3\n# Standalone reproduction of an Hwacha calibration run.\n"
            "# Needs: numpy, scipy, tellurium_nitro. Run: python3 this_file.py\n")
    return {"python": head + src + _SCRIPT_MAIN.format(antimony=ctx.source or "", problem=json.dumps(problem))}


HANDLERS = {"calib.validate": h_validate, "calib.suggestParameters": h_suggest, "calib.fit": h_fit,
            "calib.script": h_script}
