use lzma_rust2::{XzOptions, XzWriter};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const BUNDLE_ENV: &str = "SSH_PROXY_AGENT_BUNDLE";
const ASSETS: [(&str, &str, &str); 3] = [
    (
        "LinuxX64",
        "linux-x86_64",
        "x86_64-unknown-linux-musl/release/ssh-proxy-agent",
    ),
    (
        "WindowsX64",
        "windows-x86_64.exe",
        "x86_64-pc-windows-msvc/release/ssh-proxy-agent.exe",
    ),
    (
        "AndroidArm64",
        "android-aarch64",
        "aarch64-linux-android/android-cli/ssh-proxy-agent",
    ),
];

fn main() {
    println!("cargo:rerun-if-env-changed={BUNDLE_ENV}");
    let project = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let source = match env::var_os(BUNDLE_ENV) {
        Some(value) if value == "none" => String::from("&[]"),
        Some(value) => bundle_source(&output, |name, _| project.join(&value).join(name)),
        None if env::var("PROFILE").as_deref() == Ok("debug") => String::from("&[]"),
        None => bundle_source(&output, |_, path| project.join("target").join(path)),
    };
    fs::write(output.join("agent_assets.rs"), source).expect("write generated relay agent assets");
}

fn bundle_source(output: &Path, asset_path: impl Fn(&str, &str) -> PathBuf) -> String {
    let mut source = String::from("&[\n");
    for (target, name, build_path) in ASSETS {
        let path = asset_path(name, build_path);
        println!("cargo:rerun-if-changed={}", path.display());
        assert!(
            path.is_file(),
            "Relay agent executable {} is missing or is not a file. Build the relay agents first or set {BUNDLE_ENV} to a directory containing the executables.",
            path.display()
        );
        let data = fs::read(&path).unwrap_or_else(|error| {
            panic!("Could not read relay agent {}: {error}", path.display());
        });
        assert!(!data.is_empty(), "Relay agent {} is empty", path.display());
        let xz = format!("{name}.xz");
        let destination = output.join(&xz);
        compress(&data, &destination).unwrap_or_else(|error| {
            panic!("Could not write {}: {error}", destination.display());
        });
        let size = data.len();
        let sha256: [u8; 32] = Sha256::digest(&data).into();
        source.push_str(&format!(
            "    ssh_proxy_core::AgentAsset {{ target: ssh_proxy_core::AgentTarget::{target}, xz: include_bytes!({xz:?}), size: {size}, sha256: {sha256:?} }},\n",
        ));
    }
    source.push_str("]\n");
    source
}

fn compress(data: &[u8], path: &Path) -> io::Result<()> {
    let output = fs::File::create(path)?;
    let mut encoder = XzWriter::new(output, XzOptions::with_preset(6))?;
    encoder.write_all(data)?;
    encoder.finish()?;
    Ok(())
}
