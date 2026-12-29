use std::{env, fs, path::PathBuf};

fn main() {
    // rust-i18n's macro reads catalogs without emitting Rust file dependencies.
    // Cargo's rerun directive alone is not enough for rustc wrappers such as
    // sccache: explicitly include every source so their cache keys change too.
    println!("cargo:rerun-if-changed=locales");
    let directory = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("locales");
    let mut sources: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "yml"))
        .collect();
    sources.sort();
    let mut dependency = String::from("const _: &[&str] = &[\n");
    for source in sources {
        dependency.push_str(&format!(
            "    include_str!({:?}),\n",
            source.to_str().unwrap()
        ));
    }
    dependency.push_str("];\n");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("catalog_sources.rs");
    fs::write(output, dependency).unwrap();
}
