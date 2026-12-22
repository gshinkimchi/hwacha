#![cfg_attr(windows, windows_subsystem = "windows")]
mod mcp;

fn main() -> eframe::Result<()> {
    // HTTPS for every client in the process (ureq, ehttp): rustls with RustCrypto, pure Rust, no ring/C.
    let _ = rustls_rustcrypto::provider().install_default();
    match std::env::args().nth(1).as_deref() {
        Some("--version") => { println!("hwacha {}", env!("CARGO_PKG_VERSION")); return Ok(()); }
        Some("--smoke") => match hwacha::smoke() {
            Ok(line) => { println!("{line}"); return Ok(()); }
            Err(e) => { eprintln!("smoke test failed: {e}"); std::process::exit(1); }
        },
        // MCP over stdio for an outside AI client; no window. `hwacha mcp [--root DIR] [--safe]` (default: cwd).
        // --safe (the in-app assistant): never overwrite a file, no project-store writes, no reads outside the root.
        Some("mcp") => {
            let a: Vec<String> = std::env::args().collect();
            let root = a.iter().position(|x| x == "--root").and_then(|i| a.get(i + 1)).map_or_else(|| ".".into(), Into::into);
            mcp::serve(root, a.iter().any(|x| x == "--safe"));
            return Ok(());
        }
        _ => {}
    }
    let logo = image::load_from_memory(hwacha::LOGO).expect("logo").to_rgba8();
    let icon = egui::IconData { width: logo.width(), height: logo.height(), rgba: logo.into_raw() };
    // HWACHA_DATA: another project store, as for `hwacha mcp`; the window's own memory goes there too
    let data = std::env::var_os("HWACHA_DATA").map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        persistence_path: data.as_ref().map(|d| d.join("app.ron")),
        // min size: task panel (250) + two 320 px dock panes + margins, so the layout never collapses
        viewport: egui::ViewportBuilder::default().with_title("Hwacha").with_inner_size([1360.0, 860.0]).with_min_inner_size([960.0, 600.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native("Hwacha", options, Box::new(|cc| Ok(Box::new(hwacha::HwachaApp::new(cc.egui_ctx.clone(), data)))))
}
