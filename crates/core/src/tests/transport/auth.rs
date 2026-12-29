mod keys;

use crate::transport::auth::*;
use crate::{AuthMode, AuthPrompt, AuthResponse, Context, Endpoint, Result};
use russh::keys::ssh_key::{LineEnding, private::Ed25519Keypair};
use russh::{client, keys as ssh_keys};
use std::sync::Arc;

fn interactive_prompts(count: usize, label: &str) -> Vec<client::Prompt> {
    (0..count)
        .map(|_| client::Prompt {
            prompt: label.into(),
            echo: false,
        })
        .collect()
}

#[derive(Clone, Copy)]
enum PasswordTestMethod {
    Password,
    Interactive {
        label: &'static str,
        echo: bool,
        name: &'static str,
        instructions: &'static str,
        rounds: usize,
    },
}

impl PasswordTestMethod {
    fn password_prompt() -> Self {
        Self::Interactive {
            label: "Password: ",
            echo: false,
            name: "",
            instructions: "",
            rounds: 1,
        }
    }
}

const TEST_PASSWORD: &str = "in-memory-test-password";

fn password_context() -> (
    Context,
    Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    use crate::EventKind;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (context, mut events) = crate::tests::task::context();
    let count = Arc::new(AtomicUsize::new(0));
    let prompts = count.clone();
    let control = context.control_ref().clone();
    let responder = tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            assert!(
                !serde_json::to_string(&event)
                    .unwrap()
                    .contains(TEST_PASSWORD)
            );
            if let EventKind::Auth { request_id, prompt } = event.kind {
                prompts.fetch_add(1, Ordering::SeqCst);
                let answers = match prompt {
                    AuthPrompt::Secret { .. } => vec![TEST_PASSWORD.into()],
                    AuthPrompt::KeyboardInteractive { prompts, .. } => {
                        vec![TEST_PASSWORD.into(); prompts.len()]
                    }
                    _ => panic!("unexpected authentication prompt"),
                };
                assert!(control.respond(request_id, AuthResponse::Answers(answers)));
            }
        }
    });
    (context, count, responder)
}

async fn password_attempt(
    context: &Context,
    endpoint: &Endpoint,
    method: PasswordTestMethod,
    accept: bool,
) -> (Result<()>, Vec<Vec<String>>) {
    use crate::transport::{RelayIdentity, TunnelHandler, client_config};
    use russh::{MethodKind, MethodSet, server};
    use std::{sync::Mutex, time::Duration};

    struct PasswordServer {
        method: PasswordTestMethod,
        accept: bool,
        received: Arc<Mutex<Vec<Vec<String>>>>,
        round: usize,
    }

    impl server::Handler for PasswordServer {
        type Error = russh::Error;

        async fn auth_password(
            &mut self,
            _: &str,
            password: &str,
        ) -> std::result::Result<server::Auth, Self::Error> {
            self.received.lock().unwrap().push(vec![password.into()]);
            Ok(if self.accept && password == TEST_PASSWORD {
                server::Auth::Accept
            } else {
                server::Auth::reject()
            })
        }

        async fn auth_keyboard_interactive<'a>(
            &'a mut self,
            _: &str,
            _: &str,
            response: Option<server::Response<'a>>,
        ) -> std::result::Result<server::Auth, Self::Error> {
            let PasswordTestMethod::Interactive {
                label,
                echo,
                name,
                instructions,
                rounds,
            } = self.method
            else {
                return Ok(server::Auth::Reject {
                    proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])),
                    partial_success: false,
                });
            };
            if let Some(response) = response {
                let answers: Vec<_> = response
                    .map(|answer| String::from_utf8(answer.to_vec()).unwrap())
                    .collect();
                let valid = answers == [TEST_PASSWORD];
                self.received.lock().unwrap().push(answers);
                if !self.accept || !valid {
                    return Ok(server::Auth::Reject {
                        proceed_with_methods: Some(MethodSet::empty()),
                        partial_success: false,
                    });
                }
                self.round += 1;
                if self.round == rounds {
                    return Ok(server::Auth::Accept);
                }
            }
            Ok(server::Auth::Partial {
                name: name.into(),
                instructions: instructions.into(),
                prompts: vec![(
                    if self.round == 0 {
                        label
                    } else {
                        "Verification code: "
                    }
                    .into(),
                    echo,
                )]
                .into(),
            })
        }
    }

    let host_key: ssh_keys::PrivateKey = Ed25519Keypair::from_seed(&[10; 32]).into();
    let mut config = server::Config::default();
    config.keys = vec![host_key.clone()];
    config.auth_rejection_time = Duration::ZERO;
    config.auth_rejection_time_initial = Some(Duration::ZERO);
    let config = Arc::new(config);
    let received = Arc::new(Mutex::new(Vec::new()));
    let handler = PasswordServer {
        method,
        accept,
        received: received.clone(),
        round: 0,
    };
    let (client, incoming) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(async move {
        server::run_stream(config, incoming, handler)
            .await
            .unwrap()
            .await
    });
    let handler = TunnelHandler {
        identity: RelayIdentity {
            endpoint: endpoint.clone(),
            context: context.clone(),
            verified: Some(host_key.public_key().clone()),
            _closed: None,
        },
        forwarding: None,
    };
    let mut handle = client::connect_stream(Arc::new(client_config()), client, handler)
        .await
        .unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        authenticate(&mut handle, endpoint, context),
    )
    .await
    .expect("password authentication stalled");
    let _ = handle
        .disconnect(russh::Disconnect::ByApplication, "test finished", "")
        .await;
    let _ = handle.await;
    let _ = server.await.unwrap();
    let received = received.lock().unwrap().clone();
    (result, received)
}

fn password_endpoint() -> Endpoint {
    Endpoint {
        host: "relay.example".into(),
        user: "password-test".into(),
        auth: AuthMode::Password,
        ..Default::default()
    }
}

#[tokio::test]
async fn password_authentication_reuses_only_successful_task_memory() {
    use std::sync::atomic::Ordering;

    for method in [
        PasswordTestMethod::Password,
        PasswordTestMethod::password_prompt(),
    ] {
        let endpoint = password_endpoint();
        let (context, prompts, responder) = password_context();
        for _ in 0..2 {
            let (result, received) = password_attempt(&context, &endpoint, method, true).await;
            result.unwrap();
            assert_eq!(received, vec![vec![TEST_PASSWORD]]);
            assert_eq!(prompts.load(Ordering::SeqCst), 1);
        }
        drop(context);
        responder.await.unwrap();

        let (fresh_context, prompts, responder) = password_context();
        password_attempt(&fresh_context, &endpoint, method, true)
            .await
            .0
            .unwrap();
        assert_eq!(prompts.load(Ordering::SeqCst), 1);
        drop(fresh_context);
        responder.await.unwrap();
    }
}

#[tokio::test]
async fn remembered_passwords_do_not_cross_host_port_or_user_boundaries() {
    use std::sync::atomic::Ordering;

    let (context, prompts, responder) = password_context();
    let endpoint = password_endpoint();
    let mut other_host = endpoint.clone();
    other_host.host = "jump.example".into();
    let mut other_port = endpoint.clone();
    other_port.port = 2222;
    let mut other_user = endpoint.clone();
    other_user.user = "other-user".into();
    for (index, endpoint) in [endpoint, other_host, other_port, other_user]
        .into_iter()
        .enumerate()
    {
        for _ in 0..2 {
            password_attempt(&context, &endpoint, PasswordTestMethod::Password, true)
                .await
                .0
                .unwrap();
            assert_eq!(prompts.load(Ordering::SeqCst), index + 1);
        }
    }
    drop(context);
    responder.await.unwrap();
}

#[tokio::test]
async fn rejected_passwords_are_not_retained_or_submitted_repeatedly() {
    use std::sync::atomic::Ordering;

    for method in [
        PasswordTestMethod::Password,
        PasswordTestMethod::password_prompt(),
    ] {
        let (context, prompts, responder) = password_context();
        let endpoint = password_endpoint();
        let (result, received) = password_attempt(&context, &endpoint, method, false).await;
        assert_eq!(result.unwrap_err().code, "AUTH_FAILED");
        assert_eq!(received, vec![vec![TEST_PASSWORD]]);
        assert_eq!(prompts.load(Ordering::SeqCst), 1);
        password_attempt(&context, &endpoint, method, true)
            .await
            .0
            .unwrap();
        assert_eq!(prompts.load(Ordering::SeqCst), 2);
        let (result, received) = password_attempt(&context, &endpoint, method, false).await;
        assert_eq!(result.unwrap_err().code, "AUTH_FAILED");
        assert_eq!(received, vec![vec![TEST_PASSWORD]]);
        assert_eq!(prompts.load(Ordering::SeqCst), 2);
        password_attempt(&context, &endpoint, method, true)
            .await
            .0
            .unwrap();
        assert_eq!(prompts.load(Ordering::SeqCst), 3);
        drop(context);
        responder.await.unwrap();
    }
}

#[tokio::test]
async fn ambiguous_or_multi_round_interactive_answers_are_not_remembered() {
    use std::sync::atomic::Ordering;

    for (label, echo, name, instructions, rounds) in [
        ("Verification code: ", false, "", "", 1),
        ("One-time password: ", false, "", "", 1),
        ("Password: ", true, "", "", 1),
        ("Password: ", false, "MFA", "", 1),
        ("Password: ", false, "", "Enter an OTP", 1),
        ("Password:\u{1b}", false, "", "", 1),
        ("Password: ", false, "", "", 2),
    ] {
        let method = PasswordTestMethod::Interactive {
            label,
            echo,
            name,
            instructions,
            rounds,
        };
        let (context, prompts, responder) = password_context();
        let endpoint = password_endpoint();
        for attempt in 1..=2 {
            let (result, received) = password_attempt(&context, &endpoint, method, true).await;
            result.unwrap();
            assert_eq!(received, vec![vec![TEST_PASSWORD]; rounds]);
            assert_eq!(prompts.load(Ordering::SeqCst), attempt * rounds);
        }
        drop(context);
        responder.await.unwrap();
    }
}

#[tokio::test]
async fn remembered_passwords_never_answer_unrelated_interactive_challenges() {
    use std::sync::atomic::Ordering;

    let (context, prompts, responder) = password_context();
    let endpoint = password_endpoint();
    password_attempt(
        &context,
        &endpoint,
        PasswordTestMethod::password_prompt(),
        true,
    )
    .await
    .0
    .unwrap();
    let method = PasswordTestMethod::Interactive {
        label: "Verification code: ",
        echo: false,
        name: "",
        instructions: "",
        rounds: 1,
    };
    for attempt in 2..=3 {
        password_attempt(&context, &endpoint, method, true)
            .await
            .0
            .unwrap();
        assert_eq!(prompts.load(Ordering::SeqCst), attempt);
    }
    drop(context);
    responder.await.unwrap();
}

#[tokio::test]
async fn auto_authentication_keeps_interactive_password_behavior() {
    use std::sync::atomic::Ordering;

    let (context, prompts, responder) = password_context();
    let mut endpoint = password_endpoint();
    endpoint.auth = AuthMode::Auto;
    endpoint.skip_default_identity_files = true;
    for attempt in 1..=2 {
        password_attempt(
            &context,
            &endpoint,
            PasswordTestMethod::password_prompt(),
            true,
        )
        .await
        .0
        .unwrap();
        assert_eq!(prompts.load(Ordering::SeqCst), attempt);
    }
    drop(context);
    responder.await.unwrap();
}

#[test]
fn interactive_prompt_limits_apply_before_publishing_peer_input() {
    assert!(
        interactive_prompt(
            "MFA".into(),
            "Instructions".into(),
            interactive_prompts(MAX_INTERACTIVE_PROMPTS, "Code"),
        )
        .is_ok()
    );
    for (name, instructions, prompts) in [
        (
            String::new(),
            String::new(),
            interactive_prompts(MAX_INTERACTIVE_PROMPTS + 1, "Code"),
        ),
        (
            "n".repeat(MAX_INTERACTIVE_TEXT),
            String::new(),
            interactive_prompts(1, "Code"),
        ),
        (
            String::new(),
            "i".repeat(MAX_INTERACTIVE_TEXT),
            interactive_prompts(1, "Code"),
        ),
        (
            String::new(),
            String::new(),
            interactive_prompts(2, &"p".repeat(MAX_INTERACTIVE_TEXT / 2 + 1)),
        ),
    ] {
        assert_eq!(
            interactive_prompt(name, instructions, prompts)
                .unwrap_err()
                .code,
            "AUTH_PROMPT_LIMIT"
        );
    }
}

#[test]
fn interactive_prompt_keeps_sanitization_and_echo_flags() {
    let AuthPrompt::KeyboardInteractive {
        name,
        instructions,
        prompts,
    } = interactive_prompt(
        "MFA\u{1b}".into(),
        "Line one\nLine two\0".into(),
        vec![client::Prompt {
            prompt: "Code\r".into(),
            echo: true,
        }],
    )
    .unwrap()
    else {
        panic!("not a keyboard-interactive prompt");
    };
    assert_eq!(name, "MFA");
    assert_eq!(instructions, "Line one\nLine two");
    assert_eq!(prompts[0].label, "Code");
    assert!(prompts[0].echo);
}

#[tokio::test]
async fn explicit_identity_rejection_does_not_fall_back_to_other_authentication() {
    use crate::transport::{RelayIdentity, TunnelHandler, client_config};
    use russh::server;
    use std::time::Duration;

    struct InteractiveServer;

    impl server::Handler for InteractiveServer {
        type Error = russh::Error;

        async fn auth_keyboard_interactive<'a>(
            &'a mut self,
            _: &str,
            _: &str,
            _: Option<server::Response<'a>>,
        ) -> std::result::Result<server::Auth, Self::Error> {
            Ok(server::Auth::Accept)
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let identity = directory.path().join("identity");
    let key: ssh_keys::PrivateKey = Ed25519Keypair::from_seed(&[8; 32]).into();
    key.write_openssh_file(&identity, LineEnding::LF).unwrap();
    let host_key: ssh_keys::PrivateKey = Ed25519Keypair::from_seed(&[9; 32]).into();
    let mut config = server::Config::default();
    config.keys = vec![host_key.clone()];
    config.auth_rejection_time = Duration::ZERO;
    let config = Arc::new(config);

    for explicit_identity in [false, true] {
        let (client, incoming) = tokio::io::duplex(64 * 1024);
        let config = config.clone();
        let server = tokio::spawn(async move {
            server::run_stream(config, incoming, InteractiveServer)
                .await
                .unwrap()
                .await
        });
        let endpoint = Endpoint {
            user: "test".into(),
            identities: vec![identity.clone()],
            explicit_identity,
            ..Default::default()
        };
        let (context, _events) = crate::tests::task::context();
        let handler = TunnelHandler {
            identity: RelayIdentity {
                endpoint: endpoint.clone(),
                context: context.clone(),
                verified: Some(host_key.public_key().clone()),
                _closed: None,
            },
            forwarding: None,
        };
        let mut handle = client::connect_stream(Arc::new(client_config()), client, handler)
            .await
            .unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            authenticate(&mut handle, &endpoint, &context),
        )
        .await
        .expect("authentication stalled");
        if explicit_identity {
            assert_eq!(result.unwrap_err().code, "AUTH_FAILED");
        } else {
            result.unwrap();
        }
        handle
            .disconnect(russh::Disconnect::ByApplication, "test finished", "")
            .await
            .unwrap();
        let _ = handle.await;
        let _ = server.await.unwrap();
    }
}
