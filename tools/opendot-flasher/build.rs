use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name.ends_with(".map") {
            continue;
        }
        if path.is_dir() {
            walk(base, &path, out);
        } else if let Ok(relative) = path.strip_prefix(base) {
            let relative = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((relative, path));
        }
    }
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "webmanifest" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=OPENDOT_UI_DIR");
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let dir = env::var_os("OPENDOT_UI_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.join("../../web-flasher/dist/companion"));
    let mut files = Vec::new();
    if dir.join("index.html").is_file() {
        println!("cargo:rerun-if-changed={}", dir.display());
        walk(&dir, &dir, &mut files);
    }
    let mut code = String::new();
    if files.is_empty() {
        code.push_str("None");
    } else {
        code.push_str("Some(crate::serve::assets::Assets::new(vec![\n");
        for (relative, path) in &files {
            let absolute = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            let _ = writeln!(
                code,
                "crate::serve::assets::Asset {{ path: {:?}.to_owned(), bytes: std::borrow::Cow::Borrowed(include_bytes!({:?})), content_type: {:?} }},",
                relative,
                absolute.to_string_lossy(),
                content_type(relative)
            );
        }
        code.push_str("]))");
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap_or_default()).join("assets.rs");
    fs::write(out, code).expect("the asset table could not be written");
}
