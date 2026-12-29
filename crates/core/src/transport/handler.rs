use super::{
    host_key::{check_host_keys_async, host_key_changed, learn_host_key_async},
    stream::copy_stream,
};
use crate::{AuthPrompt, AuthResponse, Context, CoreError, Endpoint, Result, Scope, State};
use russh::{
    Channel, ChannelOpenFailure,
    client::{self, Handler},
    keys::{self, PublicKeyOrCertificate},
};
use std::{
    future::Future,
    sync::{Arc, Mutex},
};
use tokio::{net::TcpStream, sync::Semaphore, time::timeout};

#[derive(Clone)]
pub(crate) struct ForwardTarget {
    pub port: u16,
    pub destination: Destination,
}

#[derive(Clone)]
pub(crate) enum Destination {
    Tcp(String, u16),
    Speed,
}

#[derive(Clone)]
pub(crate) struct Forwarding {
    pub(crate) targets: Arc<Mutex<Vec<ForwardTarget>>>,
    pub(crate) scope: Scope,
    pub(crate) permits: Arc<Semaphore>,
    pub(crate) speed_permits: Arc<Semaphore>,
}

impl Forwarding {
    pub(super) fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
        self.scope.spawn(future);
    }
}

pub(crate) struct TunnelHandler {
    pub(crate) identity: RelayIdentity,
    pub(crate) forwarding: Option<Forwarding>,
}

pub(crate) struct RelayIdentity {
    pub(crate) endpoint: Endpoint,
    pub(crate) context: Context,
    pub(crate) verified: Option<keys::PublicKey>,
    pub(crate) _closed: Option<tokio_util::sync::DropGuard>,
}

impl Handler for TunnelHandler {
    type Error = CoreError;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool> {
        let public_key = server_public_key.public_key();
        let RelayIdentity {
            endpoint,
            context,
            verified,
            ..
        } = &mut self.identity;
        if let Some(verified) = verified {
            if verified.key_data() != public_key.key_data() {
                return Err(host_key_changed());
            }
            return Ok(true);
        }
        context
            .state(State::VerifyingHost, format!("Verifying {}", endpoint.host))
            .await;
        if server_public_key.certificate().is_some() {
            return Err(CoreError::new(
                "HOST_CERTIFICATE",
                "identity",
                false,
                "known_hosts",
                "This client requires a pinned server public key",
            ));
        }
        let host = &endpoint.host;
        let port = endpoint.port;
        if !check_host_keys_async(host, port, &public_key, &endpoint.known_hosts).await? {
            let response = context
                .ask(AuthPrompt::HostKey {
                    host: host.clone(),
                    port,
                    algorithm: public_key.algorithm().to_string(),
                    fingerprint: public_key.fingerprint(keys::HashAlg::Sha256).to_string(),
                })
                .await?;
            if !matches!(response, AuthResponse::Trust) {
                return Err(CoreError::new(
                    "HOST_KEY_UNTRUSTED",
                    "identity",
                    false,
                    "known_hosts",
                    "The server's unknown key was not trusted",
                ));
            }
            learn_host_key_async(host, port, &public_key, endpoint.primary_known_hosts()).await?;
        }
        *verified = Some(public_key);
        Ok(true)
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<client::Msg>,
        connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<()> {
        let Some(forwarding) = self
            .forwarding
            .as_ref()
            .filter(|value| !value.scope.is_cancelled())
        else {
            return Ok(());
        };
        if connected_address != "127.0.0.1" {
            return Ok(());
        }
        let target = forwarding
            .targets
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .find(|target| u32::from(target.port) == connected_port)
            .cloned();
        let Some(target) = target else {
            return Ok(());
        };
        let cancel = forwarding.scope.token().clone();
        match target.destination {
            Destination::Tcp(host, port) => {
                let Ok(permit) = forwarding.permits.clone().try_acquire_owned() else {
                    reply.reject(ChannelOpenFailure::ResourceShortage).await;
                    return Ok(());
                };
                forwarding.spawn(async move {
                    let _permit = permit;
                    let dial = TcpStream::connect((host.as_str(), port));
                    let local = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return,
                        res = timeout(crate::session::DIAL_TIMEOUT, dial) => match res {
                            Ok(Ok(stream)) => stream,
                            _ => {
                                reply.reject(ChannelOpenFailure::ConnectFailed).await;
                                return;
                            }
                        }
                    };
                    let mut local = local;
                    let _ = local.set_nodelay(true);
                    reply.accept().await;
                    let mut remote = channel.into_stream();
                    let _ = cancel
                        .run_until_cancelled(copy_stream(&mut remote, &mut local))
                        .await;
                });
            }
            Destination::Speed => {
                let Ok(permit) = forwarding.speed_permits.clone().try_acquire_owned() else {
                    reply.reject(ChannelOpenFailure::ResourceShortage).await;
                    return Ok(());
                };
                reply.accept().await;
                forwarding.spawn(async move {
                    let _permit = permit;
                    let mut stream = channel.into_stream();
                    let _ = cancel
                        .run_until_cancelled(ssh_proxy_protocol::speed::run_server(&mut stream))
                        .await;
                });
            }
        }
        Ok(())
    }

    async fn server_channel_open_forwarded_streamlocal(
        &mut self,
        _channel: Channel<client::Msg>,
        _path: &str,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<()> {
        Ok(())
    }

    async fn server_channel_open_agent_forward(
        &mut self,
        _channel: Channel<client::Msg>,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<()> {
        Ok(())
    }

    async fn server_channel_open_x11(
        &mut self,
        _channel: Channel<client::Msg>,
        _host: &str,
        _port: u32,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<()> {
        Ok(())
    }

    async fn server_channel_open_session(
        &mut self,
        _channel: Channel<client::Msg>,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<()> {
        Ok(())
    }

    async fn server_channel_open_direct_tcpip(
        &mut self,
        _channel: Channel<client::Msg>,
        _host: &str,
        _port: u32,
        _origin_host: &str,
        _origin_port: u32,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<()> {
        Ok(())
    }

    async fn server_channel_open_direct_streamlocal(
        &mut self,
        _channel: Channel<client::Msg>,
        _path: &str,
        _reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<()> {
        Ok(())
    }
}
