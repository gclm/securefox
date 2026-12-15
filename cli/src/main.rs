//! SecureFox CLI — Bitwarden-`bw` style verb-first interface.
//!
//! Design notes live in `docs/specs/SPEC-SECUREFOX-001-optimization.md` (§3 CLI tree).

mod clipboard;
mod commands;
mod output;
mod session;

use std::path::PathBuf;
use std::process::exit;

use clap::{Args, Parser, Subcommand, ValueEnum};

use output::{CliError, ExitCode, Format, Output};
use session::VaultContext;

const GIT_HASH: &str = env!("GIT_HASH");
const GIT_BRANCH: &str = env!("GIT_BRANCH");
const BUILD_TIME: &str = env!("BUILD_TIME");
const GIT_DIRTY: &str = env!("GIT_DIRTY");
const RUSTC_VERSION: &str = env!("RUSTC_VERSION");
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_version() {
    let dirty = if GIT_DIRTY == "dirty" { "-dirty" } else { "" };
    println!("SecureFox {}", VERSION);
    println!("commit:  {}{} ({})", GIT_HASH, dirty, GIT_BRANCH);
    println!("built:   {}", BUILD_TIME);
    println!("rustc:   {}", RUSTC_VERSION);
}

/// Output format for structured commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    Human,
    Json,
}

impl From<OutputFormat> for Format {
    fn from(value: OutputFormat) -> Self {
        match value {
            OutputFormat::Human => Format::Human,
            OutputFormat::Json => Format::Json,
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "securefox",
    about = "Local-first password manager",
    disable_version_flag = true
)]
pub struct Cli {
    /// Vault directory [env: SECUREFOX_VAULT] (default: ~/.securefox)
    #[arg(long, global = true, env = "SECUREFOX_VAULT")]
    pub vault: Option<PathBuf>,

    /// Output format [env: SECUREFOX_FORMAT]
    #[arg(long, global = true, value_enum, default_value_t = OutputFormat::Human)]
    pub format: OutputFormat,

    /// Print only the bare value (mutually exclusive with --format json)
    #[arg(long, global = true)]
    pub raw: bool,

    /// Session token [env: SECUREFOX_SESSION] (reserved for the HTTP path)
    #[arg(long, global = true, env = "SECUREFOX_SESSION")]
    pub session: Option<String>,

    /// Disable ANSI colours [env: NO_COLOR]
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Verbose logging to stderr
    #[arg(short = 'v', long, global = true)]
    pub verbose: bool,

    /// Print version information
    #[arg(short = 'V', long = "version", global = true)]
    pub version: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Unlock the service and remember the session (run once per terminal session)
    Login,

    /// Lock the service and forget the stored session
    Logout,

    /// Service, lock and sync state at a glance
    Status,

    /// Audit password health (read-only; finds breached, reused, weak, stale, 2FA gaps)
    Audit(AuditArgs),

    /// Generate a random password
    #[command(alias = "gen")]
    Generate(GenerateArgs),

    /// Print a shell completion script
    Completion(CompletionArgs),

    /// Vault lifecycle
    Vault {
        #[command(subcommand)]
        command: VaultCommand,
    },

    /// Items: logins, cards, notes, identities
    Item {
        #[command(subcommand)]
        command: ItemCommand,
    },

    /// Folders
    Folder {
        #[command(subcommand)]
        command: FolderCommand,
    },

    /// Git synchronisation
    Sync {
        #[command(subcommand)]
        command: Option<SyncCommand>,
    },

    /// Background service (launchd on macOS)
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
}

#[derive(Args, Debug)]
pub struct AuditArgs {
    /// Skip the network breach lookup (only run offline checks)
    #[arg(long)]
    pub offline: bool,

    /// Comma-separated subset: breached,reused,weak,stale,no2fa
    #[arg(long, value_name = "CHECKS")]
    pub only: Option<String>,

    /// Days without a password change before an item counts as stale
    #[arg(long, default_value_t = 365)]
    pub min_age: u32,
}

#[derive(Args, Debug)]
pub struct GenerateArgs {
    /// Password length
    #[arg(short = 'l', long, default_value_t = 20)]
    pub length: usize,

    #[arg(long)]
    pub no_numbers: bool,

    #[arg(long)]
    pub no_symbols: bool,

    #[arg(long)]
    pub no_uppercase: bool,

    #[arg(long)]
    pub no_lowercase: bool,

    /// Avoid look-alike characters (O/0, l/1)
    #[arg(long)]
    pub exclude_similar: bool,
}

#[derive(Args, Debug)]
pub struct CompletionArgs {
    #[arg(value_enum)]
    pub shell: Shell,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
}

#[derive(Subcommand, Debug)]
pub enum VaultCommand {
    /// Create a new vault
    Init {
        /// Git remote to sync with
        #[arg(long)]
        remote: Option<String>,
        /// Key derivation function
        #[arg(long, default_value = "argon2")]
        kdf: String,
    },

    /// Verify the master password without starting a session
    Verify,

    /// Import items from another password manager
    Import {
        file: PathBuf,
        #[arg(long, default_value = "bitwarden")]
        from: String,
    },

    /// Export items
    Export {
        file: PathBuf,
        #[arg(long, default_value = "bitwarden")]
        to: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum ItemCommand {
    /// List items
    List {
        /// Free-text query over name, username, URIs and notes
        query: Option<String>,
        #[arg(short = 't', long = "type")]
        item_type: Option<String>,
        #[arg(short = 'f', long)]
        folder: Option<String>,
        #[arg(long)]
        favorite: bool,
    },

    /// Show one item
    Get {
        query: String,
        /// Reveal the password instead of masking it
        #[arg(long)]
        reveal: bool,
        /// Copy the password instead of printing it
        #[arg(short = 'c', long)]
        copy: bool,
        /// Print only this field (username|password|totp|totp-uri|uri|notes|name); totp = live 6-digit code
        #[arg(long)]
        field: Option<String>,
    },

    /// Create an item
    Create {
        #[arg(long)]
        name: Option<String>,
        #[arg(short = 't', long = "type", default_value = "login")]
        item_type: String,
        #[arg(short = 'u', long)]
        username: Option<String>,
        #[arg(short = 'p', long)]
        password: Option<String>,
        /// Generate the password instead of supplying one
        #[arg(short = 'g', long)]
        generate: bool,
        #[arg(long = "url")]
        urls: Vec<String>,
        #[arg(long)]
        totp: Option<String>,
        #[arg(short = 'f', long)]
        folder: Option<String>,
        #[arg(long)]
        favorite: bool,
        /// Read the item as JSON from a file (`-` for stdin)
        #[arg(long = "from-json")]
        from_json: Option<PathBuf>,
    },

    /// Edit an item
    Edit {
        query: String,
        #[arg(long = "name")]
        name: Option<String>,
        #[arg(short = 'u', long)]
        username: Option<String>,
        #[arg(short = 'p', long)]
        password: Option<String>,
        #[arg(short = 'g', long)]
        generate: bool,
        #[arg(long = "url")]
        urls: Vec<String>,
        #[arg(long)]
        totp: Option<String>,
        #[arg(short = 'f', long)]
        folder: Option<String>,
        #[arg(long)]
        favorite: Option<bool>,
        /// Read the item as JSON from a file (`-` for stdin)
        #[arg(long = "from-json")]
        from_json: Option<PathBuf>,
    },

    /// Delete an item
    Delete {
        query: String,
        #[arg(short = 'f', long)]
        force: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum FolderCommand {
    List,
    Create { name: String },
    /// Rename a folder
    Rename {
        name: String,
        /// New name
        #[arg(long)]
        to: String,
    },
    Delete {
        name: String,
        #[arg(short = 'f', long)]
        force: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum SyncCommand {
    /// Pull from upstream and align (default)
    Pull {
        #[arg(long, default_value = "merge")]
        strategy: String,
        #[arg(long)]
        dry_run: bool,
    },

    /// Pull, then push; stops at the first failure
    Full {
        #[arg(long)]
        dry_run: bool,
    },

    /// Show sync state without touching the network
    Status {
        /// Refresh remote-tracking refs first
        #[arg(long)]
        fetch: bool,
        /// Print only the last sync timestamp
        #[arg(long)]
        last: bool,
    },

    /// Push local commits
    Push {
        #[arg(long)]
        dry_run: bool,
    },

    /// Resolve a pending merge
    Resolve {
        #[arg(long)]
        list: bool,
        #[arg(long)]
        theirs: bool,
        #[arg(long)]
        ours: bool,
        #[arg(long)]
        abort: bool,
    },

    /// Recent sync commits
    Log {
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },

    /// Show or change the remote
    Remote {
        url: Option<String>,
        #[arg(long)]
        unset: bool,
        #[arg(long)]
        test: bool,
    },

    /// Clone a vault from a remote
    Clone {
        url: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },

    /// Automatic sync configuration
    Auto {
        #[arg(value_enum)]
        mode: Option<AutoMode>,
        #[arg(long, default_value_t = 600)]
        interval: u64,
    },

    /// Diagnose the sync setup
    Doctor,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum AutoMode {
    On,
    Off,
}

#[derive(Subcommand, Debug)]
pub enum ServiceCommand {
    /// Register the launchd agent (writes the plist; does not start it)
    Install,
    /// Stop and remove the launchd agent
    Uninstall,
    /// Start the registered agent
    Start,
    /// Stop the running agent
    Stop,
    /// Stop, then start
    Restart,
    Status,
    /// Tail the service logs
    Logs {
        #[arg(short = 'n', long, default_value_t = 50)]
        lines: usize,
        #[arg(short = 'f', long)]
        follow: bool,
    },
    /// Internal: run the service in the foreground
    #[command(hide = true)]
    Run {
        #[arg(short = 'p', long, default_value_t = 8787)]
        port: u16,
        #[arg(short = 'H', long, default_value = "127.0.0.1")]
        host: String,
        #[arg(short = 't', long, default_value_t = 1800)]
        timeout: u64,
    },
}

fn main() {
    let cli = Cli::parse();

    if cli.version {
        print_version();
        return;
    }

    // `--raw` and `--format json` cannot both describe the same output.
    if cli.raw && cli.format == OutputFormat::Json {
        eprintln!("error: --raw and --format json are mutually exclusive");
        exit(ExitCode::Usage.code());
    }

    // Colour is currently only used to decide whether to decorate human output; the
    // CLI never emits ANSI escapes today, so the flag is validated but unused.
    let _ = cli.no_color;
    let output = Output::new(cli.format.into(), cli.raw);

    let command = match cli.command {
        Some(command) => command,
        None => {
            use clap::CommandFactory;
            let mut cmd = Cli::command();
            let _ = cmd.print_help();
            println!();
            return;
        }
    };

    let ctx = match VaultContext::new(cli.vault, output) {
        Ok(ctx) => ctx,
        Err(error) => {
            eprintln!("error: {}", error);
            exit(error.exit.code());
        }
    };

    let result = match command {
        Command::Login => commands::vault::login(&ctx),
        Command::Logout => commands::vault::logout(&ctx),
        Command::Status => commands::status::run(&ctx),
        Command::Audit(args) => commands::audit::run(&ctx, args),
        Command::Generate(args) => commands::generate::run(&ctx, args),
        Command::Completion(args) => commands::completion::run(&ctx, args),
        Command::Vault { command } => commands::vault::run(&ctx, command),
        Command::Item { command } => commands::item::run(&ctx, command),
        Command::Folder { command } => commands::folder::run(&ctx, command),
        Command::Sync { command } => commands::sync::run(&ctx, command),
        Command::Service { command } => commands::service::run(&ctx, command),
    };

    match result {
        Ok(()) => exit(ExitCode::Ok.code()),
        Err(error) => {
            // An empty message means the command already printed its own report (audit
            // uses this so the exit code can mean "findings present" without a stray line).
            if !error.message.is_empty() {
                eprintln!("error: {}", error.message);
            }
            exit(error.exit.code());
        }
    }
}

#[allow(dead_code)]
fn _assert_cli_error_type(_: CliError) {}
