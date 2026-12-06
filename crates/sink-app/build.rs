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
    println!("cargo:rerun-if-changed=third_party/libldacdec");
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

    cc::Build::new()
        .file("third_party/libldacdec/libldacdec.c")
        .file("third_party/libldacdec/bit_allocation.c")
        .file("third_party/libldacdec/bit_reader.c")
        .file("third_party/libldacdec/huffCodes.c")
        .file("third_party/libldacdec/imdct.c")
        .file("third_party/libldacdec/spectrum.c")
        .file("third_party/libldacdec/utility.c")
        .file("third_party/libldacdec/ldac_shim.c")
        .include("third_party/libldacdec")
        .warnings(false)
        .compile("ldacdec");

    embed_resource::compile("app.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
