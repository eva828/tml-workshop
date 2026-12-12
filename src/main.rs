mod cli;

use std::path::PathBuf;

use clap::Parser;
use steam_vent_cdn::error::WorkshopError;
use tml_workshop::{CdnCache, Error, SteamVentError};

use cli::args::{Cli, Command};

fn main() {
    let args = Cli::parse();
    cli::init_tracing(args.verbose);

    let cache = resolve_cache(args.no_cache);

    let runtime = tokio::runtime::Runtime::new().expect("failed to initialize tokio runtime");
    let result = runtime.block_on(run(args.command, cache));
    if let Err(error) = result {
        eprint!("{}", format_report(&error));
        std::process::exit(1);
    }
}

fn format_report(error: &cli::CliError) -> String {
    let mut report = match error {
        cli::CliError::Library(error) => error.describe(),
        other => format!("error: {other}\n"),
    };
    if let Some(hint) = hint(error) {
        report.push_str(&format!("hint: {hint}\n"));
    }
    report
}

fn hint(error: &cli::CliError) -> Option<&'static str> {
    let cli::CliError::Library(error) = error else {
        return None;
    };
    match error {
        Error::Cdn(SteamVentError::Workshop(WorkshopError::ItemNotFoundBySlug(_))) => {
            Some("pass the numeric item ID, or check the workshop item name")
        }
        Error::Cdn(SteamVentError::Workshop(WorkshopError::AmbiguousSlug(..))) => {
            Some("pass the numeric item ID to choose one item")
        }
        _ => None,
    }
}

fn resolve_cache(no_cache: bool) -> Option<CdnCache> {
    if no_cache {
        return None;
    }
    let dir = std::env::var("TML_WORKSHOP_CACHE_DIR")
        .ok()
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| directories::BaseDirs::new().map(|b| b.cache_dir().join("tml-workshop")))?;
    Some(CdnCache::new(dir))
}

async fn run(command: Command, cache: Option<CdnCache>) -> Result<(), cli::CliError> {
    match command {
        Command::Info(args) => cli::info::run(args, cache).await,
        Command::Versions(args) => cli::versions::run(args, cache).await,
        Command::Download(args) => cli::download::run(args, cache).await,
        Command::Localize(args) => cli::localize::run(args, cache).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library_error(error: Error) -> cli::CliError {
        cli::CliError::Library(error)
    }

    #[test]
    fn report_includes_cause_chain_and_hint() {
        let error = library_error(Error::Cdn(SteamVentError::Workshop(
            WorkshopError::ItemNotFoundBySlug("no-such-mod".to_string()),
        )));

        let report = format_report(&error);
        assert_eq!(
            report,
            "error: CDN / Steam API error\n  caused by: Workshop error\n  caused by: No workshop item found with slug 'no-such-mod'\nhint: pass the numeric item ID, or check the workshop item name\n"
        );
    }

    #[test]
    fn report_does_not_repeat_an_io_cause() {
        let error = library_error(Error::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "permission denied",
        )));

        let report = format_report(&error);
        assert_eq!(report, "error: I/O error\n  caused by: permission denied\n");
    }

    #[test]
    fn report_without_known_hint_has_no_hint_line() {
        let error = library_error(Error::NoTmodEntry(tml_workshop::ManifestId::new(42)));

        let report = format_report(&error);
        assert_eq!(report, "error: no .tmod entry found in manifest 42\n");
    }
}
