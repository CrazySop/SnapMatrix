use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[path = "src/icon.rs"]
mod icon;

fn ico() -> Vec<u8> {
    let sizes = [16u32, 32, 48];
    let mut bytes = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut images = Vec::new();
    for size in sizes {
        let offset = images.len();
        let stride = size.div_ceil(32) * 4;
        // BITMAPINFOHEADER. Height covers both the XOR bitmap and the AND mask.
        for word in [
            40,
            size,
            2 * size,
            1 | (32 << 16),
            0,
            size * size * 4,
            0,
            0,
            0,
            0,
        ] {
            images.extend(word.to_le_bytes());
        }
        let pixels = icon::pixels(size);
        let rows = pixels.chunks_exact((size * 4) as usize).rev();
        for row in rows.clone() {
            images.extend(row);
        }
        for row in rows {
            let mut mask = vec![0u8; stride as usize];
            for (x, px) in row.chunks_exact(4).enumerate() {
                if px[3] == 0 {
                    mask[x / 8] |= 0x80 >> (x % 8);
                }
            }
            images.extend(mask);
        }
        bytes.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        bytes.extend(((images.len() - offset) as u32).to_le_bytes());
        bytes.extend(((6 + sizes.len() * 16 + offset) as u32).to_le_bytes());
    }
    bytes.extend(images);
    bytes
}

fn resource_compiler() -> Option<PathBuf> {
    if let Some(path) = env::var_os("PATH") {
        if let Some(rc) = env::split_paths(&path)
            .map(|dir| dir.join("rc.exe"))
            .find(|p| p.is_file())
        {
            return Some(rc);
        }
    }
    let kits = env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"))
        .join(r"Windows Kits\10\bin");
    fs::read_dir(kits)
        .ok()?
        .flatten()
        .map(|entry| entry.path().join(r"x64\rc.exe"))
        .filter(|p| p.is_file())
        .max()
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-env-changed=PATH");
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(dir.join("snapmatrix.ico"), ico()).unwrap();
    fs::write(
        dir.join("snapmatrix.rc"),
        r#"1 ICON "snapmatrix.ico"
#define VS_VERSION_INFO 1
VS_VERSION_INFO VERSIONINFO
 FILEVERSION 0,3,0,0
 PRODUCTVERSION 0,3,0,0
 FILEOS 0x40004
 FILETYPE 1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "SnapMatrix\0"
            VALUE "FileDescription", "SnapMatrix Screenshot & Office Pipeline\0"
            VALUE "FileVersion", "0.3.0\0"
            VALUE "ProductName", "SnapMatrix\0"
            VALUE "ProductVersion", "0.3.0\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#,
    )
    .unwrap();

    if !cfg!(windows) || !env::var("TARGET").is_ok_and(|t| t.ends_with("windows-msvc")) {
        return;
    }
    // Opt in to themed native controls without requiring an external manifest.
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'");
    let Some(rc) = resource_compiler() else {
        return;
    };
    let status = Command::new(rc)
        .current_dir(&dir)
        .args(["/nologo", "/fo", "snapmatrix.res", "snapmatrix.rc"])
        .status()
        .expect("could not start the Windows resource compiler");
    assert!(status.success(), "rc.exe failed to compile snapmatrix.rc");
    println!(
        "cargo:rustc-link-arg-bins={}",
        dir.join("snapmatrix.res").display()
    );
}
