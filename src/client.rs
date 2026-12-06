use std::path::Path;
use std::sync::Arc;

use futures::StreamExt;
use steam_vent_cdn::{
    config::Config,
    connection::SteamClient,
    downloader::{
        CdnCache, CdnDownloader, CdnRandomAccessReader, Manifest, ManifestEntry, ProgressCallback,
    },
    error::{SteamVentError, WorkshopError},
};
use tokio::io::AsyncWrite;

use crate::error::Error;
use crate::localization::{CulturePrefix, LocalizationFile};
use crate::tmod::{FileEntry, TmodReader, Version};
use crate::{ItemId, ManifestId, VersionCache};

const APP_ID: u32 = 1281930;

struct NoopProgress;

impl ProgressCallback for NoopProgress {
    fn on_download_progress(&self, _bytes: u64) {}
    fn on_decode_progress(&self, _bytes: u64) {}
    fn on_write_progress(&self, _bytes: u64) {}
}

/// Steam Workshop / CDN に接続してアイテム情報・`.tmod`・ローカライズを取得するクライアント。
pub struct WorkshopClient {
    downloader: Arc<CdnDownloader>,
    cache: VersionCache,
}

impl WorkshopClient {
    /// tModLoader（AppID 1281930）のセッションを確立する。
    ///
    /// `cache` を渡すと CDN のマニフェストとチャンクをディスクにキャッシュする。
    /// Steam への接続が必要。
    pub async fn connect(cache: Option<CdnCache>) -> Result<Self, Error> {
        let mut builder = Config::builder().app_id(APP_ID);
        if let Some(cache) = cache {
            builder = builder.cache(cache);
        }
        let config = builder.build();
        let client = SteamClient::new(config);
        let session = client.connect().await?;
        let downloader = CdnDownloader::connect(session).await?;
        Ok(Self {
            downloader: Arc::new(downloader),
            cache: VersionCache::new(),
        })
    }

    /// バージョン解決用の [`VersionCache`] を差し替える。
    pub fn with_cache(self, cache: VersionCache) -> Self {
        Self { cache, ..self }
    }

    /// バージョン解決キャッシュへの参照を返す。
    pub fn cache(&self) -> &VersionCache {
        &self.cache
    }

    /// Workshop アイテムの詳細（タイトル・consumer_appid など）を取得する。
    pub async fn fetch_item_details(
        &self,
        item_id: ItemId,
    ) -> Result<steam_vent_cdn::downloader::ItemDetails, Error> {
        Ok(self.downloader.fetch_item_details(item_id.raw()).await?)
    }

    /// アイテムの最新マニフェスト ID を取得する。
    pub async fn fetch_latest_manifest_id(&self, item_id: ItemId) -> Result<ManifestId, Error> {
        let raw = self
            .downloader
            .fetch_latest_manifest_id(item_id.raw())
            .await?;
        Ok(ManifestId::new(raw))
    }

    /// 指定したマニフェストのファイル一覧を取得する。
    pub async fn fetch_manifest_by_id(&self, manifest_id: ManifestId) -> Result<Manifest, Error> {
        Ok(self
            .downloader
            .fetch_manifest_by_id(manifest_id.raw(), APP_ID)
            .await?)
    }

    /// マニフェストのエントリに対する `.tmod` リーダーを作る。
    ///
    /// 返した [`TmodReader`] でヘッダ解析やエントリ抽出を行う。
    pub fn reader_for(
        &self,
        entry: &ManifestEntry,
    ) -> Result<TmodReader<CdnRandomAccessReader>, Error> {
        let progress = Arc::new(NoopProgress);
        let reader = self.downloader.create_reader(entry, progress)?;
        Ok(TmodReader::new(reader))
    }

    /// `.tmod` 全体（ヘッダと全エントリ）を CDN から `dest` へストリームし、
    /// 書き込んだバイト数を返す。
    pub async fn save_tmod(
        &self,
        entry: &ManifestEntry,
        dest: impl AsyncWrite + Unpin,
    ) -> Result<u64, Error> {
        let progress = Arc::new(NoopProgress);
        let mut reader = self.downloader.create_reader(entry, progress)?;
        let mut dest = dest;
        Ok(tokio::io::copy(&mut reader, &mut dest).await?)
    }

    /// マニフェスト内の `.tmod` から最新の tModLoader バージョンのものを選ぶ。
    ///
    /// 複数ある場合は各ヘッダを読んで比較する。`.tmod` が無ければ `None`。
    pub async fn pick_latest_tmod(
        &self,
        manifest: &Manifest,
    ) -> Result<Option<ManifestEntry>, Error> {
        let tmod_files: Vec<&ManifestEntry> = manifest
            .files
            .iter()
            .filter(|f| f.filename.ends_with(".tmod"))
            .collect();

        match tmod_files.len() {
            0 => Ok(None),
            1 => Ok(Some(tmod_files[0].clone())),
            _ => {
                let mut best: Option<(Version, ManifestEntry)> = None;
                for entry in &tmod_files {
                    let mut tmod = self.reader_for(entry)?;
                    let header = tmod.parse_header().await?;
                    let ver = Version::parse(&header.tml_version)?;
                    match &best {
                        None => best = Some((ver, (*entry).clone())),
                        Some((current_ver, _)) if ver > *current_ver => {
                            best = Some((ver, (*entry).clone()));
                        }
                        _ => {}
                    }
                }
                Ok(best.map(|(_, entry)| entry))
            }
        }
    }

    /// slug（アイテム名）から Workshop アイテム ID を検索する。
    ///
    /// 該当が 0 件または複数件の場合はエラーになる。
    pub async fn find_item_by_slug(&self, slug: &str) -> Result<ItemId, Error> {
        let raw = self.downloader.fetch_item_id_by_slug(APP_ID, slug).await?;
        Ok(ItemId::new(raw))
    }

    /// マニフェストから `.tmod` を開き、指定カルチャの `.hjson` をファイル名順に読み込む。
    ///
    /// カルチャは引数の文字列と完全一致で判定するため、[`KNOWN_CULTURES`] に無い値も使える。
    /// 該当ファイルが無ければ [`Error::LocalizationNotFound`]、`.tmod` が無ければ
    /// [`Error::NoTmodEntry`]、パースに失敗した場合は [`Error::LocalizationParse`] を返す。
    ///
    /// [`KNOWN_CULTURES`]: crate::KNOWN_CULTURES
    pub async fn load_localization(
        &self,
        manifest_id: ManifestId,
        culture: &str,
    ) -> Result<Vec<LocalizationFile>, Error> {
        let manifest = self.fetch_manifest_by_id(manifest_id).await?;
        let entry = self
            .pick_latest_tmod(&manifest)
            .await?
            .ok_or(Error::NoTmodEntry(manifest_id))?;

        let mut tmod = self.reader_for(&entry)?;
        let header = tmod.parse_header().await?;

        let entries = localization_entries(&header.entries, culture);
        if entries.is_empty() {
            return Err(Error::LocalizationNotFound(culture.to_string()));
        }

        let mut files = Vec::with_capacity(entries.len());
        for entry in entries {
            let raw = tmod.extract_file_as_text(entry).await?;
            files.push(parse_localization_entry(entry, &raw, culture)?);
        }
        Ok(files)
    }

    async fn resolve_mod_version(&self, manifest_id: ManifestId) -> Result<Option<Version>, Error> {
        if let Some(cached) = self.cache.get(manifest_id) {
            return Ok(Some(Version::parse(&cached)?));
        }

        let manifest = self
            .downloader
            .fetch_manifest_by_id(manifest_id.raw(), APP_ID)
            .await?;

        let tmod_entry = match self.pick_latest_tmod(&manifest).await? {
            Some(e) => e,
            None => return Ok(None),
        };

        let progress = Arc::new(NoopProgress);
        let reader = self.downloader.create_reader(&tmod_entry, progress)?;
        let mut tmod = TmodReader::new(reader);
        let header = tmod.parse_header().await?;

        let version = Version::parse(&header.mod_version)?;
        self.cache.insert(manifest_id, header.mod_version);
        Ok(Some(version))
    }

    /// バージョンからマニフェスト ID を解決する。
    ///
    /// 一致するバージョンが無ければ [`SteamVentError::Workshop`]（`VersionNotFound`）を
    /// 含む [`Error::Cdn`] を返す。
    pub async fn find_version(
        &self,
        item_id: ItemId,
        version: Version,
    ) -> Result<ManifestId, Error> {
        let mut stream = self.downloader.fetch_versions(item_id.raw(), None);

        while let Some(version_info) = stream.next().await {
            let version_info = version_info?;
            let manifest_id = ManifestId::new(version_info.manifest_id);

            if let Some(ver) = self.resolve_mod_version(manifest_id).await?
                && ver == version
            {
                return Ok(manifest_id);
            }
        }

        Err(SteamVentError::Workshop(WorkshopError::VersionNotFound(version.to_string())).into())
    }

    /// アイテムのバージョンを新しい順に列挙する。
    ///
    /// `limit` は取得するバージョン数の上限。各バージョンの `.tmod` ヘッダを読むため時間がかかる。
    pub async fn list_versions(
        &self,
        item_id: ItemId,
        limit: Option<u32>,
    ) -> Result<Vec<Version>, Error> {
        let mut stream = self.downloader.fetch_versions(item_id.raw(), limit);
        let mut versions = Vec::new();

        while let Some(version_info) = stream.next().await {
            let version_info = version_info?;
            let manifest_id = ManifestId::new(version_info.manifest_id);

            if let Some(ver) = self.resolve_mod_version(manifest_id).await? {
                versions.push(ver);
            }
        }

        Ok(versions)
    }
}

fn is_hjson_entry(name: &str) -> bool {
    Path::new(name).extension().and_then(|ext| ext.to_str()) == Some("hjson")
}

fn localization_entries<'a>(entries: &'a [FileEntry], culture: &str) -> Vec<&'a FileEntry> {
    let mut selected: Vec<&FileEntry> = entries
        .iter()
        .filter(|entry| is_hjson_entry(&entry.name))
        .filter(|entry| {
            CulturePrefix::parse_with(&entry.name, &[culture])
                .is_some_and(|prefix| prefix.culture == culture)
        })
        .collect();
    selected.sort_by(|a, b| a.name.cmp(&b.name));
    selected
}

fn parse_localization_entry(
    entry: &FileEntry,
    raw: &str,
    culture: &str,
) -> Result<LocalizationFile, Error> {
    LocalizationFile::parse_with(&entry.name, raw, &[culture]).map_err(|source| {
        Error::LocalizationParse {
            path: entry.name.clone(),
            source: Box::new(source),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> FileEntry {
        FileEntry {
            name: name.to_string(),
            uncompressed_size: 0,
            compressed_size: 0,
            offset: 0,
        }
    }

    fn names(entries: &[FileEntry], culture: &str) -> Vec<String> {
        localization_entries(entries, culture)
            .into_iter()
            .map(|entry| entry.name.clone())
            .collect()
    }

    #[test]
    fn selects_only_hjson_for_the_requested_culture() {
        let entries = vec![
            entry("Localization/en-US_Mods.Example.json"),
            entry("Localization/ja-JP_Mods.Example.hjson"),
            entry("Localization/en-US_Mods.Example.hjson"),
            entry("Mods.Example/Config.hjson"),
        ];
        assert_eq!(
            names(&entries, "en-US"),
            vec!["Localization/en-US_Mods.Example.hjson"]
        );
        assert_eq!(
            names(&entries, "ja-JP"),
            vec!["Localization/ja-JP_Mods.Example.hjson"]
        );
    }

    #[test]
    fn accepts_every_culture_layout_and_sorts_by_name() {
        let entries = vec![
            entry("Localization/en-US/Mods.Example.hjson"),
            entry("en-US_Mods.Example.hjson"),
            entry("Localization/en-US_Mods.Example.hjson"),
            entry("en-US.hjson"),
        ];
        assert_eq!(
            names(&entries, "en-US"),
            vec![
                "Localization/en-US/Mods.Example.hjson",
                "Localization/en-US_Mods.Example.hjson",
                "en-US.hjson",
                "en-US_Mods.Example.hjson",
            ]
        );
    }

    #[test]
    fn skips_hjson_without_a_culture() {
        let entries = vec![
            entry("some/random/data.hjson"),
            entry("Localization/en-US.hjson"),
        ];
        assert_eq!(names(&entries, "en-US"), vec!["Localization/en-US.hjson"]);
    }

    #[test]
    fn wraps_parse_errors_with_the_entry_path() {
        let entry = entry("Localization/en-US_Mods.Example.hjson");
        let error = parse_localization_entry(&entry, "{ a: 1, , b: 2 }", "en-US")
            .err()
            .expect("invalid hjson");

        assert!(matches!(
            &error,
            Error::LocalizationParse { path, .. } if path == &entry.name
        ));
        assert!(error.to_string().contains(&entry.name));
    }
}
