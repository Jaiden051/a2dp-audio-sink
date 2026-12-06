use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let assets_dir = workspace_root.join("assets");

    if !assets_dir.join("icon.ico").exists() || !assets_dir.join("icon_connected.ico").exists() {
        icon_gen::generate_all_assets(&assets_dir).expect("failed to generate icons");
    }

    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=third_party/freeaptx/freeaptx.c");
    println!("cargo:rerun-if-changed=third_party/freeaptx/freeaptx.h");
    println!("cargo:rerun-if-changed={}", assets_dir.join("icon.ico").display());
    println!(
        "cargo:rerun-if-changed={}",
        assets_dir.join("icon_connected.ico").display()
    );

    cc::Build::new()
        .file("third_party/freeaptx/freeaptx.c")
        .include("third_party/freeaptx")
        .warnings(false)
        .compile("freeaptx");

    embed_resource::compile("app.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
