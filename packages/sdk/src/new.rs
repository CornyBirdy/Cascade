//! `cascade-pkg new`: a package folder from a template, ready to build:
//! package.json, Cargo.toml, src/main.rs, a README, a .gitignore, a GitHub
//! workflow that publishes releases, and AGENTS.md (the AI prompt, so an AI
//! coding tool opened in the folder knows how Cascade packages work).

use std::path::{Path, PathBuf};

use crate::Args;

/// What kit is, from a project made outside this repo: the beta branch on GitHub.
const KIT_GIT: &str =
    r#"kit = { package = "cascade-kit", git = "https://github.com/CornyBirdy/Cascade", branch = "beta" }"#;
const WINDOWS_SYS: &str = r#"windows-sys = { version = "0.59", features = ["Win32_Foundation", "Win32_Graphics_Gdi", "Win32_System_LibraryLoader", "Win32_UI_WindowsAndMessaging"] }"#;

/// A template: its name, package.json, main.rs, and whether it uses kit.
struct Template {
    kind: &'static str,
    manifest: &'static str,
    main: &'static str,
    kit: bool,
}

const TEMPLATES: &[Template] = &[
    Template {
        kind: "widget",
        manifest: include_str!("../templates/widget/package.json"),
        main: include_str!("../templates/widget/main.rs"),
        kit: true,
    },
    Template {
        kind: "background",
        manifest: include_str!("../templates/background/package.json"),
        main: include_str!("../templates/background/main.rs"),
        kit: true,
    },
    Template {
        kind: "window",
        manifest: include_str!("../templates/window/package.json"),
        main: include_str!("../templates/window/main.rs"),
        kit: false,
    },
];

const CARGO: &str = include_str!("../templates/common/Cargo.toml.tmpl");
const GITIGNORE: &str = include_str!("../templates/common/gitignore");
const RELEASE: &str = include_str!("../templates/common/release.yml");
const README: &str = include_str!("../templates/common/README.md");

/// "sticky-notes" as a name: "Sticky notes".
fn name_from(id: &str) -> String {
    let words = id.replace('-', " ");
    let mut c = words.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// The files of a new package, as (path in the folder, text).
pub fn files(id: &str, name: &str, kind: &str, kit: Option<&str>, repo: &str) -> Result<Vec<(String, String)>, String> {
    let t = TEMPLATES.iter().find(|t| t.kind == kind).ok_or_else(|| {
        let kinds: Vec<&str> = TEMPLATES.iter().map(|t| t.kind).collect();
        format!("\"{kind}\" isn't a template ({})", kinds.join(", "))
    })?;
    let deps = if t.kit {
        match kit {
            Some(path) => format!(r#"kit = {{ package = "cascade-kit", path = "{}" }}"#, path.replace('\\', "/")),
            None => KIT_GIT.to_string(),
        }
    } else {
        WINDOWS_SYS.to_string()
    };
    // Inside a JSON string: quoted, then the outer quotes taken off.
    let json = |s: &str| {
        let q = serde_json::to_string(s).unwrap_or_default();
        q[1..q.len() - 1].to_string()
    };
    let fill = |s: &str, in_json: bool| {
        let (n, r) = if in_json { (json(name), json(repo)) } else { (name.to_string(), repo.to_string()) };
        s.replace("__ID__", id)
            .replace("__NAME__", &n)
            .replace("__REPO__", &r)
            .replace("__KIND__", kind)
            .replace("__PUBLISHER__", "")
            .replace("__DEPS__", &deps)
    };
    // An empty publisher isn't worth a line.
    let manifest: String = fill(t.manifest, true)
        .lines()
        .filter(|l| !l.contains("\"publisher\": \"\""))
        .map(|l| format!("{l}\n"))
        .collect();
    Ok(vec![
        ("package.json".into(), manifest),
        ("Cargo.toml".into(), fill(CARGO, false)),
        ("src/main.rs".into(), fill(t.main, false)),
        (".gitignore".into(), GITIGNORE.to_string()),
        (".github/workflows/release.yml".into(), fill(RELEASE, false)),
        ("README.md".into(), fill(README, false)),
        ("AGENTS.md".into(), crate::PROMPT.to_string()),
    ])
}

pub fn run(args: &Args) -> Result<(), String> {
    let id = args.words.get(1).ok_or("new needs an id, such as: cascade-pkg new my-widget")?;
    if !cascade_manifest::valid_id(id) {
        return Err(format!("\"{id}\" isn't a package id: lower-case letters, digits and -"));
    }
    let name = args.value("name").map(String::from).unwrap_or_else(|| name_from(id));
    let kind = args.value("kind").unwrap_or("widget");
    let repo = args.value("repo").map(String::from).unwrap_or_else(|| format!("your-github-name/{id}"));
    let kit = match args.value("kit") {
        Some(k) => Some(crate::project::plain(&Path::new(k).canonicalize().map_err(|e| format!("--kit {k}: {e}"))?)),
        None => None,
    };
    let dir = PathBuf::from(id);
    if dir.exists() {
        return Err(format!("{} is already there", dir.display()));
    }
    let list = files(id, &name, kind, kit.as_deref().map(|k| k.to_str().unwrap_or_default()), &repo)?;
    for (rel, text) in &list {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!("ok: made {name} ({kind}) in .\\{id}\\");
    println!();
    println!("  cd {id}");
    println!("  cascade-pkg dev      try it against a pretend Cascade");
    println!("  cascade-pkg link     load it into Cascade itself");
    println!("  cascade-pkg pack     zip it for a release");
    if args.value("repo").is_none() {
        println!();
        println!("Put your GitHub repo in package.json's \"source\" before you publish (or pass --repo owner/name).");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_template_makes_a_good_package() {
        for t in TEMPLATES {
            let files = files("my-thing", "My \"thing\"", t.kind, None, "me/my-thing").unwrap();
            let manifest = &files.iter().find(|(p, _)| p == "package.json").unwrap().1;
            let m = cascade_manifest::Manifest::parse(manifest).unwrap_or_else(|e| panic!("{}: {e}", t.kind));
            assert_eq!(m.id, "my-thing");
            assert_eq!(m.name, "My \"thing\"");
            assert_eq!(m.entry, "my-thing.exe");
            assert!(cascade_manifest::lint(&m).is_empty(), "{}: {:?}", t.kind, cascade_manifest::lint(&m));
            for (path, text) in &files {
                assert!(!text.contains("__"), "{} {path} has a placeholder left", t.kind);
            }
        }
        assert!(files("x", "X", "nope", None, "a/b").is_err());
        assert_eq!(name_from("sticky-notes"), "Sticky notes");
    }
}
