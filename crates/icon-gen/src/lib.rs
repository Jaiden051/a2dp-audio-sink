use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

/// Black-and-white vector SVG depicting the Bluetooth rune on the left
/// paired with a smartphone on the right displaying a beamed music note on its screen.
pub fn build_svg(connected: bool) -> String {
    let badge = if connected {
        // Monochrome high-contrast active link dot + outer ring at top-left of phone
        r##"
  <circle cx="96" cy="40" r="14" fill="#FFFFFF" stroke="#000000" stroke-width="6"/>
  <circle cx="96" cy="40" r="6" fill="#000000"/>"##
    } else {
        ""
    };

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256">
  <!-- Crisp monochrome rounded tile for visibility on both light and dark Windows taskbars -->
  <rect x="10" y="10" width="236" height="236" rx="44" fill="#FFFFFF" stroke="#000000" stroke-width="14"/>

  <!-- Left: Classic Bluetooth bind-rune (black strokes, flat monochrome) -->
  <g fill="none" stroke="#000000" stroke-width="14" stroke-linecap="round" stroke-linejoin="round">
    <polyline points="46,90 100,146 72,178 72,78 100,110 46,166"/>
  </g>

  <!-- Right: Smartphone outline with dark screen and white beamed music note -->
  <rect x="122" y="38" width="96" height="180" rx="18" fill="#FFFFFF" stroke="#000000" stroke-width="12"/>
  <!-- Earpiece speaker bar -->
  <line x1="158" y1="53" x2="182" y2="53" stroke="#000000" stroke-width="6" stroke-linecap="round"/>
  <!-- Phone screen -->
  <rect x="134" y="65" width="72" height="122" rx="6" fill="#000000"/>
  <!-- Home indicator pill -->
  <line x1="158" y1="202" x2="182" y2="202" stroke="#000000" stroke-width="6" stroke-linecap="round"/>

  <!-- Beamed music note (♫) inside phone screen -->
  <g fill="#FFFFFF" stroke="#FFFFFF" stroke-linecap="round" stroke-linejoin="round">
    <!-- Left and right stems + top beam -->
    <path d="M161 143 V103 L191 96 V136" fill="none" stroke="#FFFFFF" stroke-width="7"/>
    <polygon points="157.5,101 194.5,92.5 194.5,103 157.5,111.5" stroke="none"/>
    <!-- Left and right noteheads -->
    <ellipse cx="154" cy="146" rx="10.5" ry="8" transform="rotate(-18 154 146)" stroke="none"/>
    <ellipse cx="184" cy="139" rx="10.5" ry="8" transform="rotate(-18 184 139)" stroke="none"/>
  </g>{badge}
</svg>
"##
    )
}

fn render_svg_rgba(svg_str: &str, size: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(svg_str, &opt)?;
    let mut pixmap = tiny_skia::Pixmap::new(size, size).ok_or("failed to allocate pixmap")?;
    let sx = size as f32 / tree.size().width();
    let sy = size as f32 / tree.size().height();
    let transform = tiny_skia::Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // Enforce pure monochrome grayscale while preserving anti-aliased alpha.
    let mut rgba = pixmap.take();
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else {
            // Unpremultiply, convert luminance to strict gray, leave straight RGBA for PNG
            let r = ((px[0] as u32 * 255) / a).min(255);
            let g = ((px[1] as u32 * 255) / a).min(255);
            let b = ((px[2] as u32 * 255) / a).min(255);
            let lum = ((r * 299 + g * 587 + b * 114) / 1000) as u8;
            px[0] = lum;
            px[1] = lum;
            px[2] = lum;
        }
    }
    Ok(rgba)
}

fn encode_png(rgba: &[u8], size: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut buf, size, size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(rgba)?;
    }
    Ok(buf)
}

/// Writes an ICO container embedding PNG images at sizes [16, 24, 32, 48, 64, 128, 256].
fn write_ico(svg_str: &str, out_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let sizes: &[u32] = &[16, 24, 32, 48, 64, 128, 256];
    let mut png_blobs = Vec::with_capacity(sizes.len());
    for &s in sizes {
        let rgba = render_svg_rgba(svg_str, s)?;
        let blob = encode_png(&rgba, s)?;
        png_blobs.push((s, blob));
    }

    let file = File::create(out_path)?;
    let mut w = BufWriter::new(file);

    // ICONDIR header: reserved(2)=0, type(2)=1 (ICO), count(2)
    w.write_all(&0u16.to_le_bytes())?;
    w.write_all(&1u16.to_le_bytes())?;
    w.write_all(&(png_blobs.len() as u16).to_le_bytes())?;

    let mut offset = 6u32 + (16u32 * png_blobs.len() as u32);
    for (s, blob) in &png_blobs {
        let dim = if *s >= 256 { 0u8 } else { *s as u8 };
        w.write_all(&[dim, dim, 0, 0])?; // width, height, colorCount, reserved
        w.write_all(&1u16.to_le_bytes())?; // planes
        w.write_all(&32u16.to_le_bytes())?; // bitCount
        w.write_all(&(blob.len() as u32).to_le_bytes())?;
        w.write_all(&offset.to_le_bytes())?;
        offset += blob.len() as u32;
    }
    for (_, blob) in &png_blobs {
        w.write_all(blob)?;
    }
    w.flush()?;
    Ok(())
}

pub fn generate_all_assets(assets_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(assets_dir)?;

    let svg_idle = build_svg(false);
    let svg_conn = build_svg(true);

    fs::write(assets_dir.join("icon.svg"), &svg_idle)?;

    let png_256 = encode_png(&render_svg_rgba(&svg_idle, 256)?, 256)?;
    fs::write(assets_dir.join("icon.png"), png_256)?;

    write_ico(&svg_idle, &assets_dir.join("icon.ico"))?;
    write_ico(&svg_conn, &assets_dir.join("icon_connected.ico"))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendered_icon_is_strictly_monochrome() {
        let rgba = render_svg_rgba(&build_svg(false), 64).expect("render");
        assert_eq!(rgba.len(), 64 * 64 * 4);
        let mut non_empty = 0usize;
        for px in rgba.chunks_exact(4) {
            assert_eq!(px[0], px[1]);
            assert_eq!(px[1], px[2]);
            if px[3] > 0 {
                non_empty += 1;
            }
        }
        assert!(non_empty > 500);
    }

    #[test]
    fn generated_ico_has_seven_sizes() {
        let dir = std::env::temp_dir().join("a2dp_icon_test");
        generate_all_assets(&dir).expect("generate");
        let ico = fs::read(dir.join("icon.ico")).expect("read ico");
        let count = u16::from_le_bytes([ico[4], ico[5]]);
        assert_eq!(count, 7);
        let _ = fs::remove_dir_all(&dir);
    }
}
