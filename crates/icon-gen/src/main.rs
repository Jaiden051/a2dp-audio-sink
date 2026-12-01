use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("assets"));
    icon_gen::generate_all_assets(&out_dir)?;
    println!("Generated monochrome icons in {}", out_dir.display());
    Ok(())
}
