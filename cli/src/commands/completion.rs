//! `sfox completion <shell>` — emit a completion script on stdout.

use clap::CommandFactory;

use crate::output::CliError;
use crate::session::VaultContext;
use crate::{Cli, CompletionArgs, Shell};

pub fn run(_ctx: &VaultContext, args: CompletionArgs) -> Result<(), CliError> {
    let mut command = Cli::command();
    let bin = command.get_name().to_string();

    match args.shell {
        Shell::Bash => clap_complete::generate(
            clap_complete::Shell::Bash,
            &mut command,
            bin,
            &mut std::io::stdout(),
        ),
        Shell::Zsh => clap_complete::generate(
            clap_complete::Shell::Zsh,
            &mut command,
            bin,
            &mut std::io::stdout(),
        ),
        Shell::Fish => clap_complete::generate(
            clap_complete::Shell::Fish,
            &mut command,
            bin,
            &mut std::io::stdout(),
        ),
    }

    Ok(())
}
