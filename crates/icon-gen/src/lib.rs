use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

/// Vector SVG for the "BT Bridge" Hi-Res Node app icon:
/// deep slate Fluent squircle, cyan/teal chevron bridge brackets, and 3-bar audio core.
pub fn build_svg(connected: bool) -> String {
    let badge = if connected {
        r##"
  <circle cx="212" cy="44" r="22" fill="#10B981" stroke="#0F172A" stroke-width="8"/>"##
    } else {
        ""
    };

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256">
  <defs>
    <linearGradient id="bg" x1="28" y1="16" x2="228" y2="240" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#0F172A"/>
      <stop offset="100%" stop-color="#1E293B"/>
    </linearGradient>
    <linearGradient id="accent" x1="48" y1="56" x2="208" y2="200" gradientUnits="userSpaceOnUse">
      <stop offset="0%" stop-color="#38BDF8"/>
      <stop offset="100%" stop-color="#2DD4BF"/>
    </linearGradient>
  </defs>
  <rect x="10" y="10" width="236" height="236" rx="58" fill="url(#bg)"/>
  <rect x="12.5" y="12.5" width="231" height="231" rx="55.5" fill="none" stroke="url(#accent)" stroke-opacity="0.65" stroke-width="5"/>
  <!-- Left & right geometric bridge chevrons -->
  <path d="M82 74 L44 128 L82 182" fill="none" stroke="url(#accent)" stroke-width="18" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="M174 74 L212 128 L174 182" fill="none" stroke="url(#accent)" stroke-width="18" stroke-linecap="round" stroke-linejoin="round"/>
  <!-- Centered 3-bar hi-res audio core -->
  <rect x="93" y="104" width="16" height="48" rx="8" fill="#FFFFFF"/>
  <rect x="120" y="76" width="16" height="104" rx="8" fill="url(#accent)"/>
  <rect x="147" y="104" width="16" height="48" rx="8" fill="#FFFFFF"/>{badge}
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

    // Unpremultiply tiny-skia premultiplied RGBA to straight RGBA for PNG/ICO output.
    let mut rgba = pixmap.take();
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            px[0] = ((px[0] as u32 * 255) / a).min(255) as u8;
            px[1] = ((px[1] as u32 * 255) / a).min(255) as u8;
            px[2] = ((px[2] as u32 * 255) / a).min(255) as u8;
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
    fn rendered_icon_has_hi_res_node_colors() {
        let rgba = render_svg_rgba(&build_svg(false), 64).expect("render");
        assert_eq!(rgba.len(), 64 * 64 * 4);
        let mut non_empty = 0usize;
        let mut has_cyan_accent = false;
        for px in rgba.chunks_exact(4) {
            if px[3] > 0 {
                non_empty += 1;
                if px[2] > px[0].saturating_add(40) && px[1] > 140 {
                    has_cyan_accent = true;
                }
            }
        }
        assert!(non_empty > 500);
        assert!(has_cyan_accent);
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
