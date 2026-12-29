mod relay;
mod sftp;

#[cfg(unix)]
use crate::RelayShell;
use crate::install::*;
use sha2::Digest;
#[cfg(unix)]
use std::{path::Path, time::Duration};
#[cfg(unix)]
use tokio::{io::AsyncReadExt, time::timeout};

#[cfg(unix)]
#[tokio::test]
async fn local_agent_rejects_devices_and_fifo_without_a_writer() {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let directory = tempfile::tempdir().unwrap();
    let fifo = directory.path().join("agent.fifo");
    let path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    for path in [fifo.as_path(), Path::new("/dev/zero"), directory.path()] {
        let result = timeout(
            Duration::from_secs(1),
            prepare_local_agent(path, None, RelayShell::Posix),
        )
        .await
        .expect("non-regular local asset blocked installation");
        assert!(result.is_err());
    }
    let executable = directory.path().join("agent");
    std::fs::write(&executable, b"executable bytes").unwrap();
    let mut asset = prepare_local_agent(&executable, None, RelayShell::Posix)
        .await
        .unwrap();
    let mut bytes = Vec::new();
    asset.reader.read_to_end(&mut bytes).await.unwrap();
    assert_eq!(bytes, b"executable bytes");
    assert_eq!(asset.size, bytes.len() as u64);
}

#[test]
fn recognizes_tagged_and_legacy_agent_version_output() {
    assert_eq!(
        parse_agent_version("login banner\r\nssh-proxy-agent 0.9.0\r\n"),
        Some("0.9.0".into())
    );
    assert_eq!(
        parse_agent_version("login banner\r\n[I] ssh-proxy-agent 1.0.0\r\n"),
        Some("1.0.0".into())
    );
    assert_eq!(parse_agent_version("[E] ssh-proxy-agent 1.0.0"), None);
    assert_eq!(parse_agent_version("[I] ssh-proxy-agent "), None);
    assert_eq!(parse_agent_version("ssh-proxy-agent "), None);
    assert_eq!(parse_agent_version("command not found"), None);
}

#[test]
fn malformed_digest_metadata_cannot_report_an_installed_agent() {
    let hash = "a".repeat(64);
    let output = serde_json::json!({ "version": "1.0.0", "size": 42, "sha256": hash });
    assert_eq!(
        parse_agent_digest(&output.to_string()),
        Some((42, hash.clone(), "1.0.0".into()))
    );
    for version in ["", " ", "1.0\u{1b}[31m", "1.0.0 extra", &"v".repeat(129)] {
        let output = serde_json::json!({ "version": version, "size": 42, "sha256": hash });
        assert!(parse_agent_digest(&output.to_string()).is_none());
        assert!(parse_agent_version(&format!("ssh-proxy-agent {version}")).is_none());
    }
    let empty = serde_json::json!({ "version": "1.0.0", "size": 0, "sha256": hash });
    assert!(parse_agent_digest(&empty.to_string()).is_none());
}

const ORIGINAL: &[u8] = b"agent executable";
// Python lzma.compress(ORIGINAL, preset=6, check=lzma.CHECK_CRC64).
const XZ: &[u8; 72] = b"\xfd\x37\x7a\x58\x5a\x00\x00\x04\xe6\xd6\xb4\x46\x02\x00\x21\x01\x16\x00\x00\x00\x74\x2f\xe5\xa3\
    \x01\x00\x0f\x61\x67\x65\x6e\x74\x20\x65\x78\x65\x63\x75\x74\x61\x62\x6c\x65\x00\x30\x6b\xa9\x19\
    \xe1\x13\x9d\xfb\x00\x01\x28\x10\xe5\x0b\x6c\x60\x1f\xb6\xf3\x7d\x01\x00\x00\x00\x00\x04\x59\x5a";
// Same payload and CRC64, with FILTER_LZMA2 dict_size=64 * 1024 * 1024.
const XZ_LARGE_DICTIONARY: &[u8; 72] = b"\xfd\x37\x7a\x58\x5a\x00\x00\x04\xe6\xd6\xb4\x46\x02\x00\x21\x01\x1c\x00\x00\x00\x10\xcf\x58\xcc\
    \x01\x00\x0f\x61\x67\x65\x6e\x74\x20\x65\x78\x65\x63\x75\x74\x61\x62\x6c\x65\x00\x30\x6b\xa9\x19\
    \xe1\x13\x9d\xfb\x00\x01\x28\x10\xe5\x0b\x6c\x60\x1f\xb6\xf3\x7d\x01\x00\x00\x00\x00\x04\x59\x5a";

fn embedded_asset(xz: &'static [u8]) -> AgentAsset {
    AgentAsset {
        target: AgentTarget::LinuxX64,
        xz,
        size: ORIGINAL.len() as u64,
        sha256: sha2::Sha256::digest(ORIGINAL).into(),
    }
}

const fn corrupt_xz_byte(offset: usize) -> [u8; XZ.len()] {
    let mut bytes = *XZ;
    bytes[offset] ^= 1;
    bytes
}

const fn append_xz<const LEN: usize>(tail: &[u8]) -> [u8; LEN] {
    assert!(LEN == XZ.len() + tail.len());
    let mut bytes = [0; LEN];
    let mut index = 0;
    while index < LEN {
        bytes[index] = if index < XZ.len() {
            XZ[index]
        } else {
            tail[index - XZ.len()]
        };
        index += 1;
    }
    bytes
}

#[test]
fn embedded_agent_requires_matching_xz_size_and_sha256() {
    let asset = embedded_asset(XZ);
    assert_eq!(unpack_agent(&asset).unwrap(), ORIGINAL);

    for invalid in [
        AgentAsset {
            size: asset.size - 1,
            ..asset
        },
        AgentAsset {
            size: asset.size + 1,
            ..asset
        },
        AgentAsset {
            size: u64::MAX,
            ..asset
        },
        AgentAsset {
            sha256: [0; 32],
            ..asset
        },
    ] {
        assert_eq!(unpack_agent(&invalid).unwrap_err().code, "AGENT_HASH");
    }
}

#[test]
fn embedded_agent_rejects_every_xz_truncation() {
    for length in 0..XZ.len() {
        let asset = embedded_asset(&XZ[..length]);
        assert_eq!(
            unpack_agent(&asset).unwrap_err().code,
            "AGENT_HASH",
            "accepted XZ truncated to {length} bytes"
        );
    }
}

#[test]
fn embedded_agent_rejects_corrupt_xz_headers_checksums_and_footer() {
    const CORRUPT: [[u8; XZ.len()]; 7] = [
        corrupt_xz_byte(0),  // Stream header magic.
        corrupt_xz_byte(8),  // Stream header CRC32.
        corrupt_xz_byte(20), // Block header CRC32.
        corrupt_xz_byte(44), // Payload CRC64.
        corrupt_xz_byte(56), // Index CRC32.
        corrupt_xz_byte(60), // Stream footer CRC32.
        corrupt_xz_byte(70), // Stream footer magic.
    ];
    for (index, xz) in CORRUPT.iter().enumerate() {
        assert_eq!(
            unpack_agent(&embedded_asset(xz)).unwrap_err().code,
            "AGENT_HASH",
            "accepted corrupted XZ fixture {index}"
        );
    }
}

#[test]
fn embedded_agent_rejects_xz_trailing_garbage_padding_and_second_stream() {
    const GARBAGE: [u8; XZ.len() + 7] = append_xz(b"garbage");
    const PADDING: [u8; XZ.len() + 4] = append_xz(&[0; 4]);
    const SECOND_STREAM: [u8; XZ.len() * 2] = append_xz(XZ);
    for xz in [
        GARBAGE.as_slice(),
        PADDING.as_slice(),
        SECOND_STREAM.as_slice(),
    ] {
        assert_eq!(
            unpack_agent(&embedded_asset(xz)).unwrap_err().code,
            "AGENT_HASH"
        );
    }
}

#[test]
fn embedded_agent_rejects_xz_dictionary_above_memory_limit() {
    assert_eq!(
        unpack_agent(&embedded_asset(XZ_LARGE_DICTIONARY))
            .unwrap_err()
            .code,
        "AGENT_HASH"
    );
}
