use std::{fs, io, path::Path};

fn hash_path(path: &Path, hash: &mut blake3::Hasher) -> io::Result<()> {
    if path.is_dir() {
        let mut children = fs::read_dir(path)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()?;
        children.sort();
        for child in children {
            hash_path(&child, hash)?;
        }
    } else {
        let name = path.to_string_lossy().replace('\\', "/");
        hash.update(name.as_bytes()).update(&[0]);
        hash.update(blake3::hash(&fs::read(path)?).as_bytes());
    }
    Ok(())
}

fn identify(name: &str, paths: &[&str]) -> io::Result<()> {
    let mut hash = blake3::Hasher::new();
    for path in paths {
        println!("cargo:rerun-if-changed={path}");
        hash_path(Path::new(path), &mut hash)?;
    }
    println!("cargo:rustc-env={name}={}", hash.finalize());
    Ok(())
}

fn main() -> io::Result<()> {
    identify(
        "SLINKER_PARSER",
        &["src/syntax", "../../vendor/oak", "../../Cargo.lock"],
    )?;
    identify(
        "SLINKER_INSPECTOR",
        &[
            "src/package",
            "src/worker",
            "../slinker-r-worker/src",
            "../../Cargo.lock",
        ],
    )
}
