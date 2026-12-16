use embed_manifest::{
    embed_manifest,
    manifest::{ActiveCodePage, DpiAwareness, ExecutionLevel, Setting, SupportedOS},
    new_manifest,
};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        // The builder includes Common Controls v6 by default.
        let manifest = new_manifest("Franz-89.RustTaskManager")
            .dpi_awareness(DpiAwareness::PerMonitorV2)
            .active_code_page(ActiveCodePage::Utf8)
            .requested_execution_level(ExecutionLevel::AsInvoker)
            .supported_os(SupportedOS::Windows10..=SupportedOS::Windows10)
            .long_path_aware(Setting::Enabled);
        embed_manifest(manifest).expect("failed to embed the RustTaskManager manifest");
    }
}
