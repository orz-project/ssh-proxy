use crate::RelayShell;
use crate::install::{AgentTarget, relay, sftp::*};
use russh_sftp::{
    client::{SftpSession, error::Error as SftpError},
    protocol::{FileAttributes, StatusCode},
};
use russh_sftp::{
    protocol::{Attrs, File, Name, SftpString},
    server,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

fn directory(uid: u32, gid: u32, mode: u32) -> FileAttributes {
    FileAttributes {
        uid: Some(uid),
        gid: Some(gid),
        permissions: Some(0o40000 | mode),
        ..FileAttributes::empty()
    }
}

#[test]
fn sftp_transport_failures_remain_retryable_without_retrying_invalid_paths() {
    for error in [
        SftpError::IO("connection reset".into()),
        SftpError::Timeout,
        SftpError::UnexpectedBehavior("RecvError: channel closed".into()),
        SftpError::UnexpectedBehavior("SendError: channel closed".into()),
    ] {
        let error = sftp_error(error);
        assert_eq!(error.code, "SFTP_ERROR");
        assert_eq!(error.category, "network");
        assert!(error.retryable);
    }
    for (status_code, retryable) in [
        (StatusCode::NoConnection, true),
        (StatusCode::ConnectionLost, true),
        (StatusCode::NoSuchFile, false),
        (StatusCode::PermissionDenied, false),
        (StatusCode::OpUnsupported, false),
    ] {
        let error = sftp_error(SftpError::Status(russh_sftp::protocol::Status {
            id: 1,
            status_code,
            error_message: "test".into(),
            language_tag: "".into(),
        }));
        assert_eq!(error.retryable, retryable, "{status_code:?}");
    }
    assert!(sftp_error(std::io::Error::from(std::io::ErrorKind::ConnectionReset)).retryable);
    assert!(!sftp_error(std::io::Error::from(std::io::ErrorKind::PermissionDenied)).retryable);
    assert!(!sftp_error(SftpError::UnexpectedPacket).retryable);
    assert!(!sftp_error(SftpError::UnexpectedBehavior("invalid packet".into())).retryable);
}

#[test]
fn managed_ancestors_must_be_owned_by_the_account_or_root_and_not_writable() {
    for owner in [0, 1001] {
        assert!(trusted_ancestor(
            "/home/relay",
            &directory(owner, 1001, 0o755),
            1001,
            false,
        ));
        for mode in [0o775, 0o757, 0o777] {
            assert!(!trusted_ancestor(
                "/home/relay",
                &directory(owner, 1001, mode),
                1001,
                false,
            ));
        }
    }
    assert!(!trusted_ancestor(
        "/home/relay",
        &directory(1002, 1001, 0o700),
        1001,
        false,
    ));
    for attributes in [
        FileAttributes {
            uid: None,
            gid: None,
            ..directory(1001, 1001, 0o700)
        },
        FileAttributes {
            permissions: None,
            ..directory(1001, 1001, 0o700)
        },
        FileAttributes {
            permissions: Some(0o100700),
            ..directory(1001, 1001, 0o700)
        },
    ] {
        assert!(!trusted_ancestor("/home/relay", &attributes, 1001, false));
    }
    assert!(trusted_ancestor(
        "/tmp",
        &directory(0, 0, 0o1777),
        1001,
        false,
    ));
    assert!(!trusted_ancestor(
        "/tmp",
        &directory(1002, 1002, 0o1777),
        1001,
        false,
    ));
}

#[test]
fn android_ancestor_exceptions_are_exact_and_account_scoped() {
    assert!(trusted_ancestor(
        "/data/user/0",
        &directory(1000, 1000, 0o771),
        10100,
        true,
    ));
    assert!(trusted_ancestor(
        "/data/local/tmp",
        &directory(2000, 2000, 0o771),
        2000,
        true,
    ));
    for (path, attributes, uid, android) in [
        ("/data/user/0", directory(1000, 1000, 0o771), 10100, false),
        ("/data/user/0", directory(1002, 1000, 0o771), 10100, true),
        ("/data/user/0", directory(1000, 1000, 0o777), 10100, true),
        ("/data/local/tmp", directory(2000, 2000, 0o771), 10100, true),
        (
            "/data/local/tmp/key",
            directory(2000, 2000, 0o771),
            2000,
            true,
        ),
    ] {
        assert!(!trusted_ancestor(path, &attributes, uid, android));
    }
}

#[test]
fn posix_ancestors_cover_the_home_and_are_bounded() {
    assert_eq!(
        ancestors("/home//relay/").unwrap(),
        ["/", "/home", "/home/relay"],
    );
    for path in [
        "relative",
        "/home/../relay",
        "/home/./relay",
        "/home/relay\n",
    ] {
        assert_eq!(ancestors(path).unwrap_err().code, "AGENT_PATH_TYPE");
    }
    assert!(ancestors(&format!("/{}", "a/".repeat(64))).is_err());
}

struct HomeAlias {
    home_mode: u32,
}

impl russh_sftp::server::Handler for HomeAlias {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn realpath(
        &mut self,
        id: u32,
        _: russh_sftp::protocol::SftpString,
    ) -> std::result::Result<russh_sftp::protocol::Name, Self::Error> {
        Ok(russh_sftp::protocol::Name {
            id,
            files: vec![russh_sftp::protocol::File::dummy("/home/relay")],
        })
    }

    async fn stat(
        &mut self,
        id: u32,
        path: russh_sftp::protocol::SftpString,
    ) -> std::result::Result<russh_sftp::protocol::Attrs, Self::Error> {
        let attrs = match path.to_string().as_str() {
            "/" | "/home" => directory(0, 0, 0o755),
            "/tmp" => directory(0, 0, 0o1777),
            "/tmp/alias" | "/home/relay" => directory(1001, 1001, self.home_mode),
            _ => return Err(StatusCode::NoSuchFile),
        };
        Ok(russh_sftp::protocol::Attrs { id, attrs })
    }
}

#[tokio::test]
async fn managed_home_returns_the_verified_target_instead_of_a_mutable_alias() {
    for mode in [0o700, 0o1777] {
        let (client, incoming) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(russh_sftp::server::run(
            incoming,
            HomeAlias { home_mode: mode },
        ));
        let session = SftpSession::new(client).await.unwrap();
        let relay = relay::Relay {
            target: Some(AgentTarget::LinuxX64),
            shell: RelayShell::Posix,
            home: "/tmp/alias".into(),
            legacy: false,
            uid: Some(1001),
        };
        let home = check_managed_home(&session, &relay).await;
        if mode == 0o700 {
            let resolved = relay::Relay {
                home: home.unwrap(),
                ..relay
            };
            assert_eq!(
                crate::install::managed_paths(&resolved).unwrap().0,
                "/home/relay/.ssh-proxy/bin/ssh-proxy-agent",
            );
        } else {
            assert_eq!(home.unwrap_err().code, "AGENT_PATH_TYPE");
        }
        session.close().await.unwrap();
        server.await.unwrap();
    }
}

struct MetadataServer {
    resolved: String,
    attributes: HashMap<String, FileAttributes>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl server::Handler for MetadataServer {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn realpath(&mut self, id: u32, _: SftpString) -> std::result::Result<Name, Self::Error> {
        Ok(Name {
            id,
            files: vec![File::dummy(self.resolved.clone())],
        })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> std::result::Result<Attrs, Self::Error> {
        self.requests.lock().unwrap().push(path.to_string());
        self.attributes
            .get(&path)
            .cloned()
            .map(|attrs| Attrs { id, attrs })
            .ok_or(StatusCode::NoSuchFile)
    }

    async fn lstat(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Attrs, Self::Error> {
        self.stat(id, path).await
    }
}

#[tokio::test]
async fn sftp_validation_rejects_untrusted_homes_ancestors_and_managed_children() {
    let relay = relay::Relay {
        target: Some(AgentTarget::LinuxX64),
        shell: RelayShell::Posix,
        home: "/home/relay".into(),
        legacy: false,
        uid: Some(1001),
    };
    let parent = "/home/relay/.ssh-proxy";
    let bin = "/home/relay/.ssh-proxy/bin";
    let executable = "/home/relay/.ssh-proxy/bin/ssh-proxy-agent";
    for (path, changed, home_fails) in [
        ("", directory(1001, 1001, 0o700), false),
        ("/home", directory(0, 0, 0o777), true),
        ("/home/relay", directory(1001, 1001, 0o770), true),
        ("/home/relay", directory(1002, 1002, 0o700), true),
        ("/home/relay", directory(0, 0, 0o1777), true),
        ("/unsafe", directory(0, 0, 0o777), true),
        (parent, directory(1002, 1002, 0o700), false),
        (bin, directory(1002, 1002, 0o700), false),
        (
            bin,
            FileAttributes {
                uid: None,
                gid: None,
                ..directory(1001, 1001, 0o700)
            },
            false,
        ),
        (
            executable,
            FileAttributes {
                uid: Some(1002),
                permissions: Some(0o100700),
                ..FileAttributes::empty()
            },
            false,
        ),
    ] {
        let mut attributes = HashMap::from([
            ("/".into(), directory(0, 0, 0o755)),
            ("/home".into(), directory(0, 0, 0o755)),
            (relay.home.clone(), directory(1001, 1001, 0o700)),
            (parent.into(), directory(1001, 1001, 0o700)),
            (bin.into(), directory(1001, 1001, 0o700)),
            (
                executable.into(),
                FileAttributes {
                    permissions: Some(0o100700),
                    ..directory(1001, 1001, 0o700)
                },
            ),
        ]);
        let resolved = if path == "/unsafe" {
            attributes.insert("/unsafe/relay".into(), directory(1001, 1001, 0o700));
            "/unsafe/relay".into()
        } else {
            relay.home.clone()
        };
        if !path.is_empty() {
            attributes.insert(path.into(), changed);
        }
        let (client, incoming) = tokio::io::duplex(64 * 1024);
        let _server = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(server::run(
            incoming,
            MetadataServer {
                resolved,
                attributes,
                requests: Arc::default(),
            },
        )));
        let sftp = SftpSession::new(client).await.unwrap();
        let result = check_managed_home(&sftp, &relay).await;
        if home_fails {
            assert_eq!(result.unwrap_err().code, "AGENT_PATH_TYPE", "{path}");
        } else {
            result.unwrap();
            let result = check_managed_path(&sftp, parent, bin, executable, true, relay.uid).await;
            if path.is_empty() {
                assert!(result.unwrap().is_some());
            } else {
                assert_eq!(result.unwrap_err().code, "AGENT_PATH_TYPE", "{path}");
            }
        }
        sftp.close().await.unwrap();
    }
}

#[tokio::test]
async fn managed_path_metadata_is_deduplicated_only_within_each_validation() {
    let relay = relay::Relay {
        target: Some(AgentTarget::LinuxX64),
        shell: RelayShell::Posix,
        home: "/home/relay".into(),
        legacy: false,
        uid: Some(1001),
    };
    let parent = "/home/relay/.ssh-proxy";
    let bin = "/home/relay/.ssh-proxy/bin";
    let executable = "/home/relay/.ssh-proxy/bin/ssh-proxy-agent";
    let attributes = HashMap::from([
        ("/".into(), directory(0, 0, 0o755)),
        ("/home".into(), directory(0, 0, 0o755)),
        (relay.home.clone(), directory(1001, 1001, 0o700)),
        (parent.into(), directory(1001, 1001, 0o700)),
        (bin.into(), directory(1001, 1001, 0o700)),
        (
            executable.into(),
            FileAttributes {
                permissions: Some(0o100700),
                ..directory(1001, 1001, 0o700)
            },
        ),
    ]);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let (client, incoming) = tokio::io::duplex(64 * 1024);
    let _server = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(server::run(
        incoming,
        MetadataServer {
            resolved: relay.home.clone(),
            attributes,
            requests: requests.clone(),
        },
    )));
    let sftp = SftpSession::new(client).await.unwrap();
    for _connection in 0..2 {
        assert_eq!(check_managed_home(&sftp, &relay).await.unwrap(), relay.home);
        assert!(
            check_managed_path(&sftp, parent, bin, executable, true, relay.uid)
                .await
                .unwrap()
                .is_some()
        );
        let mut actual = std::mem::take(&mut *requests.lock().unwrap());
        actual.sort_unstable();
        assert_eq!(actual, ["/", "/home", &relay.home, parent, bin, executable]);
    }
    sftp.close().await.unwrap();
}
