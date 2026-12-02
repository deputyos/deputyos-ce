// SPDX-License-Identifier: Apache-2.0
//! Exit codes, and how an error picks one.
//!
//! | Code | Meaning |
//! |---|---|
//! | 0 | ok |
//! | 1 | something went wrong |
//! | 2 | the command needs something else (a usage error, or a missing `--sha256`, `--pubkey` or `--trust-unverified`) |
//! | 4 | no such agent or image (or more than one matches) |
//! | 5 | something has to happen first (start the agent, import an image, install QEMU) |
//! | 6 | an address could not be reached |
//! | 7 | an image or manifest did not match its sha256 or signature |
//! | 130 | interrupted (Ctrl-C) |

use std::fmt;

use ce_host::agent_chat::ChatError;
use ce_host::library::TrustNeeded;
use ce_host::target::TargetError;
use ce_host::Precondition;
use ce_release::VerificationError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    General,
    Usage,
    NotFound,
    Precondition,
    Network,
    Verification,
    Interrupted,
}

impl Exit {
    #[cfg(test)]
    pub const ALL: [Exit; 7] = [
        Exit::General,
        Exit::Usage,
        Exit::NotFound,
        Exit::Precondition,
        Exit::Network,
        Exit::Verification,
        Exit::Interrupted,
    ];

    pub fn code(self) -> u8 {
        match self {
            Exit::General => 1,
            Exit::Usage => 2,
            Exit::NotFound => 4,
            Exit::Precondition => 5,
            Exit::Network => 6,
            Exit::Verification => 7,
            Exit::Interrupted => 130,
        }
    }

    /// The name used in JSON errors (`{"error":{"code": …}}`).
    pub fn name(self) -> &'static str {
        match self {
            Exit::General => "error",
            Exit::Usage => "usage",
            Exit::NotFound => "not_found",
            Exit::Precondition => "precondition",
            Exit::Network => "network",
            Exit::Verification => "verification",
            Exit::Interrupted => "interrupted",
        }
    }
}

/// An error that knows its exit code.
#[derive(Debug)]
pub struct CliError {
    pub exit: Exit,
    pub message: String,
}

impl CliError {
    pub fn new(exit: Exit, message: impl Into<String>) -> Self {
        Self {
            exit,
            message: message.into(),
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

/// `Err(CliError)` as an `anyhow::Error`.
pub fn fail<T>(exit: Exit, message: impl Into<String>) -> anyhow::Result<T> {
    Err(CliError::new(exit, message).into())
}

/// The exit code for an error: the one it carries, or one from what it is.
pub fn classify(error: &anyhow::Error) -> Exit {
    for cause in error.chain() {
        if let Some(cli) = cause.downcast_ref::<CliError>() {
            return cli.exit;
        }
        if cause.downcast_ref::<VerificationError>().is_some() {
            return Exit::Verification;
        }
        if cause.downcast_ref::<TrustNeeded>().is_some() {
            return Exit::Usage;
        }
        if cause.downcast_ref::<TargetError>().is_some() {
            return Exit::NotFound;
        }
        if cause.downcast_ref::<Precondition>().is_some() {
            return Exit::Precondition;
        }
        if let Some(chat) = cause.downcast_ref::<ChatError>() {
            return match chat {
                ChatError::NotFound => Exit::NotFound,
                ChatError::Transport(_) => Exit::Network,
                ChatError::Status(..) => Exit::General,
            };
        }
    }
    let text = format!("{error:#}").to_lowercase();
    if text.contains("signature verification failed") || text.contains("sha256 mismatch") {
        Exit::Verification
    } else if text.contains("could not download") || text.contains("connection refused") {
        Exit::Network
    } else {
        Exit::General
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_match_the_documented_table() {
        let codes: Vec<u8> = Exit::ALL.iter().map(|e| e.code()).collect();
        assert_eq!(codes, [1, 2, 4, 5, 6, 7, 130]);
    }

    #[test]
    fn errors_are_classified() {
        let carried: anyhow::Error = CliError::new(Exit::Precondition, "start it first").into();
        assert_eq!(classify(&carried.context("outer")), Exit::Precondition);
        let verify: anyhow::Error = VerificationError("sha256 mismatch".into()).into();
        assert_eq!(classify(&verify.context("importing")), Exit::Verification);
        let trust: anyhow::Error = TrustNeeded("give --sha256".into()).into();
        assert_eq!(classify(&trust), Exit::Usage);
        let missing: anyhow::Error = TargetError::NotFound {
            selector: "x".into(),
        }
        .into();
        assert_eq!(classify(&missing.context("finding")), Exit::NotFound);
        let first: anyhow::Error = Precondition("start it".into()).into();
        assert_eq!(classify(&first), Exit::Precondition);
        let offline: anyhow::Error = ChatError::Transport("refused".into()).into();
        assert_eq!(classify(&offline), Exit::Network);
        assert_eq!(
            classify(&anyhow::anyhow!("could not download https://x.test/a: dns")),
            Exit::Network
        );
        assert_eq!(classify(&anyhow::anyhow!("something else")), Exit::General);
    }
}
