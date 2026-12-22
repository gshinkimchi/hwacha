//! No network. Alone in its file: the proxy that stands in for the network is an environment variable.
use egui_kittest::{Harness, kittest::Queryable};
use hwacha::HwachaApp;
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
use std::time::Duration;

/// A failed download of the BioModels index is tried again when the user types, not on every frame.
#[test]
fn failed_index_download_waits_for_the_user() {
    let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", proxy.local_addr().unwrap());
    // SAFETY: the only test of this file, before any other thread starts
    unsafe { for k in ["ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY"] { std::env::set_var(k, &url); } std::env::remove_var("NO_PROXY"); }
    let tries = Arc::new(AtomicUsize::new(0));
    let n = tries.clone();
    std::thread::spawn(move || for c in proxy.incoming() { n.fetch_add(1, Ordering::SeqCst); drop(c); });

    let dir = std::env::temp_dir().join(format!("hwacha-offline-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut h = Harness::builder().with_size(egui::vec2(1360.0, 860.0))
        .build_ui_state(|ui, app: &mut HwachaApp| app.show(ui), HwachaApp::new(egui::Context::default(), Some(dir)));
    let run = |h: &mut Harness<'_, HwachaApp>| for _ in 0..100 { h.step(); std::thread::sleep(Duration::from_millis(10)); };
    run(&mut h);
    let before = tries.load(Ordering::SeqCst);
    h.get_by(|n| n.placeholder() == Some("Search BioModels")).focus();
    run(&mut h);
    let after = tries.load(Ordering::SeqCst) - before;
    assert!((1..=3).contains(&after), "{after} downloads");
    assert!(h.query_by_label_contains("Could not reach BioModels").is_some());
    h.event(egui::Event::Text("glyc".into()));
    run(&mut h);
    assert!(tries.load(Ordering::SeqCst) - before > after, "typing tries again");
}
