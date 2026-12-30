//! Embeds the icon, the manifest (per-monitor DPI) and the name Windows
//! shows for the exe.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=res");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("res");
    let res = |f: &str| dir.join(f).display().to_string().replace('\\', "\\\\");
    let ver: Vec<u16> = env!("CARGO_PKG_VERSION").split('.').map(|v| v.parse().unwrap_or(0)).collect();
    let v = |i: usize| ver.get(i).copied().unwrap_or(0);
    let (a, b, c) = (v(0), v(1), v(2));
    let rc = format!(
        "1 ICON \"{}\"\n1 24 \"{}\"\n\
         1 VERSIONINFO\nFILEVERSION {a},{b},{c},0\nPRODUCTVERSION {a},{b},{c},0\nFILEOS 0x40004\nFILETYPE 0x1\n\
         BEGIN\n BLOCK \"StringFileInfo\"\n BEGIN\n  BLOCK \"040904b0\"\n  BEGIN\n\
         \x20  VALUE \"FileDescription\", \"OpenOSV Viewer\"\n   VALUE \"ProductName\", \"OpenOSV Extras\"\n\
         \x20  VALUE \"FileVersion\", \"{a}.{b}.{c}\"\n   VALUE \"ProductVersion\", \"{a}.{b}.{c}\"\n\
         \x20 END\n END\n BLOCK \"VarFileInfo\"\n BEGIN\n  VALUE \"Translation\", 0x409, 1200\n END\nEND\n",
        res("app.ico"),
        res("app.manifest"),
    );
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("viewer.rc");
    std::fs::write(&out, rc).unwrap();
    embed_resource::compile(&out, embed_resource::NONE).manifest_optional().unwrap();
}
