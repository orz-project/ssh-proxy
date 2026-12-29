//! SSH agent, private key, password, and interactive authentication.

pub(crate) mod keys;

use super::SshHandle;
use crate::{AuthMode, AuthPrompt, AuthResponse, Context, CoreError, Endpoint, Result, State};
use keys::{DEFAULT_IDENTITY_FILES, decode_private_key, load_identity, signature_hash};
use russh::{
    client,
    keys::{self as ssh_keys, PrivateKeyWithHashAlg, agent::client::AgentClient},
};
use std::sync::Arc;
use zeroize::Zeroizing;

pub(crate) const MAX_INTERACTIVE_PROMPTS: usize = 32;
pub(crate) const MAX_INTERACTIVE_TEXT: usize = 16 * 1024;

pub(crate) async fn authenticate(
    handle: &mut SshHandle,
    endpoint: &Endpoint,
    context: &Context,
) -> Result<()> {
    context
        .state(
            State::Authenticating,
            format!("Authenticating as {}", endpoint.user),
        )
        .await;
    if endpoint.auth != AuthMode::Password {
        if !endpoint.identities.is_empty() {
            let mut any_tried = false;
            for identity in &endpoint.identities {
                let Some(key) =
                    load_identity(identity, endpoint.explicit_identity, context).await?
                else {
                    continue;
                };
                any_tried = true;
                match authenticate_decoded_key(handle, endpoint, key).await {
                    Ok(true) => return Ok(()),
                    Ok(false) => {}
                    Err(error)
                        if !endpoint.explicit_identity && error.code == "RSA_SHA2_REQUIRED" => {}
                    Err(error) => return Err(error),
                }
            }
            if (endpoint.explicit_identity || endpoint.auth == AuthMode::Key) && any_tried {
                return Err(auth_error());
            }
        } else if let Some(pem) = endpoint.identity_pem.as_ref() {
            let key = decode_private_key(pem, "Private-key passphrase", context).await?;
            if authenticate_decoded_key(handle, endpoint, key).await? {
                return Ok(());
            }
            if endpoint.auth == AuthMode::Key {
                return Err(auth_error());
            }
        }
    }
    if matches!(endpoint.auth, AuthMode::Auto | AuthMode::Agent) {
        #[cfg(unix)]
        let agent = AgentClient::connect_env().await;
        #[cfg(windows)]
        let agent = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await;
        if let Ok(mut agent) = agent {
            if let Some(binding) = handle.agent_session_binding() {
                let _ = agent.bind_session(binding, false).await;
            }
            let identities = agent.request_identities().await.unwrap_or_default();
            for identity in identities.into_iter().take(32) {
                let key = identity.public_key().into_owned();
                let algorithm = match signature_hash(handle, &key.algorithm()).await {
                    Ok(algorithm) => algorithm,
                    Err(error) if error.code == "RSA_SHA2_REQUIRED" => continue,
                    Err(error) => return Err(error),
                };
                let result = handle
                    .authenticate_publickey_with(endpoint.user.clone(), key, algorithm, &mut agent)
                    .await;
                if matches!(result, Ok(client::AuthResult::Success)) {
                    return Ok(());
                }
            }
            if endpoint.auth == AuthMode::Agent {
                return Err(auth_error());
            }
        } else if endpoint.auth == AuthMode::Agent {
            return Err(CoreError::new(
                "AGENT_UNAVAILABLE",
                "authentication",
                false,
                "authenticate",
                "The configured SSH agent is unavailable",
            ));
        }
    }
    if matches!(endpoint.auth, AuthMode::Auto | AuthMode::Key)
        && endpoint.identities.is_empty()
        && endpoint.identity_pem.is_none()
        && !endpoint.skip_default_identity_files
        && let Some(home) = crate::home_dir()
    {
        let directory = home.join(".ssh");
        let mut rejected = false;
        for name in DEFAULT_IDENTITY_FILES {
            let path = directory.join(name);
            let Some(key) = load_identity(&path, false, context).await? else {
                continue;
            };
            match authenticate_decoded_key(handle, endpoint, key).await {
                Ok(true) => return Ok(()),
                Ok(false) => rejected = true,
                Err(error) if error.code == "RSA_SHA2_REQUIRED" => {}
                Err(error) => return Err(error),
            }
        }
        if rejected && endpoint.auth == AuthMode::Key {
            return Err(auth_error());
        }
    }
    if endpoint.auth == AuthMode::Key {
        return Err(CoreError::new(
            "KEY_REQUIRED",
            "authentication",
            false,
            "authenticate",
            "No usable private key was found",
        ));
    }
    authenticate_keyboard_or_password(handle, endpoint, context).await
}

async fn authenticate_decoded_key(
    handle: &mut SshHandle,
    endpoint: &Endpoint,
    key: ssh_keys::PrivateKey,
) -> Result<bool> {
    let algorithm = signature_hash(handle, &key.algorithm()).await?;
    let result = handle
        .authenticate_publickey(
            endpoint.user.clone(),
            PrivateKeyWithHashAlg::new(Arc::new(key), algorithm),
        )
        .await?;
    Ok(matches!(result, client::AuthResult::Success))
}

async fn authenticate_keyboard_or_password(
    handle: &mut SshHandle,
    endpoint: &Endpoint,
    context: &Context,
) -> Result<()> {
    use client::KeyboardInteractiveAuthResponse as Interactive;
    let mut response = handle
        .authenticate_keyboard_interactive_start(endpoint.user.clone(), None)
        .await?;
    let mut password = None;
    for round in 0..16 {
        let (name, instructions, prompts) = match response {
            Interactive::Success => {
                if let Some(password) = password {
                    context.passwords.remember(endpoint, password);
                }
                return Ok(());
            }
            Interactive::Failure {
                remaining_methods, ..
            } => {
                if password.is_some() {
                    context.passwords.forget(endpoint);
                }
                if remaining_methods.contains(&russh::MethodKind::Password) {
                    return authenticate_password(handle, endpoint, context).await;
                }
                return Err(auth_error());
            }
            Interactive::InfoRequest {
                name,
                instructions,
                prompts,
            } => (name, instructions, prompts),
        };
        let count = prompts.len();
        // Keyboard-interactive can contain OTPs or MFA rounds. Only a plain,
        // single first-round password prompt is eligible, using the original
        // server text rather than text altered by sanitization.
        let cache_password = endpoint.auth == AuthMode::Password
            && round == 0
            && is_password_challenge(&name, &instructions, &prompts);
        if round > 0 && password.take().is_some() {
            context.passwords.forget(endpoint);
        }
        let answers = if count == 0 {
            Vec::new()
        } else {
            let prompt = interactive_prompt(name, instructions, prompts)?;
            let answers = if cache_password && let Some(cached) = context.passwords.get(endpoint) {
                vec![cached.to_string()]
            } else {
                let AuthResponse::Answers(answers) = context.ask(prompt).await? else {
                    return Err(CoreError::cancelled());
                };
                answers
            };
            let mut answers = Zeroizing::new(answers);
            if answers.len() != count {
                return Err(CoreError::new(
                    "AUTH_RESPONSE_COUNT",
                    "authentication",
                    false,
                    "authenticate",
                    "Authentication response count did not match the server prompts",
                ));
            }
            if cache_password {
                password = Some(Zeroizing::new(answers[0].clone()));
            }
            // russh takes ownership of the response vector. Keep the retained
            // copy zeroizing, including when this future is cancelled.
            std::mem::take(&mut *answers)
        };
        response = handle
            .authenticate_keyboard_interactive_respond(answers)
            .await?;
    }
    Err(auth_error())
}

fn is_password_challenge(name: &str, instructions: &str, prompts: &[client::Prompt]) -> bool {
    name.trim().is_empty()
        && instructions.trim().is_empty()
        && prompts.len() == 1
        && !prompts[0].echo
        && ["password", "password:"]
            .iter()
            .any(|label| prompts[0].prompt.trim().eq_ignore_ascii_case(label))
}

pub(crate) fn interactive_prompt(
    name: String,
    instructions: String,
    prompts: Vec<client::Prompt>,
) -> Result<AuthPrompt> {
    // A peer-controlled list is cloned into events and WebUI snapshots. Bound
    // both the number of inputs and their aggregate text before publishing it.
    let text_size = prompts.iter().map(|prompt| prompt.prompt.len()).try_fold(
        name.len().saturating_add(instructions.len()),
        |total, size| total.checked_add(size),
    );
    if prompts.len() > MAX_INTERACTIVE_PROMPTS
        || text_size.is_none_or(|size| size > MAX_INTERACTIVE_TEXT)
    {
        return Err(CoreError::new(
            "AUTH_PROMPT_LIMIT",
            "authentication",
            false,
            "authenticate",
            "Server authentication prompts exceed the supported limit",
        ));
    }
    Ok(AuthPrompt::KeyboardInteractive {
        name: sanitize_prompt(name),
        instructions: sanitize_prompt(instructions),
        prompts: prompts
            .into_iter()
            .map(|prompt| crate::Challenge {
                label: sanitize_prompt(prompt.prompt),
                echo: prompt.echo,
            })
            .collect(),
    })
}

fn sanitize_prompt(value: String) -> String {
    value
        .chars()
        .filter(|&ch| ch == '\n' || !ch.is_control())
        .take(4096)
        .collect()
}

async fn authenticate_password(
    handle: &mut SshHandle,
    endpoint: &Endpoint,
    context: &Context,
) -> Result<()> {
    let password = if let Some(password) = context.passwords.get(endpoint) {
        password
    } else {
        let AuthResponse::Answers(answers) = context
            .ask(AuthPrompt::Secret {
                label: format!("Password for {}", endpoint.user),
            })
            .await?
        else {
            return Err(CoreError::cancelled());
        };
        let mut answers = Zeroizing::new(answers);
        Zeroizing::new(answers.pop().ok_or_else(auth_error)?)
    };
    let result = handle
        .authenticate_password(endpoint.user.clone(), password.as_str())
        .await?;
    match result {
        client::AuthResult::Success => {
            context.passwords.remember(endpoint, password);
            Ok(())
        }
        _ => {
            context.passwords.forget(endpoint);
            Err(auth_error())
        }
    }
}

fn auth_error() -> CoreError {
    CoreError::new(
        "AUTH_FAILED",
        "authentication",
        false,
        "authenticate",
        "SSH authentication failed",
    )
}
