//! 最新バージョンの `.tmod` を一時ディレクトリへ保存する例。
//!
//! 実行には Steam への接続が必要。

use std::path::PathBuf;

use tml_workshop::WorkshopClient;

#[tokio::main]
async fn main() -> Result<(), tml_workshop::Error> {
    let client = WorkshopClient::connect(None).await?;
    let item_id = client.find_item_by_slug("ExternalLocalizer").await?;
    let manifest_id = client.fetch_latest_manifest_id(item_id).await?;
    let manifest = client.fetch_manifest_by_id(manifest_id).await?;
    let entry = client
        .pick_latest_tmod(&manifest)
        .await?
        .ok_or(tml_workshop::Error::NoTmodEntry(manifest_id))?;

    let file_name = entry
        .filename
        .rsplit('/')
        .next()
        .unwrap_or("external-localizer.tmod");
    let output: PathBuf = std::env::temp_dir().join(file_name);

    let file = tokio::fs::File::create(&output).await?;
    let bytes = client.save_tmod(&entry, file).await?;
    println!("Saved {} ({} bytes)", output.display(), bytes);

    let mut tmod = client.reader_for(&entry)?;
    let header = tmod.parse_header().await?;
    println!(
        "{} {} (tModLoader {})",
        header.mod_name, header.mod_version, header.tml_version
    );

    Ok(())
}
