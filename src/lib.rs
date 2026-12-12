#![warn(missing_docs)]

//! tModLoader の Steam Workshop アイテムを取得・解析するライブラリ。
//!
//! [`WorkshopClient`] で Steam に接続し、アイテムの詳細・バージョン・`.tmod` の中身を取得する。
//! `.tmod` 内の HJSON ローカライズは [`LocalizationFile`] でパースし、キーと値の平坦化や
//! ソース上の行位置の取得ができる。
//!
//! # 例
//!
//! ```no_run
//! use tml_workshop::WorkshopClient;
//!
//! # #[tokio::main]
//! # async fn main() -> Result<(), tml_workshop::Error> {
//! let client = WorkshopClient::connect(None).await?;
//! let item_id = client.find_item_by_slug("ExternalLocalizer").await?;
//! let manifest_id = client.fetch_latest_manifest_id(item_id).await?;
//! let files = client.load_localization(manifest_id, "ja-JP").await?;
//! for file in files {
//!     println!("{} ({})", file.path(), file.culture_prefix().prefix);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! この例の実行には Steam への接続が必要。API の詳細は [`WorkshopClient`] と
//! [`LocalizationFile`] の各メソッドを参照。

mod cache;
mod client;
mod error;
mod key;
mod localization;
mod tmod;

use std::fmt::{Display, Formatter, Result as FmtResult};

use serde::{Deserialize, Serialize};

pub use cache::VersionCache;
pub use client::{ScanEvent, VersionEntry, WorkshopClient};
pub use error::{Error, LocalizationError, TmodError, VersionError};
pub use key::KeyParts;
pub use localization::{CulturePrefix, KNOWN_CULTURES, LineRange, LocalizationFile, LocatedEntry};
pub use steam_vent_cdn::downloader::CdnRandomAccessReader;
pub use steam_vent_cdn::downloader::{
    CdnCache, ChunkInfo, ItemDetails, Manifest, ManifestEntry, ProgressCallback, VersionInfo,
};
pub use steam_vent_cdn::error::SteamVentError;
pub use tmod::{FileEntry, TmodHeader, TmodReader, Version};

/// tModLoader の Steam AppID。
pub const TML_APP_ID: u32 = 1281930;

/// Workshop アイテムの ID。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(u64);

/// マニフェストの ID。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ManifestId(u64);

impl ItemId {
    /// 生の `u64` からアイテム ID を作成する。
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// 生の `u64` を返す。
    pub fn raw(self) -> u64 {
        self.0
    }
}

impl Display for ItemId {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        write!(f, "{}", self.0)
    }
}

impl ManifestId {
    /// 生の `u64` からマニフェスト ID を作成する。
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// 生の `u64` を返す。
    pub fn raw(self) -> u64 {
        self.0
    }
}

impl Display for ManifestId {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        write!(f, "{}", self.0)
    }
}
