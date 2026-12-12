pub mod args;
pub mod download;
pub mod info;
pub mod localize;
pub mod progress;
pub mod versions;

pub use args::ItemSpec;

use std::fmt;
use std::path::Path;

use progress::Progress;
use tml_workshop::{CdnCache, Error, ItemId, ManifestId, Version, WorkshopClient};

#[derive(Debug)]
pub enum CliError {
    Library(Error),
    Message(String),
    Interrupted,
}

impl CliError {
    pub fn msg(msg: impl Into<String>) -> Self {
        CliError::Message(msg.into())
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Library(e) => write!(f, "{e}"),
            CliError::Message(m) => write!(f, "{m}"),
            CliError::Interrupted => write!(f, "interrupted"),
        }
    }
}

impl std::error::Error for CliError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CliError::Library(e) => Some(e),
            CliError::Message(_) | CliError::Interrupted => None,
        }
    }
}

/// パスの操作が失敗したことを、対象のパスと原因付きで伝える。
pub fn io_error(action: &str, path: &Path, source: std::io::Error) -> CliError {
    CliError::Message(format!("failed to {action} {}: {source}", path.display()))
}

impl From<Error> for CliError {
    fn from(e: Error) -> Self {
        CliError::Library(e)
    }
}

impl From<std::io::Error> for CliError {
    fn from(e: std::io::Error) -> Self {
        CliError::Library(e.into())
    }
}

impl From<serde_json::Error> for CliError {
    fn from(e: serde_json::Error) -> Self {
        CliError::Library(std::io::Error::new(std::io::ErrorKind::InvalidData, e).into())
    }
}

impl From<csv::Error> for CliError {
    fn from(e: csv::Error) -> Self {
        CliError::Library(std::io::Error::new(std::io::ErrorKind::InvalidData, e).into())
    }
}

pub fn init_tracing(verbose: u8) {
    let filter = match verbose {
        0 => "warn",
        1 => "tml_workshop=info,steam_vent_cdn=info",
        _ => {
            "debug,reqwest=warn,hyper=warn,hyper_util=warn,rustls=warn,rustls_platform_verifier=warn,tokio_tungstenite=warn"
        }
    };
    let env = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(filter));
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(env)
        .init();
}

/// Steam へ接続し、待ち時間の長い処理の間は spinner を出す。
pub async fn connect(
    progress: &Progress,
    cache: Option<CdnCache>,
) -> Result<WorkshopClient, CliError> {
    let spinner = progress.spinner("Connecting to Steam");
    let client = WorkshopClient::connect(cache).await?;
    spinner.finish();
    Ok(client)
}

pub async fn resolve_item(client: &WorkshopClient, spec: &ItemSpec) -> Result<ItemId, CliError> {
    match spec {
        ItemSpec::Id(id) => Ok(ItemId::new(*id)),
        ItemSpec::Slug(slug) => Ok(client.find_item_by_slug(slug).await?),
    }
}

pub async fn select_manifest_id(
    client: &WorkshopClient,
    progress: &Progress,
    item_id: ItemId,
    version: Option<&str>,
    manifest_id: Option<u64>,
) -> Result<ManifestId, CliError> {
    match (version, manifest_id) {
        (Some(version), None) => {
            let version = Version::parse(version).map_err(Error::from)?;
            let spinner = progress.spinner("Scanning versions");
            let resolved = client
                .find_version_observed(item_id, version, &|event| {
                    spinner.set_message(format!(
                        "Scanning versions {}/{}",
                        event.probed, event.total
                    ));
                })
                .await?;
            spinner.finish();
            Ok(resolved)
        }
        (None, Some(manifest_id)) => Ok(ManifestId::new(manifest_id)),
        (None, None) => Ok(client.fetch_latest_manifest_id(item_id).await?),
        (Some(_), Some(_)) => Err(CliError::msg(
            "--version and --manifest-id are mutually exclusive",
        )),
    }
}
