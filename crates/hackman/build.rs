//! Embed the editor's redistributable files. A built binary can run outside the checkout.
use std::{
    env, fs,
    path::{Path, PathBuf},
};
fn add(result: &mut String, url: &str, file: &Path) {
    let path = file.canonicalize().unwrap_or_else(|_| {
        panic!(
            "{} is missing. Run npm ci --prefix crates/hackman first.",
            file.display()
        )
    });
    println!("cargo:rerun-if-changed={}", file.display());
    result.push_str(&format!("{url:?} => Some(include_bytes!({path:?})),\n"));
}
fn tree(result: &mut String, url: &str, dir: &Path) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        let next = format!("{url}/{}", path.file_name().unwrap().to_str().unwrap());
        if path.is_dir() {
            tree(result, &next, &path);
        } else {
            add(result, &next, &path);
        }
    }
}
fn main() {
    let mut out = String::from("fn asset(path:&str)->Option<&'static [u8]>{match path{\n");
    tree(&mut out, "assets", Path::new("assets"));
    for kind in ["bpmn", "cmmn"] {
        let dir = PathBuf::from(format!("node_modules/{kind}-js"));
        for variant in ["modeler", "navigated-viewer"] {
            let name = format!("{kind}-{variant}.production.min.js");
            add(
                &mut out,
                &format!("vendor/{kind}/{name}"),
                &dir.join("dist").join(name),
            );
        }
        tree(
            &mut out,
            &format!("vendor/{kind}/assets"),
            &dir.join("dist/assets"),
        );
        add(
            &mut out,
            &format!("vendor/{kind}/LICENSE"),
            &dir.join("LICENSE"),
        );
    }
    add(
        &mut out,
        "vendor/layout.js",
        Path::new("node_modules/.studio/layout.js"),
    );
    out.push_str("_=>None}}");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("assets.rs"),
        out,
    )
    .unwrap();
}
