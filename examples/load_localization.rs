//! 最新マニフェストから指定カルチャーのローカライズを読み込む例。
//!
//! 実行には Steam への接続が必要。

use tml_workshop::WorkshopClient;

#[tokio::main]
async fn main() -> Result<(), tml_workshop::Error> {
    let client = WorkshopClient::connect(None).await?;
    let item_id = client.find_item_by_slug("ExternalLocalizer").await?;
    let manifest_id = client.fetch_latest_manifest_id(item_id).await?;
    let files = client.load_localization(manifest_id, "ja-JP").await?;

    for file in files {
        println!("{} ({})", file.path(), file.culture_prefix().prefix);
        for entry in file.flatten_with_locations()? {
            println!(
                "{} = {} (key line {}, value lines {}..={})",
                entry.key,
                entry.value,
                entry.key_line,
                entry.value_range.start,
                entry.value_range.end
            );
        }
        // 原文が必要なら file.source() を使う。
    }

    Ok(())
}
