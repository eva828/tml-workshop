use tabled::{builder::Builder, settings::Style};
use time::{OffsetDateTime, macros::format_description};
use tml_workshop::{CdnCache, VersionEntry};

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
    let spinner = progress.spinner("Scanning versions");
    let versions = client
        .list_versions_observed(item_id, args.limit, &|event| {
            spinner.set_message(format!(
                "Scanning versions {}/{}",
                event.probed, event.total
            ));
        })
        .await?;
    spinner.finish();

    println!("{}", render_versions(&versions)?);
    Ok(())
}

fn render_versions(versions: &[VersionEntry]) -> Result<String, CliError> {
    let mut builder = Builder::new();
    builder.push_record(["VERSION", "MANIFEST ID", "UPDATED"]);

    for version in versions {
        builder.push_record([
            version.version.to_string(),
            version.manifest_id.raw().to_string(),
            format_date(version.updated)?,
        ]);
    }

    let mut table = builder.build();
    table.with(Style::blank());
    Ok(table.to_string())
}

fn format_date(timestamp: u32) -> Result<String, CliError> {
    const FORMAT: &[time::format_description::BorrowedFormatItem<'_>] =
        format_description!("[year]-[month]-[day]");

    let datetime = OffsetDateTime::from_unix_timestamp(i64::from(timestamp))
        .map_err(|e| CliError::msg(format!("invalid change history timestamp {timestamp}: {e}")))?;
    datetime
        .format(FORMAT)
        .map_err(|e| CliError::msg(format!("failed to format timestamp {timestamp}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tml_workshop::{ManifestId, Version};

    fn entry(version: &str, manifest_id: u64, updated: u32) -> VersionEntry {
        VersionEntry {
            version: Version::parse(version).expect("version"),
            manifest_id: ManifestId::new(manifest_id),
            updated,
        }
    }

    #[test]
    fn renders_three_columns_with_header() {
        let rows = vec![
            entry("0.1.14.11", 6272043491709940234, 1767225600),
            entry("0.1.14.10", 6188471120398334931, 1764547200),
        ];
        let table = render_versions(&rows).expect("render");

        // 罫線なし・桁揃え・末尾改行なしを完全一致で固定する
        assert_eq!(
            table,
            concat!(
                " VERSION     MANIFEST ID           UPDATED    \n",
                " 0.1.14.11   6272043491709940234   2026-01-01 \n",
                " 0.1.14.10   6188471120398334931   2025-12-01 ",
            )
        );
    }

    #[test]
    fn formats_dates_in_utc() {
        assert_eq!(format_date(0).expect("epoch"), "1970-01-01");
        assert_eq!(format_date(1767225600).expect("date"), "2026-01-01");
    }
}
