use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::process::ExitCode;

#[derive(Serialize)]
struct DigestInfo<'a> {
    version: &'a str,
    size: u64,
    sha256: String,
}

fn print_digest() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut file = std::fs::File::open(exe)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut size = 0_u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size = size
            .checked_add(read as u64)
            .ok_or_else(|| io::Error::other("executable size overflow"))?;
        hasher.update(&buffer[..read]);
    }
    let info = DigestInfo {
        version: env!("CARGO_PKG_VERSION"),
        size,
        sha256: hex::encode(hasher.finalize()),
    };
    println!(
        "{}",
        serde_json::to_string(&info).map_err(io::Error::other)?
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            ssh_proxy_agent::logging::error(&error.to_string());
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("--version") => {
            ssh_proxy_agent::logging::info(&format!(
                "ssh-proxy-agent {}",
                env!("CARGO_PKG_VERSION")
            ));
            Ok(())
        }
        Some("--help" | "-h") => io::stdout().write_all(
            concat!(
                "SSH Proxy relay agent\n\n",
                "Usage: ssh-proxy-agent <COMMAND>\n\n",
                "Commands:\n",
                "    stdio   Run the framed control transport on stdio\n",
                "    digest  Print agent version, size, and SHA-256 JSON\n\n",
                "Options:\n",
                "    -h, --help  Print help\n",
                "    --version   Print version\n",
            )
            .as_bytes(),
        ),
        Some("digest") => print_digest(),
        Some("stdio") => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let result = runtime.block_on(ssh_proxy_agent::run_stdio());
            // The standard input worker can still be parked in the SSH pipe.
            runtime.shutdown_background();
            result
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid arguments\n    Usage  ssh-proxy-agent stdio | digest | --version",
        )),
    }
}
