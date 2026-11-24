//! Reproducible implementation identity; never reads data directories or credentials.
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}
fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!("cargo:rerun-if-changed=build.rs");
    let mut paths = vec![
        PathBuf::from("Cargo.toml"),
        PathBuf::from("Cargo.lock"),
        PathBuf::from("build.rs"),
    ];
    files(Path::new("src"), &mut paths);
    paths.sort();
    let credit = std::env::var_os("CARGO_FEATURE_VERTICAL_CREDIT").is_some();
    let mut hash = Sha256::new();
    hash.update(if credit {
        b"credit".as_slice()
    } else {
        b"generic".as_slice()
    });
    for path in paths {
        if !credit && path.starts_with("src/verticals/credit") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        hash.update(path.to_string_lossy().as_bytes());
        hash.update([0]);
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    println!(
        "cargo:rustc-env=AF_IMPLEMENTATION_DIGEST=sha256:{:x}",
        hash.finalize()
    );
}
