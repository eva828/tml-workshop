use std::collections::HashMap;
use std::sync::Arc;

use hjson_edit::{HjsonDocument, RedNode, SyntaxKind};

use crate::error::LocalizationError;

/// `parse` が既定で認識するカルチャー一覧。
///
/// `parse_with` と `WorkshopClient::load_localization` は任意のカルチャー文字列を指定できる。
pub const KNOWN_CULTURES: &[&str] = &[
    "en-US", "de-DE", "it-IT", "fr-FR", "zh-Hans", "es-ES", "ru-RU", "pt-BR", "pl-PL",
];

/// パスから検出したカルチャーと、キーに前置するパス部分。
#[derive(Debug, Clone)]
pub struct CulturePrefix {
    /// 検出したカルチャー（例: `en-US`）。
    pub culture: String,
    /// キーに前置するパス部分（例: `Mods.Example`）。カルチャーのみのファイルでは空。
    pub prefix: String,
}

impl CulturePrefix {
    /// 既定の [`KNOWN_CULTURES`] でパスからカルチャーを判定する。
    pub fn parse(path: &str) -> Option<Self> {
        Self::parse_with(path, KNOWN_CULTURES)
    }

    /// 指定したカルチャー一覧でパスからカルチャーを判定する。
    ///
    /// 見つからなければ `None`。パス中の `_` と `/` の両方の区切りを扱う。
    /// カルチャーの比較は ASCII の大小文字を無視し、返す値はパス側の表記になる。
    pub fn parse_with(path: &str, cultures: &[&str]) -> Option<Self> {
        use std::path::Path;

        let path = Path::new(path).with_extension("");
        let path = path.to_string_lossy();
        let path = path.replace('\\', "/");

        let mut culture: Option<String> = None;

        for path_part in path.split('/') {
            let segments: Vec<&str> = path_part.split('_').collect();
            for (i, segment) in segments.iter().enumerate() {
                if cultures
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(segment))
                {
                    culture = Some(segment.to_string());
                    continue;
                }
                if let Some(culture) = &culture {
                    let prefix = segments[i..].join("_");
                    return Some(CulturePrefix {
                        culture: culture.clone(),
                        prefix,
                    });
                }
            }
        }

        culture.map(|c| CulturePrefix {
            culture: c,
            prefix: String::new(),
        })
    }
}

/// 1-based、両端を含む行範囲。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineRange {
    /// 開始行（1-based、含む）。
    pub start: u32,
    /// 終了行（1-based、含む）。
    pub end: u32,
}

/// ソース上の位置を伴うフラット化エントリ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocatedEntry {
    /// カルチャープレフィックスを含む平坦化キー。
    pub key: String,
    /// デコード済みの文字列値。
    pub value: String,
    /// キーの開始行（1-based）。配列要素は値の開始行。
    pub key_line: u32,
    /// 値の開始行から最終バイトを含む行まで。
    pub value_range: LineRange,
}

/// バイト範囲を保持する内部表現。行番号は `flatten_with_locations` で付与する。
struct RawEntry {
    key: String,
    value: String,
    key_offset: usize,
    value_start: usize,
    value_end: usize,
}

/// 1つの HJSON ローカライズファイル。
///
/// パス・本文・検出したカルチャー・パース済みの AST を保持する。
pub struct LocalizationFile {
    path: String,
    source: Arc<str>,
    culture_prefix: CulturePrefix,
    doc: HjsonDocument,
}

impl LocalizationFile {
    /// 既定の [`KNOWN_CULTURES`] でパスからカルチャーを判定してパースする。
    ///
    /// パスは [`LocalizationFile::path`] でそのまま取得できる。
    pub fn parse(path: &str, content: &str) -> Result<Self, LocalizationError> {
        Self::parse_with(path, content, KNOWN_CULTURES)
    }

    /// 指定したカルチャー一覧でパスからカルチャーを判定してパースする。
    ///
    /// カルチャーを判定できない場合は [`LocalizationError::CultureNotFound`]、
    /// HJSON のパースに失敗した場合は [`LocalizationError::HjsonParse`] を返す。
    pub fn parse_with(
        path: &str,
        content: &str,
        cultures: &[&str],
    ) -> Result<Self, LocalizationError> {
        let culture_prefix = CulturePrefix::parse_with(path, cultures)
            .ok_or_else(|| LocalizationError::CultureNotFound(path.to_string()))?;
        let doc = HjsonDocument::parse(content)?;
        Ok(Self {
            path: path.to_string(),
            source: Arc::from(content),
            culture_prefix,
            doc,
        })
    }

    /// `parse` / `parse_with` に渡された取得元パスをそのまま返す。
    pub fn path(&self) -> &str {
        &self.path
    }

    /// パース時に渡された本文をそのまま返す。
    pub fn source(&self) -> &str {
        &self.source
    }

    /// 検出したカルチャーとキー前置きを返す。
    pub fn culture_prefix(&self) -> &CulturePrefix {
        &self.culture_prefix
    }

    /// キーと値を平坦化する。
    ///
    /// キーはカルチャープレフィックスを前置し、配列は `Items.0` のような添字キーになる。
    /// 値は文字列スカラーだけで、数値・真偽値・null は含まない。重複キーは最後の値を採用する。
    /// キーと値の組は [`LocalizationFile::flatten_with_locations`] と同じになる。
    pub fn flatten(&self) -> Result<HashMap<String, String>, LocalizationError> {
        Ok(self
            .project()
            .into_iter()
            .map(|entry| (entry.key, entry.value))
            .collect())
    }

    /// キーごとにキーの行と値の行範囲を伴って平坦化する。
    ///
    /// 行番号は 1-based で、[`LineRange`] は両端を含む。複数行のブロック文字列は
    /// 開始行から終了行までを返す。順序は文書順（重複キーは最後の位置）。
    pub fn flatten_with_locations(&self) -> Result<Vec<LocatedEntry>, LocalizationError> {
        let line_starts = line_starts(&self.source);
        Ok(self
            .project()
            .into_iter()
            .map(|entry| LocatedEntry {
                key: entry.key,
                value: entry.value,
                key_line: line_at(&line_starts, entry.key_offset),
                value_range: LineRange {
                    start: line_at(&line_starts, entry.value_start),
                    // 値の最終バイトを含む行。行頭表はバイト位置だけで判定するため、
                    // 最終バイトが多バイト文字の途中でも正しい行になる。
                    end: line_at(&line_starts, entry.value_end.saturating_sub(1)),
                },
            })
            .collect())
    }

    /// パースした HJSON 文書を返す。配列・数値なども構造を保持する。
    pub fn document(&self) -> &HjsonDocument {
        &self.doc
    }

    fn project(&self) -> Vec<RawEntry> {
        let mut entries = Vec::new();
        for child in self.doc.syntax_root().children() {
            match child.kind() {
                SyntaxKind::Value => collect_value(
                    &child,
                    &self.culture_prefix.prefix,
                    &mut Vec::new(),
                    usize::from(child.text_range().start()),
                    &mut entries,
                ),
                // ルートのブレースを省略した文書は Root -> Object になる。
                SyntaxKind::Object => collect_object(
                    &child,
                    &self.culture_prefix.prefix,
                    &mut Vec::new(),
                    &mut entries,
                ),
                _ => {}
            }
        }
        dedupe_last(entries)
    }
}

fn collect_object(
    node: &RedNode,
    prefix: &str,
    path: &mut Vec<String>,
    entries: &mut Vec<RawEntry>,
) {
    for member in node.children() {
        if member.kind() != SyntaxKind::Member {
            continue;
        }

        let Some(key_node) = member
            .children()
            .find(|child| child.kind() == SyntaxKind::Key)
        else {
            continue;
        };
        let Some(key) = util::extract_key_from_node(&key_node) else {
            continue;
        };
        let Some(value) = member
            .children()
            .find(|child| child.kind() == SyntaxKind::Value)
        else {
            continue;
        };

        path.push(key);
        collect_value(
            &value,
            prefix,
            path,
            usize::from(key_node.text_range().start()),
            entries,
        );
        path.pop();
    }
}

fn collect_value(
    node: &RedNode,
    prefix: &str,
    path: &mut Vec<String>,
    key_offset: usize,
    entries: &mut Vec<RawEntry>,
) {
    if let Some(inner) = node.children().next() {
        match inner.kind() {
            SyntaxKind::Object => {
                collect_object(&inner, prefix, path, entries);
                return;
            }
            SyntaxKind::Array => {
                let mut index = 0usize;
                for item in inner.children() {
                    if item.kind() != SyntaxKind::Value {
                        continue;
                    }
                    // 配列要素のキーはソース上に存在しないため、値の開始位置をキー行にする。
                    let item_offset = usize::from(item.text_range().start());
                    path.push(index.to_string());
                    collect_value(&item, prefix, path, item_offset, entries);
                    path.pop();
                    index += 1;
                }
                return;
            }
            _ => {}
        }
    }

    let Some(token) = node.first_token() else {
        return;
    };
    let Some(value) = util::decode_token(&token) else {
        return;
    };

    let range = token.text_range();
    entries.push(RawEntry {
        key: build_key(prefix, path),
        value,
        key_offset,
        value_start: usize::from(range.start()),
        value_end: usize::from(range.end()),
    });
}

/// 重複キーは最後の出現の値・位置を残し、並びも最後の出現位置にする。
fn dedupe_last(entries: Vec<RawEntry>) -> Vec<RawEntry> {
    let mut last_index: HashMap<String, usize> = HashMap::new();
    let mut slots: Vec<Option<RawEntry>> = Vec::with_capacity(entries.len());

    for entry in entries {
        if let Some(previous) = last_index.insert(entry.key.clone(), slots.len()) {
            slots[previous] = None;
        }
        slots.push(Some(entry));
    }

    slots.into_iter().flatten().collect()
}

fn build_key(prefix: &str, path: &[String]) -> String {
    if prefix.is_empty() {
        path.join(".")
    } else {
        format!("{}.{}", prefix, path.join("."))
    }
}

/// 各行の開始バイト位置。`\n` だけを数えるため LF/CRLF のどちらでも同じ行番号になる。
fn line_starts(source: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    starts.extend(
        source
            .bytes()
            .enumerate()
            .filter(|&(_, byte)| byte == b'\n')
            .map(|(index, _)| index + 1),
    );
    starts
}

fn line_at(starts: &[usize], offset: usize) -> u32 {
    starts.partition_point(|&start| start <= offset) as u32
}

pub(crate) mod util {
    use hjson_edit::ast::{QuoteStyle, token_column};
    use hjson_edit::{RedNode, RedToken, SyntaxKind};

    /// HJSON ではキーは常に文字列扱いのため、パーサがキーとして許容する
    /// 数値・真偽値・null トークンもそのまま文字列として返す。
    pub fn extract_key_from_node(node: &RedNode) -> Option<String> {
        let token = node.first_token()?;

        match token.kind() {
            SyntaxKind::Integer
            | SyntaxKind::Float
            | SyntaxKind::True
            | SyntaxKind::False
            | SyntaxKind::Null => Some(token.text().to_string()),
            _ => decode_token(&token),
        }
    }

    pub(super) fn decode_token(token: &RedToken) -> Option<String> {
        let text = token.text();

        let quote_style = match token.kind() {
            SyntaxKind::String => {
                if text.starts_with('\'') {
                    QuoteStyle::SingleQuoted
                } else {
                    QuoteStyle::DoubleQuoted
                }
            }
            SyntaxKind::BlockString => QuoteStyle::Block,
            SyntaxKind::UnquotedString => QuoteStyle::Unquoted,
            _ => return None,
        };

        // 桁位置は複数行文字列の字下げ除去にだけ必要。引用符なしのキーで数えると
        // 1 行の文書で走査が二次関数的になるため Block のときだけ求める。
        let column = if quote_style == QuoteStyle::Block {
            token_column(token)
        } else {
            0
        };

        Some(quote_style.decode_body(text, column))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loc(path: &str, content: &str) -> LocalizationFile {
        LocalizationFile::parse_with(path, content, KNOWN_CULTURES).expect("parse")
    }

    #[test]
    fn path_and_source_return_parse_inputs() {
        let loc = LocalizationFile::parse_with(
            "Localization/en-US_Mods.Example.hjson",
            "{ X: \"y\" }",
            KNOWN_CULTURES,
        )
        .unwrap();
        assert_eq!(loc.path(), "Localization/en-US_Mods.Example.hjson");
        assert_eq!(loc.source(), "{ X: \"y\" }");
    }

    #[test]
    fn path_is_preserved_by_parse_and_keeps_backslashes() {
        let loc =
            LocalizationFile::parse(r"Localization\en-US_Mods.Example.hjson", "{}").expect("parse");
        assert_eq!(loc.path(), r"Localization\en-US_Mods.Example.hjson");
    }

    #[test]
    fn flatten_includes_array_elements() {
        let flat = loc(
            "Localization/en-US_Mods.Example.hjson",
            r#"{ Items: ["a", "b"] }"#,
        )
        .flatten()
        .unwrap();
        assert_eq!(
            flat.get("Mods.Example.Items.0").map(String::as_str),
            Some("a")
        );
        assert_eq!(
            flat.get("Mods.Example.Items.1").map(String::as_str),
            Some("b")
        );
    }

    #[test]
    fn flatten_includes_nested_arrays_and_array_objects() {
        let file = loc(
            "Localization/en-US_Mods.Example.hjson",
            "{ A: [[\"x\"]], Items: [{ Name: \"a\" }, { Name: \"b\" }] }",
        );
        let flat = file.flatten().unwrap();
        assert_eq!(
            flat.get("Mods.Example.A.0.0").map(String::as_str),
            Some("x")
        );
        assert_eq!(
            flat.get("Mods.Example.Items.0.Name").map(String::as_str),
            Some("a")
        );
        assert_eq!(
            flat.get("Mods.Example.Items.1.Name").map(String::as_str),
            Some("b")
        );
    }

    #[test]
    fn flatten_ignores_non_string_scalars() {
        let flat = loc(
            "Localization/en-US_Mods.Example.hjson",
            "{\n  n: 1\n  f: 1.5\n  t: true\n  z: null\n  s: \"ok\"\n}",
        )
        .flatten()
        .unwrap();
        assert_eq!(flat.len(), 1);
        assert_eq!(flat.get("Mods.Example.s").map(String::as_str), Some("ok"));
    }

    #[test]
    fn located_entries_match_flatten_keys_and_values() {
        let file = loc(
            "Localization/en-US_Mods.Example.hjson",
            "{\n  Items: [\"a\", { Name: \"b\" }]\n  Chat: { 0: \"Oink\" }\n  Description: '''\n    line one\n    line two\n    '''\n  Empty: \"\"\n}",
        );
        let flat = file.flatten().unwrap();
        let located = file.flatten_with_locations().unwrap();
        assert!(!flat.is_empty());
        let located_flat: HashMap<String, String> = located
            .iter()
            .map(|entry| (entry.key.clone(), entry.value.clone()))
            .collect();
        assert_eq!(flat, located_flat);

        let mut keys: Vec<&str> = located.iter().map(|entry| entry.key.as_str()).collect();
        let unique_count = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), unique_count);
    }

    #[test]
    fn block_string_range_covers_all_lines_for_lf_and_crlf() {
        for newline in ["\n", "\r\n"] {
            let source = format!(
                "{{{newline}  Description:{newline}    '''{newline}    line one{newline}    line two{newline}    '''{newline}  Other: \"x\"{newline}}}{newline}"
            );
            let located = loc("Localization/en-US_Mods.Example.hjson", &source)
                .flatten_with_locations()
                .unwrap();
            assert_eq!(
                located[0],
                LocatedEntry {
                    key: "Mods.Example.Description".to_string(),
                    value: "line one\nline two".to_string(),
                    key_line: 2,
                    value_range: LineRange { start: 3, end: 6 },
                }
            );
            assert_eq!(located[1].key_line, 7);
        }
    }

    #[test]
    fn value_range_end_handles_multibyte_last_character() {
        let located = loc("Localization/en-US.hjson", "{\n  a: こんにちは\n}")
            .flatten_with_locations()
            .unwrap();
        assert_eq!(
            located,
            vec![LocatedEntry {
                key: "a".to_string(),
                value: "こんにちは".to_string(),
                key_line: 2,
                value_range: LineRange { start: 2, end: 2 },
            }]
        );
    }

    #[test]
    fn duplicate_key_keeps_last_value_at_last_position() {
        let located = loc(
            "Localization/en-US_Mods.Example.hjson",
            "{ a: \"1\",\n  b: \"2\",\n  a: \"3\" }",
        )
        .flatten_with_locations()
        .unwrap();
        assert_eq!(
            located
                .iter()
                .map(|entry| (entry.key.as_str(), entry.value.as_str(), entry.key_line))
                .collect::<Vec<_>>(),
            vec![("Mods.Example.b", "2", 2), ("Mods.Example.a", "3", 3)]
        );
    }

    #[test]
    fn array_element_key_line_is_value_line() {
        let located = loc(
            "Localization/en-US_Mods.Example.hjson",
            "{\n  Items: [\n    \"a\",\n    \"b\"\n  ]\n}",
        )
        .flatten_with_locations()
        .unwrap();
        assert_eq!(located[0].key_line, 3);
        assert_eq!(located[1].key_line, 4);
    }

    #[test]
    fn empty_prefix_keys_have_no_leading_dot() {
        let located = loc("Localization/en-US.hjson", "{ X: \"y\" }")
            .flatten_with_locations()
            .unwrap();
        assert_eq!(located[0].key, "X");
    }

    #[test]
    fn parse_with_accepts_culture_outside_known_cultures() {
        let file = LocalizationFile::parse_with(
            "Localization/ja-JP_Mods.Example.hjson",
            "{ X: \"y\" }",
            &["ja-JP"],
        )
        .expect("parse");
        assert_eq!(file.culture_prefix().culture, "ja-JP");
        assert_eq!(file.culture_prefix().prefix, "Mods.Example");
    }

    #[test]
    fn flatten_reads_braceless_root_object() {
        let flat = loc(
            "Localization/en-US_Mods.Example.hjson",
            "Chat:\n{\n  0: \"Oink\"\n  1: \"Squeal\"\n}\nItems: [\"a\", \"b\"]\n",
        )
        .flatten()
        .unwrap();
        assert_eq!(
            flat.get("Mods.Example.Chat.0").map(String::as_str),
            Some("Oink")
        );
        assert_eq!(
            flat.get("Mods.Example.Chat.1").map(String::as_str),
            Some("Squeal")
        );
        assert_eq!(
            flat.get("Mods.Example.Items.0").map(String::as_str),
            Some("a")
        );
        assert_eq!(
            flat.get("Mods.Example.Items.1").map(String::as_str),
            Some("b")
        );
    }

    #[test]
    fn flatten_with_locations_reads_braceless_root_with_comment() {
        let located = loc(
            "Localization/en-US.hjson",
            "// header\nA: \"x\"\nB:\n{\n  C: \"y\"\n}\n",
        )
        .flatten_with_locations()
        .unwrap();
        assert_eq!(
            located,
            vec![
                LocatedEntry {
                    key: "A".to_string(),
                    value: "x".to_string(),
                    key_line: 2,
                    value_range: LineRange { start: 2, end: 2 },
                },
                LocatedEntry {
                    key: "B.C".to_string(),
                    value: "y".to_string(),
                    key_line: 5,
                    value_range: LineRange { start: 5, end: 5 },
                },
            ]
        );
    }

    #[test]
    fn flatten_includes_numeric_keyed_members() {
        let loc = LocalizationFile::parse_with(
            "Localization/en-US_Mods.Example.hjson",
            r#"{ Chat: { 0: "Oink!", 1: "Squeal..." } }"#,
            KNOWN_CULTURES,
        )
        .unwrap();
        let flat = loc.flatten().unwrap();
        assert_eq!(
            flat.get("Mods.Example.Chat.0").map(String::as_str),
            Some("Oink!")
        );
        assert_eq!(
            flat.get("Mods.Example.Chat.1").map(String::as_str),
            Some("Squeal...")
        );
    }

    #[test]
    fn flatten_still_extracts_quoted_keys() {
        let loc = LocalizationFile::parse_with(
            "Localization/en-US_Mods.Example.hjson",
            r#"{ "Quoted Key": "value" }"#,
            KNOWN_CULTURES,
        )
        .unwrap();
        let flat = loc.flatten().unwrap();
        assert_eq!(
            flat.get("Mods.Example.Quoted Key").map(String::as_str),
            Some("value")
        );
    }

    #[test]
    fn flatten_decodes_single_quoted_values_and_keys() {
        let loc = LocalizationFile::parse_with(
            "Localization/en-US_Mods.Example.hjson",
            r#"{ 'Chat': { Greeting: 'hello' } }"#,
            KNOWN_CULTURES,
        )
        .unwrap();
        let flat = loc.flatten().unwrap();
        assert_eq!(
            flat.get("Mods.Example.Chat.Greeting").map(String::as_str),
            Some("hello")
        );
    }

    #[test]
    fn flatten_dedents_block_strings() {
        let loc = LocalizationFile::parse_with(
            "Localization/en-US_Mods.Example.hjson",
            "{\n  Description:\n    '''\n    line one\n    line two\n    '''\n}\n",
            KNOWN_CULTURES,
        )
        .unwrap();
        let flat = loc.flatten().unwrap();
        assert_eq!(
            flat.get("Mods.Example.Description").map(String::as_str),
            Some("line one\nline two")
        );
    }
}
