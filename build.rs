fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/windows.rc");
        println!("cargo:rerun-if-changed=assets/hosts-manager.ico");
        println!("cargo:rerun-if-changed=assets/paused.ico");
        embed_resource::compile_for(
            "assets/windows.rc",
            ["hosts-manager"],
            embed_resource::ParamsIncludeDirs(&["assets"]),
        )
        .manifest_required()
        .expect("Windows icon resources are required");
    }
}
