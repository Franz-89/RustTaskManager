use embed_manifest::{
    embed_manifest,
    manifest::{ActiveCodePage, DpiAwareness, ExecutionLevel, Setting, SupportedOS},
    new_manifest,
};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=resources.rc");
    println!("cargo:rerun-if-changed=assets/rtm.ico");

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

        // Version information and icon. The manifest stays with `embed_manifest` above.
        let version = std::env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");
        let numbers: Vec<&str> = version
            .split(['.', '-', '+'])
            .take(3)
            .chain(std::iter::repeat("0"))
            .take(4)
            .collect();
        let comma = numbers.join(",");
        let dotted = numbers.join(".");
        embed_resource::compile(
            "resources.rc",
            [
                format!("RTM_VERSION_COMMA={comma}"),
                format!("RTM_VERSION_STR=\"{dotted}\""),
            ],
        )
        .manifest_required()
        .expect("failed to embed the RustTaskManager version resource");
    }
}
