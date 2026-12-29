//! `cascade-pkg check`: what Cascade's Install would say about the package
//! (the same code: the cascade-manifest crate), and warnings on top.

use std::path::Path;

use crate::project;

/// Problems and warnings about the folder, without printing: (errors, warnings).
pub fn findings(dir: &Path) -> Result<(project::Project, Vec<String>), String> {
    let p = project::open(dir)?;
    let mut warn = cascade_manifest::lint(&p.m);
    if p.cargo {
        let stem = Path::new(&p.m.entry).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(name) = project::cargo_name(&p.dir) {
            if name != stem {
                warn.push(format!(
                    "Cargo.toml builds {name}.exe but entry is \"{}\": make them the same name",
                    p.m.entry
                ));
            }
        }
        if p.m.entry.contains(['\\', '/']) {
            warn.push(
                "entry is in a subfolder: pack puts the built exe there, which is fine, but check it's meant".into(),
            );
        }
    } else if !p.dir.join(&p.m.entry).is_file() {
        return Err(format!("{} isn't in the folder (Install would turn it down)", p.m.entry));
    }
    Ok((p, warn))
}

pub fn run(dir: &Path) -> Result<(), String> {
    let (p, warn) = findings(dir)?;
    for w in &warn {
        println!("warning: {w}");
    }
    let kinds: Vec<String> = [
        (p.m.host.is_some(), "runs in the background".to_string()),
        (!p.m.widgets.is_empty(), format!("{} widget card(s)", p.m.widgets.len())),
        (!p.m.start.is_empty(), format!("{} Start entr(ies)", p.m.start.len())),
        (!p.m.options.is_empty(), format!("{} option(s)", p.m.options.len())),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, s)| s)
    .collect();
    println!(
        "ok: {} {} ({}) reads as a Cascade package{}{}",
        p.m.name,
        p.m.version,
        p.m.id,
        if kinds.is_empty() { String::new() } else { format!(": {}", kinds.join(", ")) },
        if warn.is_empty() { String::new() } else { format!(", with {} warning(s)", warn.len()) }
    );
    Ok(())
}
