use std::fmt::Display;

use tml_workshop::{CdnCache, ItemDetails, TML_APP_ID};

use super::CliError;
use super::args::InfoArgs;
use super::progress::Progress;

pub async fn run(
    args: InfoArgs,
    cache: Option<CdnCache>,
    progress: &Progress,
) -> Result<(), CliError> {
    let client = super::connect(progress, cache).await?;
    let item_id = super::resolve_item(&client, &args.item).await?;
    let details = client.fetch_item_details(item_id).await?;
    validate_item(&details)?;
    let latest = client.fetch_latest_manifest_id(item_id).await?;

    println!("Item ID:        {}", details.publishedfileid);
    println!("Title:          {}", details.title);
    println!("Description:    {}", truncated(&details.description));
    println!("Consumer AppID: {}", opt(&details.consumer_appid));
    println!("Creator AppID:  {}", opt(&details.creator_appid));
    println!("Manifest ID:    {}", opt(&details.manifest_id));
    println!("File name:      {}", opt(&details.filename));
    println!("Preview URL:    {}", opt(&details.preview_url));
    println!("Time created:   {}", opt(&details.time_created));
    println!("Time updated:   {}", opt(&details.time_updated));
    println!("Creator:        {}", opt(&details.creator));
    println!("Tags:           {}", details.tags.join(", "));
    println!("Latest Manifest:{latest}");

    Ok(())
}

fn validate_item(details: &ItemDetails) -> Result<(), CliError> {
    match details.consumer_appid {
        Some(app_id) if app_id == TML_APP_ID => Ok(()),
        Some(app_id) => Err(CliError::msg(format!(
            "item {} ({}) is not a tModLoader workshop item (consumer appid {app_id}, expected {TML_APP_ID})",
            details.publishedfileid, details.title
        ))),
        None => Ok(()),
    }
}

fn opt<T: Display>(value: &Option<T>) -> String {
    value
        .as_ref()
        .map(|v| v.to_string())
        .unwrap_or_else(|| "-".to_string())
}

fn truncated(value: &Option<String>) -> String {
    const MAX: usize = 200;

    match value {
        Some(text) if text.len() > MAX => {
            let mut end = MAX;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}...", &text[..end])
        }
        Some(text) => text.clone(),
        None => "-".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(consumer_appid: Option<u32>) -> ItemDetails {
        ItemDetails {
            publishedfileid: 2986383249,
            result: Some(1),
            title: "External Localizer".to_string(),
            description: None,
            consumer_appid,
            creator_appid: Some(0),
            manifest_id: None,
            preview_url: None,
            file_url: None,
            filename: None,
            file_type: Some(0),
            time_created: None,
            time_updated: None,
            creator: None,
            tags: Vec::new(),
        }
    }

    #[test]
    fn accepts_tmodloader_items() {
        validate_item(&details(Some(TML_APP_ID))).expect("tModLoader item");
    }

    #[test]
    fn rejects_items_from_other_games() {
        let error = validate_item(&details(Some(270880))).expect_err("other game");
        let message = error.to_string();
        assert!(message.contains("not a tModLoader workshop item"));
        assert!(message.contains("270880"));
    }

    #[test]
    fn accepts_items_without_consumer_appid() {
        validate_item(&details(None)).expect("missing consumer appid");
    }
}
