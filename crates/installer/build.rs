use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=installer.rc");
    println!("cargo:rerun-if-changed=installer.manifest");
    println!("cargo:rerun-if-env-changed=SINK_BUNDLE_DIR");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let bundle_dir = env::var_os("SINK_BUNDLE_DIR").map(PathBuf::from);

    let copy_or_stub = |filename: &str, dest_name: &str| {
        let dest = out_dir.join(dest_name);
        if let Some(ref dir) = bundle_dir {
            let src = dir.join(filename);
            if src.exists() {
                fs::copy(&src, &dest).expect("copy bundled asset");
                println!("cargo:rerun-if-changed={}", src.display());
                return;
            }
        }
        // Fallback stub during `cargo check` / `cargo test` before release bundle
        fs::write(&dest, b"PLACEHOLDER_STUB").expect("write stub");
    };

    copy_or_stub("a2dp-audio-sink.exe", "bundled_app.exe");
    copy_or_stub("app-bundle.zip", "bundled_app.zip");
    copy_or_stub("a2dp-audio-sink-sparse.msix", "bundled_sparse.msix");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let icon_src = workspace_root.join("assets").join("icon.ico");
    let icon_dest = out_dir.join("bundled_icon.ico");
    if icon_src.exists() {
        fs::copy(&icon_src, &icon_dest).expect("copy icon.ico");
    } else {
        fs::write(&icon_dest, b"").expect("write stub icon");
    }
    let icon_png_src = workspace_root.join("assets").join("icon.png");
    let icon_png_dest = out_dir.join("bundled_icon.png");
    if icon_png_src.exists() {
        fs::copy(&icon_png_src, &icon_png_dest).expect("copy icon.png");
    } else {
        fs::write(&icon_png_dest, b"").expect("write stub icon png");
    }
    let manifest_src = workspace_root.join("packaging").join("AppxManifest.xml");
    let manifest_dest = out_dir.join("bundled_manifest.xml");
    if manifest_src.exists() {
        fs::copy(&manifest_src, &manifest_dest).expect("copy AppxManifest.xml");
    } else {
        fs::write(&manifest_dest, b"").expect("write stub manifest");
    }

    embed_resource::compile("installer.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
