use std::path::Path;
use std::sync::Arc;

use std::collections::{HashMap, HashSet};

use futures::StreamExt;
use steam_vent_cdn::{
    config::Config,
    connection::SteamClient,
    downloader::{
        CdnCache, CdnDownloader, CdnRandomAccessReader, Manifest, ManifestEntry, ProgressCallback,
        VersionInfo,
    },
};
use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::TML_APP_ID;
use crate::error::Error;
use crate::localization::{CulturePrefix, KNOWN_CULTURES, LocalizationFile};
use crate::tmod::{FileEntry, TmodReader, Version};
use crate::{ItemId, ManifestId, VersionCache};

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
        let mut builder = Config::builder().app_id(TML_APP_ID);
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
            .fetch_manifest_by_id(manifest_id.raw(), TML_APP_ID)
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
    ///
    /// チャンクは並列に取得し、`dest` へは到着順に書き出す。進捗は `dest` の
    /// 書き込み量から観測できる。
    pub async fn save_tmod(
        &self,
        entry: &ManifestEntry,
        dest: impl AsyncWrite + Unpin,
    ) -> Result<u64, Error> {
        self.save_tmod_with_progress(entry, dest, Arc::new(NoopProgress))
            .await
    }

    /// [`WorkshopClient::save_tmod`] と同じだが、取得・復号の進捗を `progress` へ通知する。
    ///
    /// コールバックはチャンク単位で呼ばれる（バイト単位の滑らかな進捗ではない）。
    /// `on_download_progress` の合計は圧縮サイズ、`on_write_progress` の合計は非圧縮サイズで
    /// 意味が違う。`on_write_progress` は `dest` への書き込みより前に発火するため、
    /// 「成果物として書き終わった量」が必要なら `dest` 側で数えること。
    pub async fn save_tmod_with_progress(
        &self,
        entry: &ManifestEntry,
        dest: impl AsyncWrite + Unpin,
        progress: Arc<dyn ProgressCallback>,
    ) -> Result<u64, Error> {
        let pipeline = self.downloader.create_pipeline(progress);
        let mut stream = pipeline.download_file(entry)?;
        let mut dest = dest;
        let mut written: u64 = 0;

        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            dest.write_all(&chunk).await?;
            written += chunk.len() as u64;
        }
        dest.flush().await?;
        Ok(written)
    }

    /// マニフェスト内の `.tmod` から最新の tModLoader バージョンのものを選ぶ。
    ///
    /// ビルドは `<YYYY>.<M>/<name>.tmod` に置かれる。tModLoader 自身と同じく、
    /// `YYYY.M` フォルダを持たない `.tmod`（ルート直下や未知のフォルダ）は v0.12 として扱う。
    /// パスのフォルダ名だけで選ぶため、ヘッダは読まない。`.tmod` が無ければ `None`。
    /// 同じキーが複数ある場合（曖昧なため）は [`Error::UnexpectedContentLayout`] を返す。
    pub async fn pick_latest_tmod(
        &self,
        manifest: &Manifest,
    ) -> Result<Option<ManifestEntry>, Error> {
        let tmod_files: Vec<&ManifestEntry> = manifest
            .files
            .iter()
            .filter(|f| f.filename.ends_with(".tmod"))
            .collect();

        pick_latest_by_layout(&tmod_files)
    }

    /// slug（アイテム名）から Workshop アイテム ID を検索する。
    ///
    /// 該当が 0 件または複数件の場合はエラーになる。
    pub async fn find_item_by_slug(&self, slug: &str) -> Result<ItemId, Error> {
        let raw = self
            .downloader
            .fetch_item_id_by_slug(TML_APP_ID, slug)
            .await?;
        Ok(ItemId::new(raw))
    }

    /// マニフェストから `.tmod` を開き、指定カルチャの `.hjson` をファイル名順に読み込む。
    ///
    /// カルチャは ASCII の大小文字を無視して照合するため、[`KNOWN_CULTURES`] に無い値も使える。
    /// 該当ファイルが無ければ [`Error::LocalizationNotFound`]（`.tmod` 内のカルチャー一覧付き）、`.tmod` が無ければ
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
            return Err(Error::LocalizationNotFound {
                culture: culture.to_string(),
                available: available_cultures(&header.entries),
            });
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
            .fetch_manifest_by_id(manifest_id.raw(), TML_APP_ID)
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
    /// 先頭 4 世代は新しい順にそのまま調べ、残りは 4 点サンプリングで見込みの高い区間から
    /// 絞り込む。一致するバージョンが無ければ未探索の世代をすべて調べてから
    /// [`Error::VersionNotFound`] を返す（`probes` と直近の上下バージョンが入る）。
    pub async fn find_version(
        &self,
        item_id: ItemId,
        version: Version,
    ) -> Result<ManifestId, Error> {
        self.find_version_observed(item_id, version, &|_| {}).await
    }

    /// バージョンからマニフェスト ID を解決し、probe ごとに進捗を通知する。
    ///
    /// 同じブランチに `.tmod` が複数ある曖昧な世代は、警告を出して探索から除外する。
    ///
    /// 履歴の並びは単調でない（巻き戻し・再公開がある）ため、順序を前提にした二分探索はしない。
    /// 先頭 4 世代はそのまま調べ（最新を保証）、残りは 4 点サンプリングと補間で区間を絞る。
    /// 一致が無ければ未探索の区間をすべて調べる（最悪ケースは全世代の走査）。
    /// 同じバージョンが複数世代にある場合、**探索順で最初に見つかった世代**を返す。
    pub async fn find_version_observed(
        &self,
        item_id: ItemId,
        version: Version,
        observer: &(dyn Fn(ScanEvent) + Sync),
    ) -> Result<ManifestId, Error> {
        let history = self.list_history(item_id, None).await?;
        let probe = |index: usize| {
            let manifest_id = ManifestId::new(history[index].manifest_id);
            async move {
                match self.resolve_mod_version(manifest_id).await {
                    Ok(version) => Ok(version),
                    Err(Error::UnexpectedContentLayout { files }) => {
                        tracing::warn!(
                            "generation {} has multiple .tmod files for one branch ({files:?}); skipping it",
                            manifest_id.raw()
                        );
                        Ok(None)
                    }
                    Err(error) => Err(error),
                }
            }
        };

        match guided_generation_search(history.len(), &version, probe, observer).await? {
            SearchOutcome::Found(index) => Ok(ManifestId::new(history[index].manifest_id)),
            SearchOutcome::Missing {
                probes,
                below,
                above,
            } => Err(Error::VersionNotFound {
                item_id,
                version: version.to_string(),
                probes,
                below,
                above,
            }),
        }
    }

    /// change history を新しい順に取得し、比較に使えないエントリを落とす。
    ///
    /// - `manifest_id == 0`: 内容スナップショットを持たない変更（説明文の編集など）
    /// - 同じ `manifest_id` の再掲: 巻き戻しやメタデータ更新（内容は同一なので先勝ちで畳む）
    async fn list_history(
        &self,
        item_id: ItemId,
        limit: Option<u32>,
    ) -> Result<Vec<VersionInfo>, Error> {
        let mut stream = self.downloader.fetch_versions(item_id.raw(), limit);
        let mut history = Vec::new();

        while let Some(version_info) = stream.next().await {
            history.push(version_info?);
        }

        let (history, dropped_zero, dropped_duplicate) = retain_comparable(history);
        tracing::debug!(
            "change history: kept {}, dropped {} without manifest, {} duplicate manifest ids",
            history.len(),
            dropped_zero,
            dropped_duplicate
        );
        Ok(history)
    }

    /// アイテムのバージョンを新しい順に列挙する。
    ///
    /// `limit` は取得するバージョン数の上限。各バージョンの `.tmod` ヘッダを読むため時間がかかる。
    /// `updated` は Steam の change history が持つ更新時刻（Unix 秒）。
    pub async fn list_versions(
        &self,
        item_id: ItemId,
        limit: Option<u32>,
    ) -> Result<Vec<VersionEntry>, Error> {
        self.list_versions_observed(item_id, limit, &|_| {}).await
    }

    /// バージョンを新しい順に列挙し、1 世代解決するごとに進捗を通知する。
    ///
    /// 1 世代ずつ順に解決する（サーバへの負荷を抑えるため並列化しない）。
    /// 同じブランチに `.tmod` が複数ある曖昧な世代は、警告を出して一覧から除外する。
    pub async fn list_versions_observed(
        &self,
        item_id: ItemId,
        limit: Option<u32>,
        observer: &(dyn Fn(ScanEvent) + Sync),
    ) -> Result<Vec<VersionEntry>, Error> {
        let history = self.list_history(item_id, limit).await?;
        let total = history.len() as u64;
        let mut versions = Vec::new();

        for (index, version_info) in history.iter().enumerate() {
            let manifest_id = ManifestId::new(version_info.manifest_id);
            let version = match self.resolve_mod_version(manifest_id).await {
                Ok(version) => version,
                Err(Error::UnexpectedContentLayout { files }) => {
                    tracing::warn!(
                        "generation {} has multiple .tmod files for one branch ({files:?}); skipping it",
                        manifest_id.raw()
                    );
                    None
                }
                Err(error) => return Err(error),
            };
            observer(ScanEvent {
                probed: index as u64 + 1,
                total,
            });
            if let Some(version) = version {
                versions.push(VersionEntry {
                    version,
                    manifest_id,
                    updated: version_info.timestamp,
                });
            }
        }

        Ok(versions)
    }
}

/// バージョン解決の進捗。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanEvent {
    /// これまでに解決を試みた世代数。
    pub probed: u64,
    /// 走査対象の世代数。
    pub total: u64,
}

/// 解決済みのバージョン1件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionEntry {
    /// `.tmod` ヘッダから読んだ mod のバージョン。
    pub version: Version,
    /// そのバージョンに対応するマニフェスト ID。
    pub manifest_id: ManifestId,
    /// Steam の change history が持つ更新時刻（Unix 秒）。
    pub updated: u32,
}

/// 先頭からそのまま調べる世代数（この範囲だけが「最新」を保証する）。
const SEARCH_WINDOW: usize = 4;
/// 1 ノードを分割するときのサンプル数。
const SEARCH_SAMPLES: usize = 4;
/// この長さ以下になった範囲は先頭から全走査する。
const SEARCH_LEAF: usize = 4;

#[derive(Debug)]
enum SearchOutcome {
    Found(usize),
    Missing {
        probes: u64,
        below: Option<Version>,
        above: Option<Version>,
    },
}

#[derive(Debug, Clone)]
struct SearchRange {
    lo: usize,
    hi: usize,
    score: f64,
}

struct Searcher<P> {
    probe: P,
    cache: HashMap<usize, Option<Version>>,
    probes: u64,
    total: usize,
    target: Version,
    below: Option<Version>,
    above: Option<Version>,
}

impl<P, Fut> Searcher<P>
where
    P: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<Option<Version>, Error>>,
{
    /// 複数の世代をまとめて解決し、一致した中で最も新しい index を返す。
    ///
    /// 1 バッチは最大 [`SEARCH_SAMPLES`] 件。それより多い場合は 4 件ずつに分けて取得する
    /// （呼び出し側の契約違反でも同時実行が 4 を超えないようにするため）。
    /// 一致判定は index 昇順で行うため、結果は取得順に依存しない。
    async fn probe_batch(
        &mut self,
        indices: &[usize],
        observer: &(dyn Fn(ScanEvent) + Sync),
    ) -> Result<Option<usize>, Error> {
        debug_assert!(
            indices.len() <= SEARCH_SAMPLES,
            "one batch must hold at most {SEARCH_SAMPLES} generations"
        );

        let pending: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|index| !self.cache.contains_key(index))
            .collect();

        for chunk in pending.chunks(SEARCH_SAMPLES) {
            let probe = &mut self.probe;
            let futures: Vec<Fut> = chunk.iter().map(|&index| probe(index)).collect();
            let results = futures::future::try_join_all(futures).await?;

            for (index, resolved) in chunk.iter().zip(results) {
                self.probes += 1;
                observer(ScanEvent {
                    probed: self.probes,
                    total: self.total as u64,
                });
                self.cache.insert(*index, resolved);
            }

            for &index in chunk {
                if self.cache.get(&index).copied().flatten() == Some(self.target) {
                    return Ok(Some(index));
                }
            }
        }

        for &index in indices {
            let Some(found) = self.cache.get(&index).copied().flatten() else {
                continue;
            };
            if found < self.target {
                if self.below.is_none_or(|current| found > current) {
                    self.below = Some(found);
                }
            } else if found > self.target && self.above.is_none_or(|current| found < current) {
                self.above = Some(found);
            }
        }

        Ok(None)
    }
}

/// 新しい順に並んだ履歴から `target` を探す。
///
/// 先頭 [`SEARCH_WINDOW`] 世代はそのまま調べる。残りは 4 点サンプリングで範囲を分割し、
/// バージョンの補間から見込みの高い区間を優先して再帰的に絞る。見つからなければ未探索の
/// 区間をすべて調べるため、最悪ケースは全世代の走査になる（フォールバックではなく、
/// 探索木をたどり切った結果）。
///
/// 1 バッチ（ウィンドウ・サンプル・子の全走査）は構造上つねに 4 件以下なので、
/// すべてのバッチを並列に取得する（フェーズは直列なので同時実行は最大 4）。
async fn guided_generation_search<P, Fut>(
    total: usize,
    target: &Version,
    probe: P,
    observer: &(dyn Fn(ScanEvent) + Sync),
) -> Result<SearchOutcome, Error>
where
    P: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<Option<Version>, Error>>,
{
    let mut searcher = Searcher {
        probe,
        cache: HashMap::new(),
        probes: 0,
        total,
        target: *target,
        below: None,
        above: None,
    };

    let window_end = total.min(SEARCH_WINDOW);
    if window_end > 0 {
        let indices: Vec<usize> = (0..window_end).collect();
        if let Some(index) = searcher.probe_batch(&indices, observer).await? {
            return Ok(SearchOutcome::Found(index));
        }
    }

    let mut ranges = Vec::new();
    if total > SEARCH_WINDOW {
        ranges.push(SearchRange {
            lo: SEARCH_WINDOW,
            hi: total,
            score: 0.0,
        });
    }

    while !ranges.is_empty() {
        ranges.sort_by(|a, b| a.score.total_cmp(&b.score).then(a.lo.cmp(&b.lo)));
        let range = ranges.remove(0);

        if range.hi - range.lo <= SEARCH_LEAF {
            let indices: Vec<usize> = (range.lo..range.hi).collect();
            if let Some(index) = searcher.probe_batch(&indices, observer).await? {
                return Ok(SearchOutcome::Found(index));
            }
            continue;
        }

        let len = range.hi - range.lo;
        let indices: Vec<usize> = (1..=SEARCH_SAMPLES)
            .map(|step| range.lo + len * step / (SEARCH_SAMPLES + 1))
            .collect();
        if let Some(index) = searcher.probe_batch(&indices, observer).await? {
            return Ok(SearchOutcome::Found(index));
        }
        let samples: Vec<(usize, Version)> = indices
            .iter()
            .filter_map(|&index| {
                searcher
                    .cache
                    .get(&index)
                    .copied()
                    .flatten()
                    .map(|value| (index, value))
            })
            .collect();

        if samples.is_empty() {
            // 比較できる世代が無い範囲は、4 件ずつのバッチで先頭から走査する。
            let mut start = range.lo;
            while start < range.hi {
                let end = (start + SEARCH_SAMPLES).min(range.hi);
                let indices: Vec<usize> = (start..end).collect();
                if let Some(index) = searcher.probe_batch(&indices, observer).await? {
                    return Ok(SearchOutcome::Found(index));
                }
                start = end;
            }
            continue;
        }

        let first = samples[0];
        let last = samples[samples.len() - 1];

        if first.0 > range.lo {
            let score = edge_score(target, first, range.lo, first.0, true);
            ranges.push(SearchRange {
                lo: range.lo,
                hi: first.0,
                score,
            });
        }

        for pair in samples.windows(2) {
            let (left, right) = (pair[0], pair[1]);
            let lo = left.0 + 1;
            let hi = right.0;
            if lo >= hi {
                continue;
            }
            let expected = interpolate_expected(left, right, target);
            ranges.push(SearchRange {
                lo,
                hi,
                score: segment_score(expected, lo, hi),
            });
        }

        if last.0 + 1 < range.hi {
            let score = edge_score(target, last, last.0 + 1, range.hi, false);
            ranges.push(SearchRange {
                lo: last.0 + 1,
                hi: range.hi,
                score,
            });
        }
    }

    Ok(SearchOutcome::Missing {
        probes: searcher.probes,
        below: searcher.below,
        above: searcher.above,
    })
}

/// `target` が入りそうな index を、両端のバージョンから線形補間で推定する。
fn interpolate_expected(left: (usize, Version), right: (usize, Version), target: &Version) -> f64 {
    if target >= &left.1 {
        return left.0 as f64;
    }
    if target <= &right.1 {
        return right.0 as f64;
    }

    let left_parts = left.1.components();
    let right_parts = right.1.components();
    let target_parts = target.components();

    for index in 0..4 {
        if left_parts[index] != right_parts[index] {
            let span = f64::from(left_parts[index] - right_parts[index]);
            if span <= 0.0 {
                break;
            }
            let offset = f64::from(left_parts[index].saturating_sub(target_parts[index]));
            let fraction = (offset / span).clamp(0.0, 1.0);
            return left.0 as f64 + (right.0 as f64 - left.0 as f64) * fraction;
        }
    }

    (left.0 as f64 + right.0 as f64) / 2.0
}

/// 推定位置が区間 `[lo, hi)` からどれだけ離れているか。区間内なら 0。
fn segment_score(expected: f64, lo: usize, hi: usize) -> f64 {
    if hi <= lo {
        return 0.0;
    }
    let start = lo as f64;
    let end = hi.saturating_sub(1) as f64;
    if expected < start {
        start - expected
    } else if expected > end {
        expected - end
    } else {
        0.0
    }
}

/// サンプル点より新しい側（`newer = true`）／古い側の端の区間 `[lo, hi)` のスコア。
fn edge_score(
    target: &Version,
    boundary: (usize, Version),
    lo: usize,
    hi: usize,
    newer: bool,
) -> f64 {
    let (index, version) = boundary;
    let expected = if newer {
        if target > &version {
            index as f64 - 1.0
        } else {
            index as f64
        }
    } else if target < &version {
        index as f64 + 1.0
    } else {
        index as f64
    };

    segment_score(expected, lo, hi)
}

/// 履歴から比較に使えないエントリを落とす。
///
/// - `manifest_id == 0`: 内容を伴わない変更（説明文の編集など）
/// - 同じ `manifest_id` の再掲: 巻き戻しやメタデータ更新（内容は同一なので先勝ち）
fn retain_comparable(history: Vec<VersionInfo>) -> (Vec<VersionInfo>, usize, usize) {
    let mut seen = HashSet::new();
    let mut dropped_zero = 0;
    let mut dropped_duplicate = 0;
    let mut kept = Vec::with_capacity(history.len());

    for info in history {
        if info.manifest_id == 0 {
            dropped_zero += 1;
            continue;
        }
        if !seen.insert(info.manifest_id) {
            dropped_duplicate += 1;
            continue;
        }
        kept.push(info);
    }

    (kept, dropped_zero, dropped_duplicate)
}

/// `.tmod` の配置から最新ビルドを選ぶ。
///
/// 想定レイアウトは `<YYYY>.<M>/<name>.tmod`。`YYYY.M` フォルダを持たない `.tmod` は
/// tModLoader 自身と同じくキー `(0, 12)`（v0.12）として扱う。同じキーが複数ある場合だけ
/// [`Error::UnexpectedContentLayout`] を返す。
fn pick_latest_by_layout(entries: &[&ManifestEntry]) -> Result<Option<ManifestEntry>, Error> {
    let names: Vec<&str> = entries
        .iter()
        .map(|entry| entry.filename.as_str())
        .collect();
    Ok(pick_latest_index(&names)?.map(|index| entries[index].clone()))
}

/// ファイル名の一覧から最新ブランチの index を選ぶ。
fn pick_latest_index(filenames: &[&str]) -> Result<Option<usize>, Error> {
    if filenames.is_empty() {
        return Ok(None);
    }

    let mut keyed: Vec<((u32, u32), usize)> = Vec::with_capacity(filenames.len());
    let mut invalid = Vec::new();
    let mut legacy = Vec::new();

    for (index, filename) in filenames.iter().enumerate() {
        match branch_key(filename) {
            Some((key, is_legacy)) => {
                if is_legacy {
                    legacy.push(*filename);
                }
                keyed.push((key, index));
            }
            None => invalid.push((*filename).to_string()),
        }
    }

    if !invalid.is_empty() {
        return Err(Error::UnexpectedContentLayout { files: invalid });
    }

    if !legacy.is_empty() {
        tracing::debug!(
            "treating {} .tmod path(s) without a YYYY.M folder as v0.12: {:?}",
            legacy.len(),
            legacy
        );
    }

    keyed.sort_by_key(|(key, _)| *key);
    if let Some(pair) = keyed.windows(2).find(|pair| pair[0].0 == pair[1].0) {
        return Err(Error::UnexpectedContentLayout {
            files: vec![
                filenames[pair[0].1].to_string(),
                filenames[pair[1].1].to_string(),
            ],
        });
    }

    Ok(keyed.last().map(|(_, index)| *index))
}

/// `.tmod` のパスからブランチのキーを取り出す。
///
/// 戻り値の 2 つ目は「`YYYY.M` フォルダを持たないため v0.12 として扱った」かどうか。
/// 空のファイル名は `None`。パス内のどこかに `YYYY.M` フォルダがあればそれを使う
/// （tModLoader の `AnalyzeWorkshopTmods` と同じ規則）。
fn branch_key(filename: &str) -> Option<((u32, u32), bool)> {
    let normalized = filename.replace('\\', "/");
    if normalized.is_empty() {
        return None;
    }

    let segments: Vec<&str> = normalized.split('/').collect();
    let folders = &segments[..segments.len().saturating_sub(1)];
    for folder in folders {
        if let Some(key) = parse_branch_folder(folder) {
            return Some((key, false));
        }
    }

    // フォルダが無い（ルート直下）か、`YYYY.M` 形式でないフォルダは v0.12 扱い。
    Some(((0, 12), true))
}

/// `YYYY.M` / `YYYY.MM` 形式のフォルダ名を `(年, 月)` にする。
fn parse_branch_folder(segment: &str) -> Option<(u32, u32)> {
    let (year, month) = segment.split_once('.')?;
    if year.len() != 4 || !year.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if month.is_empty() || month.len() > 2 || !month.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((year.parse().ok()?, month.parse().ok()?))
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
                .is_some_and(|prefix| prefix.culture.eq_ignore_ascii_case(culture))
        })
        .collect();
    selected.sort_by(|a, b| a.name.cmp(&b.name));
    selected
}

fn available_cultures(entries: &[FileEntry]) -> Vec<String> {
    let mut found: Vec<String> = entries
        .iter()
        .filter(|entry| is_hjson_entry(&entry.name))
        .flat_map(|entry| {
            let path = Path::new(&entry.name).with_extension("");
            let path = path.to_string_lossy().replace('\\', "/");
            path.split('/')
                .flat_map(|part| part.split('_').map(str::to_string))
                .collect::<Vec<String>>()
        })
        .filter(|segment| is_culture_segment(segment))
        .collect();

    found.sort_by(|a, b| {
        a.to_ascii_lowercase()
            .cmp(&b.to_ascii_lowercase())
            .then_with(|| a.cmp(b))
    });
    found.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    found
}

fn is_culture_segment(segment: &str) -> bool {
    if KNOWN_CULTURES
        .iter()
        .any(|known| known.eq_ignore_ascii_case(segment))
    {
        return true;
    }

    let alphabetic = |value: &str, min: usize, max: usize| {
        (min..=max).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphabetic())
    };

    let Some((language, region)) = segment.split_once('-') else {
        // 地域を持たないカルチャ（`xx`）も tModLoader の命名規則では有効。
        return alphabetic(segment, 2, 3);
    };

    let numeric_region = region.len() == 3 && region.bytes().all(|b| b.is_ascii_digit());
    alphabetic(language, 2, 3) && (alphabetic(region, 2, 4) || numeric_region)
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

    fn versions(values: &[&str]) -> Vec<Version> {
        values
            .iter()
            .map(|value| Version::parse(value).expect("version"))
            .collect()
    }

    async fn search(values: &[&str], target: &str) -> (SearchOutcome, u64) {
        let history = versions(values);
        let target = Version::parse(target).expect("target");
        let probed = std::sync::atomic::AtomicU64::new(0);
        let observer = |event: ScanEvent| {
            probed.store(event.probed, std::sync::atomic::Ordering::Relaxed);
        };
        let outcome = guided_generation_search(
            history.len(),
            &target,
            |index| {
                let resolved = history[index];
                async move { Ok(Some(resolved)) }
            },
            &observer,
        )
        .await
        .expect("search");
        (outcome, probed.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// 0.20 → 0.01 の狭義単調減少の履歴を作る。
    fn descending(count: usize) -> Vec<String> {
        (0..count)
            .map(|index| format!("0.{}.0.0", count - index))
            .collect()
    }

    #[tokio::test]
    async fn search_prefers_the_newest_window() {
        let values = descending(20);
        let refs: Vec<&str> = values.iter().map(String::as_str).collect();
        let (outcome, probes) = search(&refs, &values[2]).await;
        assert!(matches!(outcome, SearchOutcome::Found(2)));
        // 先頭 1 件 + 残り 3 件をまとめて取得するため 4 回
        assert_eq!(probes, 4);
    }

    #[tokio::test]
    async fn search_hits_the_newest_generation_in_one_batch() {
        let values = descending(20);
        let refs: Vec<&str> = values.iter().map(String::as_str).collect();
        let (outcome, probes) = search(&refs, &values[0]).await;
        assert!(matches!(outcome, SearchOutcome::Found(0)));
        // ウィンドウは 1 バッチで取得するため、当たり位置によらず 4 回
        assert_eq!(probes, 4);
    }

    #[tokio::test]
    async fn search_finds_a_deep_generation_without_scanning_everything() {
        let values = descending(40);
        let refs: Vec<&str> = values.iter().map(String::as_str).collect();
        let (outcome, probes) = search(&refs, &values[32]).await;
        assert!(matches!(outcome, SearchOutcome::Found(32)));
        assert!(probes < 40, "probes={probes}");
    }

    #[tokio::test]
    async fn search_prefers_the_newest_duplicate_inside_the_window() {
        // 巻き戻しで 0.2 が 0.1 より後ろに来る並び。先頭ウィンドウ内の 0.2 を返す
        let values = ["0.5.0", "0.4.0", "0.2.0", "0.1.0", "0.2.0", "0.0.1"];
        let (outcome, _) = search(&values, "0.2.0").await;
        assert!(matches!(outcome, SearchOutcome::Found(2)));
    }

    #[tokio::test]
    async fn search_takes_the_first_match_outside_the_window() {
        // 窓の外（index 4 と 6）に同じバージョンがある場合、葉の走査で先に見つかる index 4 を返す
        let values = [
            "0.9.0", "0.8.0", "0.7.0", "0.6.0", "0.5.0", "0.4.0", "0.5.0", "0.3.0",
        ];
        let (outcome, _) = search(&values, "0.5.0").await;
        assert!(matches!(outcome, SearchOutcome::Found(4)));
    }

    #[tokio::test]
    async fn search_scans_every_generation_before_reporting_a_miss() {
        let values = descending(20);
        let refs: Vec<&str> = values.iter().map(String::as_str).collect();
        let (outcome, probes) = search(&refs, "9.9.9").await;
        match outcome {
            SearchOutcome::Missing {
                below: Some(below),
                above: None,
                probes: reported,
            } => {
                assert_eq!(below.to_string(), "0.20.0.0");
                assert_eq!(reported, 20);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert_eq!(probes, 20);
    }

    #[tokio::test]
    async fn search_reports_both_neighbours_for_a_gap() {
        let (outcome, _) = search(&["0.3.0", "0.1.0"], "0.2.0").await;
        match outcome {
            SearchOutcome::Missing {
                below: Some(below),
                above: Some(above),
                ..
            } => {
                assert_eq!(below.to_string(), "0.1.0");
                assert_eq!(above.to_string(), "0.3.0");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[tokio::test]
    async fn search_scans_small_ranges_linearly() {
        let values = ["0.4.0", "0.3.0", "0.2.0", "0.1.0", "0.0.9"];
        let (outcome, probes) = search(&values, "0.0.9").await;
        assert!(matches!(outcome, SearchOutcome::Found(4)));
        assert_eq!(probes, 5);
    }

    #[tokio::test]
    async fn search_samples_at_most_four_generations_concurrently() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let names = descending(40);
        let values = versions(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let target = Version::parse("9.9.9").expect("target");
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        let outcome = guided_generation_search(
            values.len(),
            &target,
            |index| {
                let value = values[index];
                let active = Arc::clone(&active);
                let peak = Arc::clone(&peak);
                async move {
                    let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(current, Ordering::SeqCst);
                    tokio::task::yield_now().await;
                    active.fetch_sub(1, Ordering::SeqCst);
                    Ok(Some(value))
                }
            },
            &|_| {},
        )
        .await
        .expect("search");

        assert!(matches!(outcome, SearchOutcome::Missing { .. }));
        let peak = peak.load(Ordering::SeqCst);
        assert!(peak <= SEARCH_SAMPLES, "peak={peak}");
        assert!(peak >= 2, "sampling should overlap, peak={peak}");
    }

    #[tokio::test]
    async fn search_finds_a_match_in_the_head_window_when_later_generations_lack_tmods() {
        let history = versions(&["0.3.0", "0.2.0", "0.1.0"]);
        let target = Version::parse("0.1.0").expect("target");
        let outcome = guided_generation_search(
            history.len() + 2,
            &target,
            |index| {
                let resolved = history.get(index).copied();
                async move { Ok(resolved) }
            },
            &|_| {},
        )
        .await
        .expect("search");
        assert!(matches!(outcome, SearchOutcome::Found(2)));
    }

    #[tokio::test]
    async fn search_scans_ranges_linearly_when_every_sample_lacks_tmod() {
        // 窓とサンプルがすべて None のとき、4 件ずつの走査で深い一致を見つける
        let deep = Version::parse("0.1.0").expect("deep");
        let outcome = guided_generation_search(
            12,
            &deep,
            |index| {
                let value = (index == 11).then_some(deep);
                async move { Ok(value) }
            },
            &|_| {},
        )
        .await
        .expect("search");
        assert!(matches!(outcome, SearchOutcome::Found(11)));
    }

    #[test]
    fn interpolate_expected_places_the_target_between_samples() {
        let left = (10, Version::parse("0.4.0").expect("version"));
        let right = (20, Version::parse("0.2.0").expect("version"));
        let target = Version::parse("0.3.0").expect("target");
        let expected = interpolate_expected(left, right, &target);
        assert!((expected - 15.0).abs() < 0.01, "expected={expected}");
    }

    #[test]
    fn segment_score_is_zero_only_inside_the_range() {
        assert_eq!(segment_score(12.0, 10, 20), 0.0);
        assert_eq!(segment_score(9.0, 10, 20), 1.0);
        assert_eq!(segment_score(21.0, 10, 20), 2.0);
    }

    #[test]
    fn history_drops_entries_without_manifest_and_duplicates() {
        let info = |manifest_id: u64| VersionInfo {
            timestamp: 0,
            manifest_id,
            description: String::new(),
        };
        let (history, zero, duplicate) =
            retain_comparable(vec![info(3), info(0), info(3), info(2), info(2), info(1)]);
        assert_eq!(zero, 1);
        assert_eq!(duplicate, 2);
        assert_eq!(
            history.iter().map(|i| i.manifest_id).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
    }

    #[test]
    fn layout_pick_chooses_the_newest_branch_folder() {
        let names = [
            "2023.6/Mod.tmod",
            "Mod.tmod",
            "2025.1/Mod.tmod",
            "2024.12/Mod.tmod",
        ];
        assert_eq!(pick_latest_index(&names).expect("pick"), Some(2));
        assert_eq!(pick_latest_index(&[]).expect("empty"), None);
    }

    #[test]
    fn layout_pick_treats_unknown_folders_as_legacy_builds() {
        // ルート直下・未知フォルダは v0.12 として扱い、YYYY.M のビルドを優先する
        let names = ["2023.6/Mod.tmod", "bin/Mod.tmod"];
        assert_eq!(pick_latest_index(&names).expect("pick"), Some(0));
        let only_legacy = ["bin/Mod.tmod", "Mod.tmod"];
        assert!(matches!(
            pick_latest_index(&only_legacy),
            Err(Error::UnexpectedContentLayout { .. })
        ));
    }

    #[test]
    fn layout_pick_rejects_duplicate_keys() {
        let duplicates = ["2023.6/Mod.tmod", "2023.6/Other.tmod"];
        assert!(matches!(
            pick_latest_index(&duplicates),
            Err(Error::UnexpectedContentLayout { .. })
        ));
    }

    #[test]
    fn branch_keys_follow_the_workshop_layout() {
        assert_eq!(branch_key("2023.6/Mod.tmod"), Some(((2023, 6), false)));
        assert_eq!(branch_key("2025.10/Mod.tmod"), Some(((2025, 10), false)));
        assert_eq!(branch_key("Mod.tmod"), Some(((0, 12), true)));
        assert_eq!(branch_key("bin/Mod.tmod"), Some(((0, 12), true)));
        assert_eq!(branch_key("2023/Mod.tmod"), Some(((0, 12), true)));
        assert_eq!(branch_key("20236/Mod.tmod"), Some(((0, 12), true)));
        assert_eq!(branch_key("2023.6\\Mod.tmod"), Some(((2023, 6), false)));
        assert_eq!(branch_key(""), None);
    }

    #[test]
    fn culture_matching_ignores_ascii_case() {
        let entries = vec![
            entry("Localization/en-US_Mods.Example.hjson"),
            entry("Localization/ja-JP_Mods.Example.hjson"),
        ];
        assert_eq!(
            names(&entries, "ja-jp"),
            vec!["Localization/ja-JP_Mods.Example.hjson"]
        );
    }

    #[test]
    fn available_cultures_accepts_language_only_segments() {
        let entries = vec![
            entry("Localization/xx_Mods.Example.hjson"),
            entry("Localization/en-US_Mods.Example.hjson"),
        ];
        assert_eq!(available_cultures(&entries), vec!["en-US", "xx"]);
    }

    #[test]
    fn available_cultures_accepts_numeric_regions() {
        let entries = vec![
            entry("Localization/es-419_Mods.Example.hjson"),
            entry("Localization/pt-BR_Mods.Example.hjson"),
        ];
        assert_eq!(available_cultures(&entries), vec!["es-419", "pt-BR"]);
    }

    #[test]
    fn available_cultures_lists_segments_from_the_archive() {
        let entries = vec![
            entry("Localization/ja-JP_Mods.Example.hjson"),
            entry("Localization/en-US_Mods.Example.hjson"),
            entry("Localization/zh-Hans_Mods.Example.hjson"),
            entry("Mods.Example/Config.hjson"),
        ];
        assert_eq!(
            available_cultures(&entries),
            vec!["en-US", "ja-JP", "zh-Hans"]
        );
    }

    #[test]
    fn available_cultures_is_empty_without_culture_segments() {
        let entries = vec![entry("Mods.Example/Config.hjson")];
        assert!(available_cultures(&entries).is_empty());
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
