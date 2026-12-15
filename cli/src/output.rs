//! Output contract shared by every command (FR-22).
//!
//! Rules:
//! * `stdout` carries results only — human tables, JSON, or a bare value.
//! * `stderr` carries progress, warnings and errors.
//! * `--raw` prints the bare value without a trailing newline so it can be used in
//!   `$(...)` directly.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    Human,
    Json,
}

#[derive(Debug, Clone, Copy)]
pub struct Output {
    pub format: Format,
    pub raw: bool,
}

impl Output {
    pub fn new(format: Format, raw: bool) -> Self {
        Self { format, raw }
    }

    fn human_mode(&self) -> bool {
        self.format == Format::Human && !self.raw
    }

    /// Print a human-facing line. Suppressed by `--raw` / `--format json`.
    pub fn line(&self, text: impl AsRef<str>) {
        if self.human_mode() {
            println!("{}", text.as_ref());
        }
    }

    /// Print a section heading (human mode only).
    pub fn heading(&self, text: impl AsRef<str>) {
        if self.human_mode() {
            println!("{}", text.as_ref());
            println!("{}", "─".repeat(text.as_ref().chars().count().max(8)));
        }
    }

    /// Print a bare value: newline-free with `--raw`, JSON when requested.
    pub fn value(&self, value: &str) {
        match (self.raw, self.format) {
            (true, _) => print!("{}", value),
            (false, Format::Json) => println!("{}", serde_json::to_string(value).unwrap_or_default()),
            (false, Format::Human) => println!("{}", value),
        }
    }

    /// Serialise a structured result.
    pub fn json<T: Serialize>(&self, value: &T) {
        match serde_json::to_string_pretty(value) {
            Ok(text) => println!("{}", text),
            Err(error) => eprintln!("failed to serialise output: {}", error),
        }
    }

}

/// Process exit codes (FR-23). Scripts branch on these instead of parsing text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitCode {
    Ok = 0,
    Failure = 1,
    Usage = 2,
    Ambiguous = 3,
    Auth = 4,
    Network = 5,
}

impl ExitCode {
    pub fn code(self) -> i32 {
        self as i32
    }
}

/// Error carrying the exit code a command should terminate with.
#[derive(Debug)]
pub struct CliError {
    pub message: String,
    pub exit: ExitCode,
}

impl CliError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit: ExitCode::Failure,
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit: ExitCode::Usage,
        }
    }

    pub fn ambiguous(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit: ExitCode::Ambiguous,
        }
    }

    pub fn auth(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit: ExitCode::Auth,
        }
    }

    pub fn network(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit: ExitCode::Network,
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

impl From<anyhow::Error> for CliError {
    fn from(error: anyhow::Error) -> Self {
        CliError::new(error.to_string())
    }
}

impl From<securefox_core::errors::Error> for CliError {
    fn from(error: securefox_core::errors::Error) -> Self {
        use securefox_core::errors::Error;
        match error {
            Error::InvalidPassword => CliError::auth("invalid master password"),
            // A wrong password surfaces as a decryption failure, not as
            // `InvalidPassword`, so both must map to the auth exit code.
            Error::Decryption(_) => CliError::auth("invalid master password"),
            Error::VaultNotFound => CliError::usage(
                "vault not found; run `sfox vault init` or `sfox sync clone <url>`",
            ),
            other => CliError::new(other.to_string()),
        }
    }
}
