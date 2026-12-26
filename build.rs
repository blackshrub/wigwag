//! Puts the files of the dashboard into the program. `web/dist` is made by `pnpm build` in `web`. Without it the program
//! still builds, and its dashboard says how to make them.

use std::fmt::Write;
use std::path::{Path, PathBuf};

fn files(folder: &Path, into: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() { files(&path, into) } else { into.push(path) }
    }
}

fn main() {
    let dist = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("web/dist");
    // Cargo looks again only at what is there. An empty folder is enough for it to notice the files later.
    let _ = std::fs::create_dir_all(&dist);
    println!("cargo:rerun-if-changed=web/dist");
    let mut all = Vec::new();
    files(&dist, &mut all);
    all.sort();
    let mut out = String::from("&[");
    for path in all.iter().filter(|p| !matches!(p.extension().and_then(|e| e.to_str()), Some("br" | "gz"))) {
        let name = path.strip_prefix(&dist).unwrap().to_string_lossy().replace('\\', "/");
        let packed = |end: &str| {
            let packed = PathBuf::from(format!("{}.{end}", path.display()));
            if packed.exists() { format!("Some(include_bytes!({packed:?}))") } else { "None".into() }
        };
        let (br, gzip) = (packed("br"), packed("gz"));
        write!(out, "File {{ name: {name:?}, plain: include_bytes!({path:?}), br: {br}, gzip: {gzip} }},").unwrap();
    }
    out.push(']');
    let to = Path::new(&std::env::var("OUT_DIR").unwrap()).join("web.rs");
    std::fs::write(to, out).unwrap();
}
