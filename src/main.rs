#[cfg(not(target_os = "android"))]
fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default().with_inner_size([420.0, 800.0]).with_title("Lamha"),
        ..Default::default()
    };
    eframe::run_native("Lamha", options, Box::new(|_| Ok(Box::new(lamha::LamhaApp::default()))))
}

#[cfg(target_os = "android")]
fn main() {}
