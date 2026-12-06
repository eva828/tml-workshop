use thiserror::Error;

pub use steam_vent_cdn::error::SteamVentError;

/// このライブラリの公開 API が返すエラー。
#[derive(Error, Debug)]
pub enum Error {
    /// Steam / CDN API との通信に失敗した。
    #[error("CDN / Steam API error: {0}")]
    Cdn(#[from] SteamVentError),
    /// `.tmod` の読み込み・解析に失敗した。
    #[error(".tmod file error")]
    Tmod(#[from] TmodError),
    /// ローカライズのカルチャ判定または HJSON パースに失敗した。
    #[error("Localization file error")]
    Localization(#[from] LocalizationError),
    /// マニフェストに対象の `.tmod` が含まれていない。
    #[error("no .tmod entry found in manifest {0}")]
    NoTmodEntry(crate::ManifestId),
    /// 指定カルチャに一致する `.hjson` が `.tmod` 内に無い。
    #[error("no localization file found for culture {0}")]
    LocalizationNotFound(String),
    /// ローカライズファイルの HJSON パースに失敗した。
    #[error("failed to parse localization '{path}': {source}")]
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
            "failed to parse localization 'Localization/ja-JP.hjson': HJSON parse error"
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
