//! Hwacha's native shell: eframe + egui-elegance, engine called in process.
pub mod app;
pub mod biomodels;
pub mod bridge;
mod bridge_actions;
mod bridge_view;
mod editor;
pub mod jobs;
mod panels;
mod pdf;
pub mod plot3d;
pub mod project;
pub mod registry;
mod runs;
pub mod sim;
pub mod workspaces;

pub use app::{HwachaApp, ModelStatus, Tab, Task};

/// The Hwacha emblem (window icon, About dialog).
pub const LOGO: &[u8] = include_bytes!("../assets/logo.png");

/// `hwacha --smoke`: a bundled example through the real engine, no window.
pub fn smoke() -> Result<String, String> {
    let ex = project::examples().into_iter().find(|e| e.name == "Simple Three Step Pathway").ok_or("example missing")?;
    let mut session = hwacha_engine::Session::new();
    let info = session.load_model(Some(ex.text)).map_err(|e| e.to_string())?;
    let selection_list = sim::default_variables(&info);
    let req = hwacha_engine::TimeCourseRequest { start_time: 0.0, end_time: 10.0, number_of_points: 101, selection_list, ..Default::default() };
    let tc = session.time_course(Some(ex.text), &req, &Default::default()).map_err(|e| e.to_string())?;
    let ok = !tc.rows.is_empty() && tc.column_names.len() > 1 && tc.rows.iter().flatten().all(|v| v.is_finite());
    if !ok { return Err(format!("{} rows, non-finite values present", tc.rows.len())); }
    Ok(format!("hwacha smoke ok: {} \"{}\" -> {} points x {} columns", env!("CARGO_PKG_VERSION"), ex.name, tc.rows.len(), tc.column_names.len()))
}
