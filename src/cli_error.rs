//! Typed automation failures: a stable `code` for `--json` output and a process exit code.
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// Invalid command line or local input file.
    Usage,
    /// The server refused the request as invalid (other 4xx).
    Rejected,
    /// No usable profile, configuration, or credential.
    Config,
    /// The credential was rejected or lacks the scope (401/403).
    Auth,
    /// The organization, integration, or route does not exist (404).
    NotFound,
    /// A collection is already running (409).
    Conflict,
    /// The server could not be reached or timed out.
    Network,
    /// The server failed, redirected, or answered with something unreadable.
    Server,
    /// Anything not classified above.
    Internal,
}

impl ErrorKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Rejected => "rejected",
            Self::Config => "config",
            Self::Auth => "auth",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::Network => "network",
            Self::Server => "server",
            Self::Internal => "internal",
        }
    }
    pub fn exit_code(self) -> i32 {
        match self {
            Self::Internal => 1,
            Self::Usage | Self::Rejected => 2,
            Self::Config => 3,
            Self::Auth => 4,
            Self::NotFound => 5,
            Self::Conflict => 6,
            Self::Network => 7,
            Self::Server => 8,
        }
    }
}

#[derive(Debug)]
pub struct CliError {
    pub kind: ErrorKind,
    message: String,
}
impl CliError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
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

/// Shorthand for `Err(CliError)` as an `anyhow::Error`.
pub fn fail<T>(kind: ErrorKind, message: impl Into<String>) -> anyhow::Result<T> {
    Err(CliError::new(kind, message).into())
}

/// Classify an unclassified error by the stage it came from; keep an existing classification.
pub fn classify<T>(result: anyhow::Result<T>, kind: ErrorKind) -> anyhow::Result<T> {
    result.map_err(|error| {
        if error.is::<CliError>() {
            error
        } else {
            CliError::new(kind, error.to_string()).into()
        }
    })
}

pub fn kind_of(error: &anyhow::Error) -> ErrorKind {
    error
        .downcast_ref::<CliError>()
        .map_or(ErrorKind::Internal, |e| e.kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classification_keeps_the_innermost_kind_and_codes_are_distinct() {
        let inner: anyhow::Result<()> = fail(ErrorKind::Auth, "denied");
        let error = classify(inner, ErrorKind::Config).unwrap_err();
        assert_eq!(kind_of(&error), ErrorKind::Auth);
        let plain: anyhow::Result<()> = Err(anyhow::anyhow!("Unknown profile"));
        let error = classify(plain, ErrorKind::Config).unwrap_err();
        assert_eq!(kind_of(&error), ErrorKind::Config);
        assert_eq!(error.to_string(), "Unknown profile");
        assert_eq!(kind_of(&anyhow::anyhow!("x")), ErrorKind::Internal);
        let kinds = [
            ErrorKind::Usage,
            ErrorKind::Config,
            ErrorKind::Auth,
            ErrorKind::NotFound,
            ErrorKind::Conflict,
            ErrorKind::Network,
            ErrorKind::Server,
            ErrorKind::Internal,
        ];
        let codes: std::collections::HashSet<_> = kinds.iter().map(|k| k.exit_code()).collect();
        assert_eq!(codes.len(), kinds.len());
        assert!(!codes.contains(&0));
    }
}
