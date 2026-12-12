use thiserror::Error;

pub use steam_vent_cdn::error::SteamVentError;

/// このライブラリの公開 API が返すエラー。
#[derive(Error, Debug)]
pub enum Error {
    /// Steam / CDN API との通信に失敗した。
    #[error("CDN / Steam API error")]
    Cdn(#[from] SteamVentError),
    /// `.tmod` の読み込み・解析に失敗した。
    #[error(".tmod file error")]
    Tmod(#[from] TmodError),
    /// ローカライズのカルチャ判定または HJSON パースに失敗した。
    #[error("localization file error")]
    Localization(#[from] LocalizationError),
    /// マニフェストに対象の `.tmod` が含まれていない。
    #[error("no .tmod entry found in manifest {0}")]
    NoTmodEntry(crate::ManifestId),
    /// 指定カルチャに一致する `.hjson` が `.tmod` 内に無い。
    #[error("no localization file found for culture {0}")]
    LocalizationNotFound(String),
    /// ローカライズファイルの HJSON パースに失敗した。
    #[error("failed to parse localization '{path}'")]
    LocalizationParse {
        /// 失敗したファイルのパス。
        path: String,
        /// パースエラーの詳細。
        #[source]
        source: Box<LocalizationError>,
    },
    /// ファイルやストリームの I/O に失敗した。
    #[error("I/O error")]
    Io(#[from] std::io::Error),
    /// バージョン文字列の解析に失敗した。
    #[error("Version parse error")]
    Version(#[from] VersionError),
}

impl Error {
    /// `Display` の概要に、[`source`](std::error::Error::source) の連鎖を続けた文字列を返す。
    ///
    /// ライブラリ利用者が原因まで含めて表示したい場合に使う。CLI はこの形式で出力する。
    pub fn describe(&self) -> String {
        use std::error::Error as _;

        let mut text = format!("error: {self}\n");
        let mut source = self.source();
        while let Some(cause) = source {
            text.push_str(&format!("  caused by: {cause}\n"));
            source = cause.source();
        }
        text
    }

    /// 対象のWorkshopアイテムが公開されていない（非公開・削除等）ために失敗したかを返す。
    ///
    /// この場合、翻訳ファイル（hjson）の更新は可能だがバージョン等の情報は取得できない。
    pub fn is_workshop_item_unavailable(&self) -> bool {
        match self {
            Error::Cdn(SteamVentError::Workshop(e)) => matches!(
                e,
                steam_vent_cdn::error::WorkshopError::ItemNotFoundBySlug(_)
                    | steam_vent_cdn::error::WorkshopError::GetDetailsFailed { .. }
                    | steam_vent_cdn::error::WorkshopError::ItemDetailsMissing(_)
                    | steam_vent_cdn::error::WorkshopError::NotAWorkshopItem
            ),
            _ => false,
        }
    }
}

/// `.tmod` の形式・読み込みに関するエラー。
#[derive(Error, Debug)]
pub enum TmodError {
    /// 先頭のマジックが `TMOD` でない。
    #[error("Invalid .tmod magic")]
    InvalidMagic,
    /// エントリの位置がファイル範囲を超えている。
    #[error("Entry offset {offset} exceeds file bounds (size: {file_size})")]
    EntryOffsetOutOfBounds {
        /// エントリの開始オフセット。
        offset: u64,
        /// ファイルのバイト数。
        file_size: u64,
    },
    /// 期待したバイト数を読み切る前に終端へ達した。
    #[error("Unexpected end of data: expected {expected} bytes, got {actual}")]
    UnexpectedEof {
        /// 期待したバイト数。
        expected: usize,
        /// 実際に読めたバイト数。
        actual: usize,
    },
    /// エントリ数が負だった。
    #[error("Suspicious entry count: {0}")]
    InvalidEntryCount(i32),
    /// 指定された名前のエントリがアーカイブ内に無い。
    #[error("Entry '{0}' not found in .tmod archive")]
    EntryNotFound(String),
}

/// ローカライズのカルチャ判定・パースに関するエラー。
#[derive(Error, Debug)]
pub enum LocalizationError {
    /// パスからカルチャを判定できなかった。
    #[error("Could not detect culture from path: {0}")]
    CultureNotFound(String),
    /// HJSON のパースに失敗した。
    #[error("HJSON parse error")]
    HjsonParse(#[from] hjson_edit::HjsonEditError),
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use super::*;

    #[test]
    fn missing_tmod_message_matches_cli() {
        let error = Error::NoTmodEntry(crate::ManifestId::new(42));
        assert_eq!(error.to_string(), "no .tmod entry found in manifest 42");
    }

    #[test]
    fn missing_localization_message_matches_cli() {
        let error = Error::LocalizationNotFound("ja-JP".to_string());
        assert_eq!(
            error.to_string(),
            "no localization file found for culture ja-JP"
        );
    }

    #[test]
    fn localization_parse_message_includes_path() {
        let error = Error::LocalizationParse {
            path: "Localization/ja-JP.hjson".to_string(),
            source: Box::new(LocalizationError::HjsonParse(
                hjson_edit::HjsonEditError::InputTooLong { len: 1, limit: 0 },
            )),
        };
        assert_eq!(
            error.to_string(),
            "failed to parse localization 'Localization/ja-JP.hjson'"
        );
        assert_eq!(
            error.source().expect("source").to_string(),
            "HJSON parse error"
        );
    }

    #[test]
    fn io_error_message_keeps_the_cause_in_source() {
        let error = Error::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied",
        ));
        assert_eq!(error.to_string(), "I/O error");
        assert_eq!(error.source().expect("source").to_string(), "denied");
    }

    #[test]
    fn describe_appends_the_source_chain() {
        let error = Error::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied",
        ));
        assert_eq!(error.describe(), "error: I/O error\n  caused by: denied\n");

        let error = Error::Cdn(SteamVentError::Workshop(
            steam_vent_cdn::error::WorkshopError::ItemNotFoundBySlug("no-such-mod".into()),
        ));
        assert_eq!(
            error.describe(),
            "error: CDN / Steam API error\n  caused by: Workshop error\n  caused by: No workshop item found with slug 'no-such-mod'\n"
        );
    }
}

/// バージョン文字列の形式エラー。
#[derive(Error, Debug)]
pub enum VersionError {
    /// ピリオド区切りの数値が 2〜4 個でない、または数値として解析できない。
    #[error("Must be 2 to 4 numbers separated by periods (got: {0:?})")]
    Invalid(String),
}
