//! Build script for the Windows desktop shell.
//!
//! Generates an application icon and embeds a Windows manifest declaring
//! High-DPI awareness (PerMonitorV2 with System fallback) plus supported OS
//! compatibility entries.

use std::fs;
use std::path::PathBuf;

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="com.conimade.coni-pdf-to-epub" version="0.1.0.0" processorArchitecture="*"/>
  <description>coni-pdf-to-epub-converter</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>
"#;

/// Generate a 32x32 32bpp RGBA icon: rounded blue tile with a white book glyph.
fn build_icon() -> Vec<u8> {
    const SIZE: usize = 32;
    let mut pixels = vec![0u8; SIZE * SIZE * 4];
    let set = |pixels: &mut Vec<u8>, x: usize, y: usize, r: u8, g: u8, b: u8, a: u8| {
        let i = (y * SIZE + x) * 4;
        pixels[i] = r;
        pixels[i + 1] = g;
        pixels[i + 2] = b;
        pixels[i + 3] = a;
    };
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Rounded square mask.
            let c = 8.0f32;
            let dx = (fx - c).abs() - (16.0 - c);
            let dy = (fy - c).abs() - (16.0 - c);
            let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt()
                + dx.max(dy).min(0.0);
            if outside > 16.0 {
                continue;
            }
            // Blue vertical gradient.
            let t = y as f32 / (SIZE as f32 - 1.0);
            let r = (37.0 + (59.0 - 37.0) * t) as u8;
            let g = (99.0 + (130.0 - 99.0) * t) as u8;
            let b = (235.0 + (246.0 - 235.0) * t) as u8;
            set(&mut pixels, x, y, r, g, b, 255);
        }
    }
    // White book: two page columns with three text lines each.
    let white = (255u8, 255u8, 255u8);
    for y in 8..24 {
        for x in 7..15 {
            if x != 14 && !(y == 11 || y == 15 || y == 19) {
                continue;
            }
            if y == 8 || y == 23 || x == 7 || ((11..=15).contains(&x) && (10..=21).contains(&y)) {
                // outline of left page
                let i = (y * SIZE + x) * 4;
                pixels[i] = white.0;
                pixels[i + 1] = white.1;
                pixels[i + 2] = white.2;
                pixels[i + 3] = 255;
            }
        }
    }
    for y in 8..24 {
        for x in 17..25 {
            if y == 8 || y == 23 || x == 24 || ((16..=20).contains(&x) && (10..=21).contains(&y)) {
                let i = (y * SIZE + x) * 4;
                pixels[i] = white.0;
                pixels[i + 1] = white.1;
                pixels[i + 2] = white.2;
                pixels[i + 3] = 255;
            }
        }
    }

    // ICO container: header (6) + 1 entry (16) + BITMAPINFOHEADER (40) + XOR + AND.
    let xor_len = SIZE * SIZE * 4;
    let and_len = SIZE * SIZE / 8;
    let image_len = 40 + xor_len + and_len;
    let mut ico = Vec::with_capacity(22 + image_len);
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    // ICONDIRENTRY
    ico.push(SIZE as u8);
    ico.push(SIZE as u8);
    ico.push(0); // colors
    ico.push(0); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bpp
    ico.extend_from_slice(&(image_len as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes());
    // BITMAPINFOHEADER (height doubled for XOR + AND masks)
    ico.extend_from_slice(&40u32.to_le_bytes());
    ico.extend_from_slice(&(SIZE as i32).to_le_bytes());
    ico.extend_from_slice(&((SIZE * 2) as i32).to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&32u16.to_le_bytes());
    ico.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    ico.extend_from_slice(&((xor_len + and_len) as u32).to_le_bytes());
    ico.extend_from_slice(&0i32.to_le_bytes());
    ico.extend_from_slice(&0i32.to_le_bytes());
    ico.extend_from_slice(&0u32.to_le_bytes());
    ico.extend_from_slice(&0u32.to_le_bytes());
    // XOR pixels bottom-up, BGRA
    for y in (0..SIZE).rev() {
        for x in 0..SIZE {
            let i = (y * SIZE + x) * 4;
            ico.push(pixels[i + 2]);
            ico.push(pixels[i + 1]);
            ico.push(pixels[i]);
            ico.push(pixels[i + 3]);
        }
    }
    // AND mask: all zeros (opaque icon).
    ico.extend(std::iter::repeat_n(0u8, and_len));
    ico
}

fn main() {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest_path = out_dir.join("app.manifest");
    fs::write(&manifest_path, MANIFEST).expect("write manifest");
    let icon_path = out_dir.join("app.ico");
    fs::write(&icon_path, build_icon()).expect("write icon");

    println!("cargo:rerun-if-changed=build.rs");
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if env == "msvc" {
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTINPUT:{}",
            manifest_path.display()
        );
        // Optional: attach icon as the executable's resource icon when the
        // linker supports .res embedding through rc.exe is unavailable here;
        // the runtime window loads the generated icon directly instead.
    }
}
