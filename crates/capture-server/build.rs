//! Lists the built console, `console/dist`, for the binary to hold.
//!
//! The crate builds without it, and then serves a page that says how to
//! build it: Rust work needs no Node.

use std::fmt::Write;
use std::path::{Path, PathBuf};

fn main() {
    let dist = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../console/dist");
    // git tracks a placeholder in it, so the folder is there to watch
    println!("cargo::rerun-if-changed={}", dist.display());
    println!("cargo::rerun-if-changed=build.rs");
    let mut files = Vec::new();
    if dist.is_dir() {
        list(&dist, &mut files);
    }
    files.sort();
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).to_path_buf();
    let mut text = String::from("&[\n");
    for (index, file) in files.into_iter().enumerate() {
        let name = file.strip_prefix(&dist).unwrap();
        let name = name.to_str().unwrap().replace('\\', "/");
        let Some(content_type) = content_type(&name) else {
            continue;
        };
        // Vite removes old hashed files during a rebuild. Keep the exact
        // assets we listed until rustc and rustdoc have both embedded them.
        let path = out.join(format!("console-{index}.bin"));
        std::fs::copy(file, &path).unwrap();
        writeln!(
            text,
            "({name:?}, {content_type:?}, include_bytes!({path:?}) as &[u8]),"
        )
        .unwrap();
    }
    text.push(']');
    std::fs::write(out.join("console.rs"), text).unwrap();
}

fn list(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            list(&path, files);
        } else {
            files.push(path);
        }
    }
}

/// The kinds of file the console builds. None: not for the binary, as the
/// placeholder is.
fn content_type(name: &str) -> Option<&'static str> {
    Some(match name.rsplit_once('.')?.1 {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "woff2" => "font/woff2",
        "gitkeep" => return None,
        _ => panic!("{name}: add its content type to capture-server's build.rs"),
    })
}
