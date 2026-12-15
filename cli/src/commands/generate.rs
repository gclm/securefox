//! `sfox generate` — random password with an explicit character policy.

use crate::clipboard;
use crate::output::CliError;
use crate::session::VaultContext;
use crate::GenerateArgs;

pub fn run(ctx: &VaultContext, args: GenerateArgs) -> Result<(), CliError> {
    if args.length < 4 {
        return Err(CliError::usage("length must be at least 4"));
    }

    let lowercase = !args.no_lowercase;
    let uppercase = !args.no_uppercase;
    let numbers = !args.no_numbers;
    let symbols = !args.no_symbols;

    if !(lowercase || uppercase || numbers || symbols) {
        return Err(CliError::usage(
            "at least one character class must be enabled",
        ));
    }

    let generator = passwords::PasswordGenerator {
        length: args.length,
        numbers,
        lowercase_letters: lowercase,
        uppercase_letters: uppercase,
        symbols,
        spaces: false,
        exclude_similar_characters: args.exclude_similar,
        strict: true,
    };

    let password = generator
        .generate_one()
        .map_err(|error| CliError::new(format!("password generation failed: {}", error)))?;

    ctx.output.value(&password);
    Ok(())
}

/// Copy a secret without printing it. Used by `item get --copy`.
pub fn copy_secret(ctx: &VaultContext, text: &str) -> Result<(), CliError> {
    if !clipboard::copy_with_wipe(text, 30) {
        return Err(CliError::new(
            "no clipboard tool available; re-run without --copy",
        ));
    }

    if ctx.output.format == crate::output::Format::Human && !ctx.output.raw {
        eprintln!("copied to clipboard (clears in 30s)");
    }
    Ok(())
}
