# Running and building Hwacha

Downloads are on the [GitHub Releases page](https://github.com/gshinkimchi/hwacha/releases). Each is one binary with the engine built in.

## Build and run from source

Install Rust 1.99 or newer and git. Then, in the repository:

```sh
scripts/dev.sh                                         # cargo run --release for app/, extra arguments go to hwacha
cargo build --release --manifest-path app/Cargo.toml   # app/target/release/hwacha
cargo build --release --no-default-features --manifest-path app/Cargo.toml   # without the assistant
```

The engine (`roadrunner_nitro`, `antimony-rs`, `sbml-io`), bifurcata-rs and PathwayDesigner's `pd-core` are git dependencies pinned by revision. Cargo fetches them on the first build. To move to a newer engine, change the `rev` in `engine/Cargo.toml` and in the feature crates that name it, then build again. Cargo updates `app/Cargo.lock`.

Binary options:

| Command | What it does |
|---|---|
| `hwacha` | Opens the window. |
| `hwacha --version` | Prints the version. |
| `hwacha --smoke` | Simulates a built-in example without a window. Exits 1 on failure. |
| `hwacha mcp [--root DIR]` | MCP server over stdio. See [MCP.md](MCP.md). |

## Tests

```sh
cargo test --manifest-path app/Cargo.toml
cargo test --workspace --manifest-path engine/Cargo.toml
```

## Packages

- macOS: `scripts/package-mac.sh [VERSION]` on a Mac. It builds with `MACOSX_DEPLOYMENT_TARGET=14.0`, ad-hoc signs `build/Hwacha.app` and writes `build/release/Hwacha-VERSION-macos-ARCH.dmg`, where ARCH is `arm64` on Apple Silicon and `x86_64` on Intel.
- Release: push a tag such as `v0.1.0`, or run **Build Hwacha releases** in GitHub Actions. [release.yml](../.github/workflows/release.yml) builds the macOS `.dmg` files (Apple Silicon on `macos-15`, Intel on `macos-15-intel`), the Windows `.zip` (with the icon from `packaging/windows/hwacha.rc`) and the Linux `.tar.gz`. A manual run without a tag makes a prerelease. A push to `main` that changes more than `docs/` and root `*.md` files rebuilds the `dev` prerelease: it deletes the old `dev` release and tag, then publishes `Hwacha-<Cargo version>-dev-*` files at the pushed commit. A newer push cancels an older dev build still running.
- `scripts/smoke.sh PACKAGE_DIR BINARY RELEASE_FILE...` fails if a package contains Python, Node, WebAssembly or web view files, or if the binary links Python, WebKit or Node. It also fails if the build pulls in `ring`, `cmake`, `bindgen`, `openssl-sys`, or `cc` for anything but `wayland-backend`. It then runs `--version` and prints sizes. The workflow runs it on every package.

## Where Hwacha keeps files

On macOS everything is in `~/Library/Application Support/Hwacha`. Other systems use their user data folder.

- `projects/`: one JSON file per project.
- `settings.json`: theme, last project, sliders shown or hidden.
- `layla/`: the Layla router weights, only after you download them. Set `HWACHA_LAYLA` to use another folder.

## Web readiness

Hwacha is desktop only today. This section says what already works for a later browser build and what does not.

### 100% Rust now

- No C, C++ or assembly is compiled into the app on macOS, Windows or Linux. `scripts/smoke.sh` checks this on every release build.
- HTTPS uses rustls with the RustCrypto provider (`rustls-rustcrypto`). `main` installs it for the whole process. It replaced `ring`, which was C and assembly.
- `ehttp` comes from its main branch (pinned in `app/Cargo.toml`), so `pd-app` can turn off its `ring` default. Drop the patch when ehttp 0.7.4 or later ships.
- `cc` still shows up on Linux as a build tool of `wayland-backend`. It compiles C there only with the `log` feature, which nothing turns on.
- Accelerate and Metal (macOS, used by candle for Layla) are system frameworks, not code we compile.
- The app's own timers use `web-time`, which is `std::time` on the desktop and works in the browser.

### What blocks a wasm32 build

`cargo check --target wasm32-unknown-unknown` passes for `pd-app` (glow), `antimony-rs`, `sbml-io`, `diffsol`, `rayon` and `cranelift-codegen`. It fails for every crate that uses the engine or HTTP.

| Where | Why it blocks | Future fix |
|---|---|---|
| roadrunner_nitro (engine, rev 909d069): `cranelift-jit` | `cranelift-jit` needs `region` 3.0.2, which has no wasm32 backend (`cannot find function alloc in module os`). This is the first and only compile error in the engine. | Upstream: a default `jit` feature that gates `cranelift-jit` and `cranelift-native`. `jit::compile` already returns `None` when it cannot compile, and the tape is then interpreted. |
| roadrunner_nitro: `fit/optimize.rs:146`, `fit/profile.rs:274`, `fit/bootstrap.rs:177` | Compiles, but `rayon::ThreadPoolBuilder::build()` fails at run time in a browser without threads. | Pass 0 threads on the web, or use `wasm-bindgen-rayon`. |
| HTTP: `engine/features/ai/src/lib.rs:143`, `ai/src/router.rs:103`, `layla/src/lib.rs:285`, `export/src/annotate.rs:18`, `pathway/src/annotate.rs:13`, `sbmlimport/src/biomodels.rs:14` | `ureq` is blocking and needs sockets. `rustls` does not compile for wasm32 (`UnixTime::now` missing). | Move these calls to `ehttp` (browser `fetch`, callback based) and make `ureq` a native only dependency. |
| Layla: `layla/src/lib.rs:114`, candle | Memory mapped weights (840 MB), and `getrandom` 0.3 needs the `wasm_js` flag. | Build `hwacha-ai` without its `layla` feature on the web. |
| Threads: `app/src/jobs.rs:30`, `engine/src/lib.rs:135`, `ai/src/lib.rs:334,347,389`, `ai/src/router.rs:50`, `export/src/annotate.rs:128` | `std::thread::spawn` panics in the browser. Every engine call runs on a thread. | Run jobs on a web worker, or in steps per frame. HTTP threads go away with `ehttp`. |
| `std::time::Instant`: `calibration/src/lib.rs:28`, `calibration/src/nitro.rs:24`, `pathway/src/lib.rs:791`, `ai/src/router.rs:186,208` | Compiles, but panics at run time in the browser. | `web-time`. It is not in the engine tree yet, so it is not added now. |
| Project storage: `app/src/project.rs:64` | `directories` and `std::fs` have no browser filesystem. | eframe storage or browser `localStorage`, as `pd-app` does. |
| File dialogs: `app/src/app.rs:446,457,552,861`, `workspaces/calibration.rs:276,287,301`, `workspaces/bifurcation.rs:202`, `workspaces/validation.rs:127,137` | `rfd::FileDialog` (blocking) does not exist on wasm32. | `rfd::AsyncFileDialog`, as `pd-app` does. |
| MCP over stdin: `app/src/mcp.rs`, `serve` | No stdin in a browser. | Leave it out of a web build. |
| Local model server: `ai/src/lib.rs:530,539` | Starts a child process. | Leave it out of a web build. |
