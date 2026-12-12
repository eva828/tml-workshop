use console::Term;
use hjson_edit::{Format, HjsonDocument, HjsonDocumentMerge, HjsonObjectPath};
use tabled::{
    builder::Builder,
    settings::{Style, Width, peaker::PriorityMax},
};
use tml_workshop::{CdnCache, LocalizationFile};

use super::CliError;
use super::args::{LocalizeArgs, OutputFormat};
use super::progress::Progress;

pub async fn run(
    args: LocalizeArgs,
    cache: Option<CdnCache>,
    progress: &Progress,
) -> Result<(), CliError> {
    let client = super::connect(progress, cache).await?;
    let item_id = super::resolve_item(&client, &args.item).await?;
    let manifest_id = super::select_manifest_id(
        &client,
        progress,
        item_id,
        args.version.as_deref(),
        args.manifest_id,
    )
    .await?;

    // load_localization は該当ファイルが無い場合にエラーを返すため、戻り値は必ず非空。
    let files = client.load_localization(manifest_id, &args.culture).await?;

    match args.format {
        OutputFormat::Hjson => output_hjson(&files),
        OutputFormat::Json => output_json(&files),
        OutputFormat::Csv => output_csv(&files),
        OutputFormat::Table => output_table(&files),
    }
}

fn output_hjson(files: &[LocalizationFile]) -> Result<(), CliError> {
    if let [file] = files {
        print_raw(file.source());
        return Ok(());
    }

    let merged = merge_files(files)?;
    print_merged(&merged)
}

fn merge_files(files: &[LocalizationFile]) -> Result<HjsonDocument, CliError> {
    let merge_error =
        |e: hjson_edit::HjsonEditError| CliError::msg(format!("failed to merge localization: {e}"));
    let mut doc = HjsonDocument::parse("{}").map_err(merge_error)?;
    for file in files {
        let prefix = file.culture_prefix().prefix.as_str();
        let path = HjsonObjectPath::parse(prefix).map_err(merge_error)?;
        doc = doc
            .merge_from(&path, file.document())
            .map_err(merge_error)?;
    }
    Ok(doc)
}

fn print_merged(merged: &HjsonDocument) -> Result<(), CliError> {
    println!("{}", render_merged(merged)?);
    Ok(())
}

fn render_merged(merged: &HjsonDocument) -> Result<String, CliError> {
    let render_error = |e: hjson_edit::HjsonEditError| {
        CliError::msg(format!("failed to render merged hjson: {e}"))
    };
    let ast = merged.ast().map_err(render_error)?;
    let formatted = ast.format(&hjson_edit::FormatConfig::default());
    Ok(hjson_edit::RedNode::new_root(formatted).text().to_string())
}

fn output_json(files: &[LocalizationFile]) -> Result<(), CliError> {
    let mut root = serde_json::Map::new();
    for file in files {
        let mut entries = serde_json::Map::new();
        for (key, value) in flatten_sorted(file)? {
            entries.insert(key, serde_json::Value::String(value));
        }

        let mut file_obj = serde_json::Map::new();
        file_obj.insert(
            "culture".to_string(),
            serde_json::Value::String(file.culture_prefix().culture.clone()),
        );
        file_obj.insert(
            "prefix".to_string(),
            serde_json::Value::String(file.culture_prefix().prefix.clone()),
        );
        file_obj.insert("entries".to_string(), serde_json::Value::Object(entries));
        root.insert(file.path().to_string(), serde_json::Value::Object(file_obj));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::Value::Object(root))?
    );
    Ok(())
}

fn output_csv(files: &[LocalizationFile]) -> Result<(), CliError> {
    let mut writer = csv::Writer::from_writer(std::io::stdout());
    writer.write_record(["path", "culture", "prefix", "key", "value"])?;

    for file in files {
        for (key, value) in flatten_sorted(file)? {
            writer.write_record([
                file.path(),
                file.culture_prefix().culture.as_str(),
                file.culture_prefix().prefix.as_str(),
                key.as_str(),
                value.as_str(),
            ])?;
        }
    }
    writer.flush()?;
    Ok(())
}

fn output_table(files: &[LocalizationFile]) -> Result<(), CliError> {
    let mut rows: Vec<[String; 4]> = Vec::new();
    for file in files {
        for (key, value) in flatten_sorted(file)? {
            rows.push([
                file.path().to_string(),
                file.culture_prefix().culture.clone(),
                key,
                value,
            ]);
        }
    }

    println!("{}", render_table(&rows, terminal_width()));
    Ok(())
}

fn terminal_width() -> Option<usize> {
    Term::stdout()
        .size_checked()
        .map(|(_, columns)| columns as usize)
}

fn render_table(rows: &[[String; 4]], width: Option<usize>) -> String {
    let mut builder = Builder::new();
    builder.push_record(["path", "culture", "key", "value"]);

    for row in rows {
        builder.push_record(row);
    }

    let mut table = builder.build();
    table.with(Style::modern());
    if let Some(width) = width {
        table.with(
            Width::wrap(width)
                .keep_words(true)
                .priority(PriorityMax::left()),
        );
    }
    table.to_string()
}

fn flatten_sorted(loc: &LocalizationFile) -> Result<Vec<(String, String)>, CliError> {
    let mut flat: Vec<(String, String)> = loc
        .flatten()
        .map_err(tml_workshop::Error::from)?
        .into_iter()
        .collect();
    flat.sort_unstable();
    Ok(flat)
}

fn print_raw(text: &str) {
    print!("{text}");
    if !text.ends_with('\n') {
        println!();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hjson_edit::{HjsonDocumentEdit, HjsonValue};

    fn localized(path: &str, content: &str) -> LocalizationFile {
        LocalizationFile::parse_with(path, content, &["ja-JP", "en-US"]).expect("parse")
    }

    fn value(doc: &HjsonDocument, dotted: &str) -> HjsonValue {
        doc.get(HjsonObjectPath::parse(dotted).unwrap())
            .expect("value")
    }

    #[test]
    fn table_keeps_natural_width_without_a_terminal() {
        let rows = vec![[
            "Localization/ja-JP_Mods.Example.hjson".to_string(),
            "ja-JP".to_string(),
            "Mods.Example.Items.Sword.DisplayName".to_string(),
            "x".repeat(200),
        ]];
        let table = render_table(&rows, None);
        let longest = table
            .lines()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or(0);
        assert!(longest > 200, "should not wrap without a width: {longest}");
    }

    #[test]
    fn table_wraps_long_values_to_the_terminal_width() {
        let rows = vec![[
            "Localization/ja-JP_Mods.Example.hjson".to_string(),
            "ja-JP".to_string(),
            "Mods.Example.Items.Sword.DisplayName".to_string(),
            "とても長い説明文がここに入ります。".repeat(8),
        ]];
        let table = render_table(&rows, Some(60));

        for line in table.lines() {
            assert!(
                line.chars().count() <= 60,
                "line exceeds width: {line:?} ({})",
                line.chars().count()
            );
        }
        assert!(table.contains("Mods.Example."));
        assert!(table.contains("ja-JP"));
    }

    #[test]
    fn merge_distinct_prefixes_combine_subtrees() {
        let files = vec![
            localized(
                "Localization/ja-JP_Mods.Alpha.hjson",
                r#"{ Items: { Sword: { DisplayName: "剣" } } }"#,
            ),
            localized(
                "Localization/ja-JP_Mods.Beta.hjson",
                r#"{ Items: { Shield: { DisplayName: "盾" } } }"#,
            ),
        ];
        let merged = merge_files(&files).expect("merge");
        assert_eq!(
            value(&merged, "Mods.Alpha.Items.Sword.DisplayName"),
            HjsonValue::String("剣".to_string())
        );
        assert_eq!(
            value(&merged, "Mods.Beta.Items.Shield.DisplayName"),
            HjsonValue::String("盾".to_string())
        );
    }

    #[test]
    fn merge_prefixed_file_overrides_base() {
        let files = vec![
            localized(
                "Localization/ja-JP.hjson",
                r#"{ Header: { Author: "me" }, Mods: { ExternalLocalizer: { Configs: { DisplayName: "base" } } } }"#,
            ),
            localized(
                "Localization/ja-JP_Mods.ExternalLocalizer.hjson",
                r#"{ Configs: { DisplayName: "override" } }"#,
            ),
        ];
        let merged = merge_files(&files).expect("merge");
        assert_eq!(
            value(&merged, "Header.Author"),
            HjsonValue::String("me".to_string())
        );
        assert_eq!(
            value(&merged, "Mods.ExternalLocalizer.Configs.DisplayName"),
            HjsonValue::String("override".to_string())
        );
    }

    #[test]
    fn merge_duplicate_leaf_later_file_wins() {
        let files = vec![
            localized(
                "Localization/ja-JP_Mods.Example.hjson",
                r#"{ Items: { A: { DisplayName: "first" } } }"#,
            ),
            localized(
                "Localization/ja-JP_Mods.Example.hjson",
                r#"{ Items: { A: { DisplayName: "second" } } }"#,
            ),
        ];
        let merged = merge_files(&files).expect("merge");
        assert_eq!(
            value(&merged, "Mods.Example.Items.A.DisplayName"),
            HjsonValue::String("second".to_string())
        );
    }

    #[test]
    fn merge_object_entries_are_deep_merged() {
        let files = vec![
            localized(
                "Localization/ja-JP_Mods.Example.hjson",
                r#"{ Items: { A: { DisplayName: "a", Tooltip: "t" } } }"#,
            ),
            localized(
                "Localization/ja-JP_Mods.Example.hjson",
                r#"{ Items: { A: { DisplayName: "a2" } } }"#,
            ),
        ];
        let merged = merge_files(&files).expect("merge");
        assert_eq!(
            value(&merged, "Mods.Example.Items.A.DisplayName"),
            HjsonValue::String("a2".to_string())
        );
        assert_eq!(
            value(&merged, "Mods.Example.Items.A.Tooltip"),
            HjsonValue::String("t".to_string())
        );
    }

    #[test]
    fn merge_prefix_segment_colliding_with_scalar_is_error() {
        let files = vec![
            localized("Localization/ja-JP.hjson", r#"{ Mods: "not-an-object" }"#),
            localized("Localization/ja-JP_Mods.Example.hjson", r#"{ Items: {} }"#),
        ];
        let err = merge_files(&files).expect_err("should fail");
        assert!(
            err.to_string()
                .contains("Mods.Example is not inside an object"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn merge_root_scalar_is_error() {
        let files = vec![localized("Localization/ja-JP.hjson", "\"just a string\"")];
        let err = merge_files(&files).expect_err("should fail");
        assert!(
            err.to_string().contains("source root is not an object"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn render_merged_outputs_valid_single_document() {
        let files = vec![
            localized(
                "Localization/ja-JP.hjson",
                r#"{ Header: { Author: "me" } }"#,
            ),
            localized(
                "Localization/ja-JP_Mods.Example.hjson",
                r#"{ Items: { Sword: { DisplayName: "剣" } } }"#,
            ),
        ];
        let merged = merge_files(&files).expect("merge");
        let rendered = render_merged(&merged).expect("render");

        let doc = hjson_edit::HjsonDocument::parse(&rendered).expect("reparse");
        let roundtripped = doc
            .get(hjson_edit::HjsonObjectPath::parse("").unwrap())
            .expect("get root");
        let merged_root = merged
            .get(hjson_edit::HjsonObjectPath::parse("").unwrap())
            .expect("get root");
        assert_eq!(roundtripped, merged_root);

        assert!(
            rendered.contains("\"me\""),
            "values should be quoted:\n{rendered}"
        );
        assert!(
            rendered.contains("\"剣\""),
            "values should be quoted:\n{rendered}"
        );
        assert!(
            !rendered.contains("# === "),
            "merged output must not contain file separators:\n{rendered}"
        );
    }

    #[test]
    fn merge_numeric_keyed_members_preserved() {
        let files = vec![
            localized(
                "Localization/en-US.hjson",
                r#"{ Mods: { Example: { Header: { Author: "me" } } } }"#,
            ),
            localized(
                "Localization/en-US_Mods.Example.hjson",
                r#"{ Chat: { 0: "Oink!", 1: "Squeal...", 2: "Snort!" } }"#,
            ),
        ];
        let merged = merge_files(&files).expect("merge");
        assert_eq!(
            value(&merged, "Mods.Example.Header.Author"),
            HjsonValue::String("me".to_string())
        );
        assert_eq!(
            value(&merged, "Mods.Example.Chat.0"),
            HjsonValue::String("Oink!".to_string())
        );
        assert_eq!(
            value(&merged, "Mods.Example.Chat.1"),
            HjsonValue::String("Squeal...".to_string())
        );
        assert_eq!(
            value(&merged, "Mods.Example.Chat.2"),
            HjsonValue::String("Snort!".to_string())
        );
    }

    #[test]
    fn render_merged_with_numeric_keys_roundtrips() {
        let files = vec![
            localized(
                "Localization/en-US_Mods.Example.hjson",
                r#"{ Chat: { 0: "Oink!", 1: "Squeal..." } }"#,
            ),
            localized("Localization/en-US_Mods.Other.hjson", r#"{ Title: "Hi" }"#),
        ];
        let merged = merge_files(&files).expect("merge");
        let rendered = render_merged(&merged).expect("render");

        let doc = hjson_edit::HjsonDocument::parse(&rendered).expect("reparse");
        let roundtripped = doc
            .get(hjson_edit::HjsonObjectPath::parse("").unwrap())
            .expect("get root");
        let merged_root = merged
            .get(hjson_edit::HjsonObjectPath::parse("").unwrap())
            .expect("get root");
        assert_eq!(roundtripped, merged_root);
        assert!(
            rendered.contains("0: \"Oink!\""),
            "numeric keys and quoted values should be preserved:\n{rendered}"
        );
    }

    #[test]
    fn merge_preserves_source_quote_styles() {
        let files = vec![
            localized(
                "Localization/en-US.hjson",
                r#"{ Header: { Author: "me" } }"#,
            ),
            localized(
                "Localization/en-US_Mods.Example.hjson",
                "{ Items: {\n  Sword: plain\n  Shield: \"quoted\"\n} }",
            ),
        ];
        let merged = merge_files(&files).expect("merge");
        let rendered = render_merged(&merged).expect("render");
        assert!(
            rendered.contains("Sword: plain"),
            "unquoted value style lost:\n{rendered}"
        );
        assert!(
            rendered.contains("Shield: \"quoted\""),
            "quoted value style lost:\n{rendered}"
        );
    }
}
