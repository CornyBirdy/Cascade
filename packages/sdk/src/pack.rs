//! `cascade-pkg pack`: a release build zipped the way Install takes it:
//! package.json and the entry at the top (the entry at its own relative
//! path), plus an `assets` folder if there is one. The zip is read back and
//! checked with the same code Install uses before it says it's done.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::project;

pub fn run(dir: &Path, build: bool) -> Result<(), String> {
    let (p, warn) = crate::check::findings(dir)?;
    for w in &warn {
        println!("warning: {w}");
    }
    if build {
        project::build(&p, true)?;
    }
    let exe = project::exe(&p, true);
    if !exe.is_file() {
        return Err(format!("{} isn't there. Build it first (or leave out --no-build)", exe.display()));
    }
    let name =
        p.m.source
            .as_ref()
            .map(|s| s.asset.clone())
            .filter(|a| a.ends_with(".zip"))
            .unwrap_or(format!("{}.zip", p.m.id));
    let out = p.dir.join("dist").join(&name);
    std::fs::create_dir_all(p.dir.join("dist")).map_err(|e| e.to_string())?;
    let mut files: Vec<(String, PathBuf)> =
        vec![("package.json".into(), p.dir.join("package.json")), (p.m.entry.replace('\\', "/"), exe)];
    let assets = p.dir.join("assets");
    if assets.is_dir() {
        walk(&assets, "assets", &mut files);
    }
    write_zip(&out, &files)?;
    verify(&out)?;
    let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    println!("ok: {} ({} KB, {} file(s))", out.display(), size.div_ceil(1024), files.len());
    match &p.m.source {
        Some(s) => println!(
            "Publish it: make a release on github.com/{} tagged v{} and attach {name}. Cascade's Update button finds it.",
            s.github, p.m.version
        ),
        None => println!("Install it: Settings > Cascade > Features > Add your own > From a file…"),
    }
    Ok(())
}

/// Every file under `dir`, named `prefix/...` in the zip.
fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = format!("{prefix}/{}", e.file_name().to_string_lossy());
        let path = e.path();
        if path.is_dir() {
            walk(&path, &name, out);
        } else {
            out.push((name, path));
        }
    }
}

pub fn write_zip(out: &Path, files: &[(String, PathBuf)]) -> Result<(), String> {
    let f = std::fs::File::create(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut z = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, path) in files {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        z.start_file(name.as_str(), opts).map_err(|e| e.to_string())?;
        z.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    z.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// Unpacks the zip somewhere temporary and checks it as Install would.
fn verify(zip_path: &Path) -> Result<(), String> {
    let tmp = std::env::temp_dir().join(format!("cascade-pkg-verify-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let r = (|| {
        let f = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
        let mut z = zip::ZipArchive::new(f).map_err(|e| format!("the zip doesn't read back ({e})"))?;
        z.extract(&tmp).map_err(|e| format!("the zip doesn't unpack ({e})"))?;
        let root = cascade_manifest::find_root(&tmp)?;
        cascade_manifest::check_folder(&root, 0).map(|_| ())
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    r.map_err(|e| format!("The zip wouldn't install: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zips_what_install_takes() {
        let dir = std::env::temp_dir().join(format!("cascade-pkg-pack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"id":"hi","name":"Hi","version":"1.0.0","entry":"bin/hi.exe"}"#)
            .unwrap();
        std::fs::write(dir.join("built.exe"), b"MZ").unwrap();
        let zip = dir.join("hi.zip");
        write_zip(
            &zip,
            &[("package.json".into(), dir.join("package.json")), ("bin/hi.exe".into(), dir.join("built.exe"))],
        )
        .unwrap();
        assert!(verify(&zip).is_ok());
        // Without its entry it wouldn't install.
        write_zip(&zip, &[("package.json".into(), dir.join("package.json"))]).unwrap();
        assert!(verify(&zip).unwrap_err().contains("isn't in the package"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
