//! 构建期自动把 `web/static` 下已编译的 Vue 3 前端静态文件嵌入二进制。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect(root: &Path, cur: &Path, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(cur) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            collect(root, &p, out);
        } else if p.is_file()
            && let Ok(rel) = p.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let static_dir = manifest_dir
        .join("../../../web/static")
        .canonicalize()
        .unwrap_or_else(|_| manifest_dir.join("../../../web/static"));
    println!("cargo:rerun-if-changed={}", static_dir.display());

    let mut files = Vec::new();
    if static_dir.is_dir() {
        collect(&static_dir, &static_dir, &mut files);
        files.sort();
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let mut code = String::from(
        "pub fn embedded_static_file(rel: &str) -> Option<&'static [u8]> {\n    match rel {\n",
    );
    for rel in files {
        let full = static_dir.join(&rel);
        let full_escaped = full.to_string_lossy().replace('\\', "\\\\");
        code.push_str(&format!(
            "        \"{rel}\" => Some(include_bytes!(\"{full_escaped}\")),\n"
        ));
    }
    code.push_str("        _ => None,\n    }\n}\n");
    fs::write(out_dir.join("embedded_static.rs"), code).expect("write embedded_static.rs");
}
