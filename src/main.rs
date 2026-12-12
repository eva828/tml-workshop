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
    let progress = cli::progress::Progress::new(args.no_progress);

    let runtime = tokio::runtime::Runtime::new().expect("failed to initialize tokio runtime");
    let result = runtime.block_on(async {
        tokio::select! {
            result = run(args.command, cache, &progress) => result,
            _ = tokio::signal::ctrl_c() => Err(cli::CliError::Interrupted),
        }
    });
    match result {
        Ok(()) => {}
        Err(cli::CliError::Interrupted) => {
            eprintln!("interrupted");
            std::process::exit(130);
        }
        Err(error) => {
            eprint!("{}", format_report(&error));
            std::process::exit(1);
        }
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
        Error::VersionNotFound { .. } => {
            Some("run 'tml-workshop versions <ITEM>' to list the available versions")
        }
        Error::UnexpectedContentLayout { .. } => Some(
            "the manifest has multiple .tmod files for one branch, so the build cannot be chosen",
        ),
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

async fn run(
    command: Command,
    cache: Option<CdnCache>,
    progress: &cli::progress::Progress,
) -> Result<(), cli::CliError> {
    match command {
        Command::Info(args) => cli::info::run(args, cache, progress).await,
        Command::Versions(args) => cli::versions::run(args, cache, progress).await,
        Command::Download(args) => cli::download::run(args, cache, progress).await,
        Command::Localize(args) => cli::localize::run(args, cache, progress).await,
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

    #[test]
    fn version_hint_points_at_versions_subcommand() {
        let error = library_error(Error::VersionNotFound {
            item_id: tml_workshop::ItemId::new(2986383249),
            version: "9.9.9".to_string(),
            probes: 4,
            below: None,
            above: None,
        });

        let report = format_report(&error);
        assert!(report.contains("tml-workshop versions <ITEM>"));
        assert!(report.contains("probed 4 generation(s)"));
    }
}
