use crate::session::agent::{confirm_connection, confirm_publication, should_resolve_managed};
use crate::session::control::agent_error;
use ssh_proxy_protocol::{
    self as protocol, ConnectRegister, Publish, Ready, SessionRecord, SessionRole,
};

#[test]
fn managed_agent_resolution_is_repeated_for_every_connection() {
    let config = crate::Config {
        agent_assets: &[crate::AgentAsset {
            target: crate::AgentTarget::LinuxX64,
            xz: &[],
            size: 1,
            sha256: [0; 32],
        }],
        ..crate::Config::default()
    };
    let publish = crate::Action::Publish {
        target_host: "127.0.0.1".into(),
        target_port: 8080,
        relay_port: 9000,
        device: "test".into(),
    };
    for _attempt in 0..3 {
        assert!(should_resolve_managed(&config, &publish));
        assert!(!should_resolve_managed(&config, &crate::Action::AgentCheck));
    }
    let custom = crate::Config {
        agent_path_explicit: true,
        ..config
    };
    assert!(!should_resolve_managed(&custom, &publish));
    assert!(!should_resolve_managed(&custom, &crate::Action::AgentCheck));
}

#[tokio::test]
async fn agent_check_probes_the_relay_once_before_managed_path_validation() {
    use russh::{Channel, ChannelId, keys::ssh_key::private::Ed25519Keypair, server};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct ProbeServer(Arc<AtomicUsize>);

    impl server::Handler for ProbeServer {
        type Error = russh::Error;

        async fn auth_publickey(
            &mut self,
            _: &str,
            _: server::VerifiedPublicKey<'_>,
        ) -> Result<server::Auth, Self::Error> {
            Ok(server::Auth::Accept)
        }

        async fn channel_open_session(
            &mut self,
            _: Channel<server::Msg>,
            reply: server::ChannelOpenHandle,
            _: &mut server::Session,
        ) -> Result<(), Self::Error> {
            reply.accept().await;
            Ok(())
        }

        async fn exec_request(
            &mut self,
            channel: ChannelId,
            command: &[u8],
            session: &mut server::Session,
        ) -> Result<(), Self::Error> {
            assert!(
                std::str::from_utf8(command)
                    .unwrap()
                    .contains("SSH_PROXY_RELAY")
            );
            self.0.fetch_add(1, Ordering::SeqCst);
            session.channel_success(channel)?;
            session.data(
                channel,
                b"SSH_PROXY_RELAY\nLinux\nx86_64\n/home/relay\nno\n1001\n".as_slice(),
            )?;
            session.exit_status_request(channel, 0)?;
            session.eof(channel)?;
            session.close(channel)?;
            Ok(())
        }

        async fn subsystem_request(
            &mut self,
            channel: ChannelId,
            subsystem: &str,
            session: &mut server::Session,
        ) -> Result<(), Self::Error> {
            assert_eq!(subsystem, "sftp");
            session.channel_failure(channel)?;
            Ok(())
        }
    }

    let key: russh::keys::PrivateKey = Ed25519Keypair::from_seed(&[11; 32]).into();
    let mut server_config = server::Config::default();
    server_config.keys = vec![key.clone()];
    let server_config = Arc::new(server_config);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let known_hosts = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        known_hosts.path(),
        format!(
            "[127.0.0.1]:{port} {}\n",
            key.public_key().to_openssh().unwrap()
        ),
    )
    .unwrap();
    let probes = Arc::new(AtomicUsize::new(0));
    let counter = probes.clone();
    let _server = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = server::run_stream(server_config, stream, ProbeServer(counter))
            .await
            .unwrap()
            .await;
    }));
    let config = crate::Config {
        relay: crate::Endpoint {
            host: "127.0.0.1".into(),
            port,
            user: "relay".into(),
            auth: crate::AuthMode::Key,
            known_hosts: vec![known_hosts.path().to_owned()],
            identity_pem: Some(Arc::new(zeroize::Zeroizing::new(
                key.to_openssh(russh::keys::ssh_key::LineEnding::LF)
                    .unwrap()
                    .as_bytes()
                    .to_vec(),
            ))),
            ..Default::default()
        },
        agent_assets: &[crate::AgentAsset {
            target: crate::AgentTarget::LinuxX64,
            xz: &[],
            size: 1,
            sha256: [0; 32],
        }],
        ..Default::default()
    };
    let task = crate::start(config, crate::Action::AgentCheck).unwrap();
    let error = tokio::time::timeout(std::time::Duration::from_secs(3), task.completion)
        .await
        .expect("agent check stalled")
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code, "SFTP_OPEN");
    assert_eq!(probes.load(Ordering::SeqCst), 1);
}

#[test]
fn transient_agent_state_errors_preserve_the_retry_policy() {
    for retryable in [false, true] {
        let error = agent_error(protocol::ErrorPayload {
            code: "AGENT_STATE".into(),
            message: "account state unavailable".into(),
            retryable,
        });
        assert_eq!(error.code, "AGENT_STATE");
        assert_eq!(error.retryable, retryable);
    }
}

#[test]
fn connection_ready_must_identify_the_requested_session_and_listener() {
    let request = ConnectRegister {
        session_id: "session".into(),
        resume_secret: "secret".into(),
        generation: None,
        relay_port: 9000,
        host: "127.0.0.1".into(),
        port: 18080,
        device: "test".into(),
    };
    let ready = Ready {
        generation: 1,
        instance_id: "instance".into(),
        record: SessionRecord {
            session_id: request.session_id.clone(),
            role: SessionRole::Connect,
            relay_port: request.relay_port,
            host: Some(request.host.clone()),
            port: Some(request.port),
            device: Some(request.device.clone()),
            started_at: 1,
            speed_port: None,
            instance_id: "instance".into(),
        },
    };
    confirm_connection(&ready, &request).unwrap();
    for record in [
        SessionRecord {
            session_id: "other".into(),
            ..ready.record.clone()
        },
        SessionRecord {
            role: SessionRole::Publish,
            speed_port: Some(9001),
            ..ready.record.clone()
        },
        SessionRecord {
            relay_port: 9002,
            ..ready.record.clone()
        },
        SessionRecord {
            host: Some("localhost".into()),
            ..ready.record.clone()
        },
        SessionRecord {
            port: Some(18081),
            ..ready.record.clone()
        },
    ] {
        let error = confirm_connection(
            &Ready {
                record,
                ..ready.clone()
            },
            &request,
        )
        .unwrap_err();
        assert_eq!(error.code, "AGENT_PROTOCOL");
        assert!(!error.retryable);
    }
}

#[test]
fn publication_ready_must_match_request() {
    let request = Publish {
        session_id: "session".into(),
        resume_secret: "secret".into(),
        generation: None,
        relay_port: 9000,
        data_port: 9100,
        speed_port: 9200,
        host: "127.0.0.1".into(),
        port: 8080,
        device: "test".into(),
    };
    let ready = Ready {
        generation: 1,
        instance_id: "instance".into(),
        record: SessionRecord {
            session_id: request.session_id.clone(),
            role: SessionRole::Publish,
            relay_port: request.relay_port,
            host: Some(request.host.clone()),
            port: Some(request.port),
            device: Some(request.device.clone()),
            started_at: 1,
            speed_port: Some(9200),
            instance_id: "instance".into(),
        },
    };
    confirm_publication(&ready, &request, 9200).unwrap();
    let mismatch = Ready {
        record: SessionRecord {
            speed_port: Some(9201),
            ..ready.record.clone()
        },
        ..ready
    };
    assert_eq!(
        confirm_publication(&mismatch, &request, 9200)
            .unwrap_err()
            .code,
        "AGENT_PROTOCOL"
    );
}
