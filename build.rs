use std::fs;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=resources/app.ico");

    let ico_path = Path::new("resources/app.ico");
    if !ico_path.exists() {
        if let Some(parent) = ico_path.parent() {
            fs::create_dir_all(parent).expect("failed to create resources directory");
        }
        let ico_bytes = generate_procedural_ico(&[16, 32, 48, 256]);
        fs::write(ico_path, ico_bytes).expect("failed to write resources/app.ico");
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources(ico_path);
    }
}

#[cfg(windows)]
fn embed_windows_resources(ico_path: &Path) {
    let mut res = winresource::WindowsResource::new();
    let ico_str = ico_path
        .to_str()
        .expect("resources/app.ico path must be valid UTF-8");
    res.set_icon_with_id(ico_str, "1");
    res.set("ProductName", "QuickPalette");
    res.set(
        "FileDescription",
        "QuickPalette — Native Command Palette, Clipboard Manager & BYOM AI",
    );
    res.set("OriginalFilename", "QuickPalette.exe");
    res.set("InternalName", "QuickPalette");
    res.set_manifest(APP_MANIFEST);
    res.compile()
        .expect("failed to compile Windows resource file");
}

#[cfg(not(windows))]
fn embed_windows_resources(_ico_path: &Path) {}

#[cfg(windows)]
const APP_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity
      version="1.0.0.0"
      processorArchitecture="amd64"
      name="QuickPalette.Native.App"
      type="win32" />
  <description>QuickPalette Native Command Palette</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
          type="win32"
          name="Microsoft.Windows.Common-Controls"
          version="6.0.0.0"
          processorArchitecture="amd64"
          publicKeyToken="6595b64144ccf1df"
          language="*" />
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false" />
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <!-- Windows 10 and Windows 11 -->
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}" />
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#;

/// Builds a standards-compliant multi-resolution 32-bit BGRA Windows `.ico` file
/// containing a rounded Midnight Glass badge with a luminous `#63B3ED` prompt glyph.
fn generate_procedural_ico(sizes: &[u32]) -> Vec<u8> {
    let mut payloads: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for &size in sizes {
        payloads.push((size, render_dib_icon_entry(size)));
    }

    let count = payloads.len() as u16;
    let header_size = 6usize + (payloads.len() * 16);
    let total_size = header_size + payloads.iter().map(|(_, p)| p.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total_size);

    // ICONDIR (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
    out.extend_from_slice(&count.to_le_bytes());

    // ICONDIRENTRY table (16 bytes each)
    let mut offset = header_size as u32;
    for (size, data) in &payloads {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        out.push(dim); // bWidth
        out.push(dim); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }

    for (_, data) in payloads {
        out.extend_from_slice(&data);
    }

    out
}

fn render_dib_icon_entry(size: u32) -> Vec<u8> {
    let s = size as usize;
    let xor_bytes = s * s * 4;
    let and_stride = s.div_ceil(32) * 4;
    let and_bytes = s * and_stride;

    let mut buf = Vec::with_capacity(40 + xor_bytes + and_bytes);

    // BITMAPINFOHEADER (40 bytes) — height is doubled for XOR + AND masks in ICO format
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(size as i32).to_le_bytes());
    buf.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // planes
    buf.extend_from_slice(&32u16.to_le_bytes()); // bit count
    buf.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    buf.extend_from_slice(&((xor_bytes + and_bytes) as u32).to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes()); // XPelsPerMeter
    buf.extend_from_slice(&0i32.to_le_bytes()); // YPelsPerMeter
    buf.extend_from_slice(&0u32.to_le_bytes()); // ClrUsed
    buf.extend_from_slice(&0u32.to_le_bytes()); // ClrImportant

    let mut and_mask = vec![0u8; and_bytes];
    let inv_s = 1.0 / (size as f32);

    // Bottom-up pixel rows
    for row in 0..s {
        let y_top = s - 1 - row;
        let ny = ((y_top as f32 + 0.5) * inv_s) * 2.0 - 1.0;

        for col in 0..s {
            let nx = ((col as f32 + 0.5) * inv_s) * 2.0 - 1.0;
            let (r, g, b, a) = shade_icon_pixel(nx, ny, inv_s);

            buf.push(b);
            buf.push(g);
            buf.push(r);
            buf.push(a);

            if a < 128 {
                and_mask[row * and_stride + (col / 8)] |= 0x80u8 >> (col % 8);
            }
        }
    }

    buf.extend_from_slice(&and_mask);
    buf
}

fn shade_icon_pixel(nx: f32, ny: f32, inv_s: f32) -> (u8, u8, u8, u8) {
    let aa = (inv_s * 2.4).max(0.015);

    // Outer rounded square SDF (half-extent 0.88, corner radius 0.34)
    let box_sdf = sd_rounded_box(nx, ny, 0.88, 0.88, 0.34);
    let bg_alpha = smoothstep(aa, -aa, box_sdf);
    if bg_alpha <= 0.001 {
        return (0, 0, 0, 0);
    }

    // Subtle vertical Midnight Glass gradient (#1E202B top -> #121218 bottom)
    let grad = ((ny + 1.0) * 0.5).clamp(0.0, 1.0);
    let mut r = lerp(30.0, 18.0, grad);
    let mut g = lerp(32.0, 18.0, grad);
    let mut b = lerp(43.0, 24.0, grad);

    // Specular rim border near the outer edge
    let border_band = smoothstep(0.08 + aa, 0.08 - aa, (box_sdf + 0.045).abs());
    let rim_strength = if ny < 0.0 { 0.28 } else { 0.14 };
    r = lerp(r, 120.0, border_band * rim_strength);
    g = lerp(g, 185.0, border_band * rim_strength);
    b = lerp(b, 240.0, border_band * rim_strength);

    // Prompt chevron '>' made of two diagonal capsules + underline cursor '_'
    let d_top = sd_segment(nx, ny, -0.42, -0.30, -0.04, 0.0);
    let d_bot = sd_segment(nx, ny, -0.42, 0.30, -0.04, 0.0);
    let d_bar = sd_segment(nx, ny, 0.10, 0.28, 0.46, 0.28);
    let glyph_d = d_top.min(d_bot).min(d_bar) - 0.095;

    // Soft cyan glow behind the glyph
    let glow = (-glyph_d.max(0.0) * 5.0).exp() * 0.28;
    r = lerp(r, 99.0, glow);
    g = lerp(g, 179.0, glow);
    b = lerp(b, 237.0, glow);

    // Crisp luminous accent glyph (#63B3ED -> #90CDF4 highlight)
    let glyph_alpha = smoothstep(aa, -aa, glyph_d);
    let highlight = ((1.0 - grad) * 0.35).clamp(0.0, 1.0);
    let gr = lerp(99.0, 144.0, highlight);
    let gg = lerp(179.0, 205.0, highlight);
    let gb = lerp(237.0, 244.0, highlight);

    r = lerp(r, gr, glyph_alpha);
    g = lerp(g, gg, glyph_alpha);
    b = lerp(b, gb, glyph_alpha);

    (
        r.clamp(0.0, 255.0) as u8,
        g.clamp(0.0, 255.0) as u8,
        b.clamp(0.0, 255.0) as u8,
        (bg_alpha * 255.0).clamp(0.0, 255.0) as u8,
    )
}

fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
