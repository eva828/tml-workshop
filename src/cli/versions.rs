use tml_workshop::CdnCache;

use super::CliError;
use super::args::VersionsArgs;
use super::progress::Progress;

pub async fn run(
    args: VersionsArgs,
    cache: Option<CdnCache>,
    progress: &Progress,
) -> Result<(), CliError> {
    let client = super::connect(progress, cache).await?;
    let item_id = super::resolve_item(&client, &args.item).await?;
    let versions = client.list_versions(item_id, args.limit).await?;

    for entry in versions {
        println!("{}", entry.version);
    }

    Ok(())
}
