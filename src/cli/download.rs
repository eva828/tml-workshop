use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use indicatif::ProgressBar;
use tml_workshop::{
    CdnCache, ChunkInfo, Error, ItemId, ManifestEntry, ManifestId, TmodHeader, TmodReader,
    WorkshopClient,
};
use tokio::io::{AsyncWrite, AsyncWriteExt};

use super::CliError;
use super::args::DownloadArgs;
use super::io_error;
use super::progress::Progress;

pub async fn run(
    args: DownloadArgs,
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
    let manifest = client.fetch_manifest_by_id(manifest_id).await?;
    let entry = client
        .pick_latest_tmod(&manifest)
        .await?
        .ok_or(Error::NoTmodEntry(manifest_id))?;

    let mut reader = client.reader_for(&entry)?;
    let header = reader.parse_header().await?;

    let context = OutputContext {
        item_id,
        manifest_id,
        mod_name: header.mod_name.clone(),
        mod_version: header.mod_version.clone(),
    };

    match resolve_target(&args.output, &context, args.extract)? {
        Target::File(path) => save_tmod(&client, &entry, &header, &path, progress).await,
        Target::Extract(dir) => extract_tmod(&client, &entry, &header, &dir, progress).await,
    }
}

/// `-o` の解決結果。
#[derive(Debug, PartialEq, Eq)]
enum Target {
    /// `.tmod` をそのパスへ保存する。
    File(PathBuf),
    /// `.tmod` は一時領域に置き、中身をこのディレクトリへ展開する。
    Extract(PathBuf),
}

fn resolve_target(
    template: &str,
    context: &OutputContext,
    extract: bool,
) -> Result<Target, CliError> {
    let rendered = render_template(template, context)?;
    let trimmed = trim_trailing_separators(&rendered);
    let had_separator = trimmed.len() != rendered.len();

    if extract {
        require_directory_name(trimmed, &rendered)?;
        return Ok(Target::Extract(PathBuf::from(trimmed)));
    }

    if !had_separator {
        return Ok(Target::File(PathBuf::from(rendered)));
    }

    require_directory_name(trimmed, &rendered)?;
    validate_path_component(&context.mod_name)?;
    Ok(Target::File(
        PathBuf::from(trimmed).join(format!("{}.tmod", context.mod_name)),
    ))
}

fn require_directory_name(path: &str, rendered: &str) -> Result<(), CliError> {
    let mut components = Path::new(path).components();
    let first = components.next();
    let only_root = matches!(first, Some(Component::RootDir | Component::Prefix(_)))
        && components.next().is_none();

    if path.is_empty() || first.is_none() || only_root {
        return Err(CliError::msg(format!(
            "output template does not name a directory: {rendered:?}"
        )));
    }

    Ok(())
}

fn trim_trailing_separators(value: &str) -> &str {
    let mut end = value.len();
    while end > 1 {
        let last = value[..end].chars().next_back().expect("non-empty");
        if last == '/' || last == '\\' {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    &value[..end]
}

async fn save_tmod(
    client: &WorkshopClient,
    entry: &ManifestEntry,
    header: &TmodHeader,
    output: &Path,
    progress: &Progress,
) -> Result<(), CliError> {
    prepare_output(output).await?;

    let bars = DownloadBars::new(progress, entry, header);
    let started = Instant::now();
    let bytes = download_to(client, entry, output, &bars, progress).await?;

    println!(
        "Saved {} ({} bytes, {})",
        output.display(),
        bytes,
        format_elapsed(started.elapsed())
    );
    Ok(())
}

async fn prepare_output(output: &Path) -> Result<(), CliError> {
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| io_error("create directory", parent, e))?;
    }
    if tokio::fs::metadata(output)
        .await
        .is_ok_and(|meta| meta.is_dir())
    {
        return Err(CliError::msg(format!(
            "output path is a directory: {}",
            output.display()
        )));
    }
    Ok(())
}

/// 取得（圧縮バイト）と書込み（非圧縮バイト）の 2 本の bar。
struct DownloadBars {
    fetch: ProgressBar,
    write: ProgressBar,
}

impl DownloadBars {
    fn new(progress: &Progress, entry: &ManifestEntry, header: &TmodHeader) -> Self {
        Self {
            fetch: progress.bar(sum_compressed(&entry.chunks), "Downloading .tmod"),
            write: progress.bar(tmod_total_size(entry, header), "Writing .tmod"),
        }
    }

    fn finish(&self) {
        self.fetch.finish_and_clear();
        self.write.finish_and_clear();
    }
}

fn sum_compressed(chunks: &[ChunkInfo]) -> u64 {
    chunks
        .iter()
        .map(|chunk| u64::from(chunk.compressed_size))
        .sum()
}

async fn download_to(
    client: &WorkshopClient,
    entry: &ManifestEntry,
    output: &Path,
    bars: &DownloadBars,
    progress: &Progress,
) -> Result<u64, CliError> {
    let callback = progress.fetch_callback(bars.fetch.clone());
    let write_bar = bars.write.clone();
    let download = save_to_part(output, |part| async move {
        let mut file = tokio::fs::File::create(&part)
            .await
            .map_err(|e| io_error("create", &part, e))?;
        let bytes = client
            .save_tmod_with_progress(
                entry,
                CountingWriter::new(&mut file, Some(write_bar)),
                callback,
            )
            .await
            .map_err(|error| match error {
                Error::Io(source) => io_error("write", &part, source),
                other => CliError::from(other),
            })?;
        file.flush()
            .await
            .map_err(|e| io_error("flush", &part, e))?;
        file.sync_all()
            .await
            .map_err(|e| io_error("sync", &part, e))?;
        Ok::<u64, CliError>(bytes)
    });

    let result = download.await;
    bars.finish();
    result
}

async fn extract_tmod(
    client: &WorkshopClient,
    entry: &ManifestEntry,
    header: &TmodHeader,
    dir: &Path,
    progress: &Progress,
) -> Result<(), CliError> {
    if tokio::fs::metadata(dir)
        .await
        .is_ok_and(|meta| !meta.is_dir())
    {
        return Err(CliError::msg(format!(
            "extract path exists and is not a directory: {}",
            dir.display()
        )));
    }

    validate_path_component(&header.mod_name)?;

    let temp = TempDir::create()?;
    let tmod_path = temp.path().join(format!("{}.tmod", header.mod_name));

    let bars = DownloadBars::new(progress, entry, header);
    let started = Instant::now();
    let bytes = download_to(client, entry, &tmod_path, &bars, progress).await?;

    let extracted = extract_entries(&tmod_path, dir, progress).await?;

    println!(
        "Extracted {} files to {} ({} bytes, {})",
        extracted,
        dir.display(),
        bytes,
        format_elapsed(started.elapsed())
    );
    Ok(())
}

async fn extract_entries(
    tmod_path: &Path,
    dir: &Path,
    progress: &Progress,
) -> Result<usize, CliError> {
    let file = tokio::fs::File::open(tmod_path)
        .await
        .map_err(|e| io_error("open", tmod_path, e))?;
    let mut tmod = TmodReader::new(file);
    let header = tmod.parse_header().await?;

    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| io_error("create directory", dir, e))?;

    let spinner = progress.spinner("Extracting");
    let total = header.entries.len();
    for (index, entry) in header.entries.iter().enumerate() {
        validate_extract_entry(&entry.name)?;
        let data = tmod.extract_file(entry).await?;
        let dest = dir.join(&entry.name);
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| io_error("create directory", parent, e))?;
        }
        tokio::fs::write(&dest, data)
            .await
            .map_err(|e| io_error("write", &dest, e))?;
        spinner.set_message(format!("Extracting {}/{}", index + 1, total));
    }
    spinner.finish();

    Ok(total)
}

/// 展開中だけ使う一時ディレクトリ。drop で中身ごと消える。
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn create() -> Result<Self, CliError> {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let path =
            std::env::temp_dir().join(format!("tml-workshop-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&path)
            .map_err(|e| io_error("create temporary directory", &path, e))?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct OutputContext {
    item_id: ItemId,
    manifest_id: ManifestId,
    mod_name: String,
    mod_version: String,
}

fn render_template(template: &str, context: &OutputContext) -> Result<String, CliError> {
    let mut result = String::new();
    let mut rest = template;

    while let Some(start) = rest.find('{') {
        result.push_str(&rest[..start]);

        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            return Err(CliError::msg(format!(
                "unclosed '{{' in output template: {template}"
            )));
        };

        let name = &after[..end];
        let value = match name {
            "modname" => context.mod_name.clone(),
            "modversion" => context.mod_version.clone(),
            "itemid" => context.item_id.raw().to_string(),
            "manifestid" => context.manifest_id.raw().to_string(),
            _ => {
                return Err(CliError::msg(format!(
                    "unknown placeholder {{{name}}} in output template: {template}"
                )));
            }
        };
        validate_path_component(&value)?;
        result.push_str(&value);
        rest = &after[end + 1..];
    }

    result.push_str(rest);
    Ok(result)
}

fn validate_path_component(value: &str) -> Result<(), CliError> {
    const INVALID_CHARS: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

    if value.contains(INVALID_CHARS) {
        return Err(CliError::msg(format!(
            "value {value:?} contains characters invalid in a path component"
        )));
    }
    if value.chars().any(|c| c.is_control()) {
        return Err(CliError::msg(format!(
            "value {value:?} contains control characters"
        )));
    }
    Ok(())
}

fn tmod_total_size(entry: &ManifestEntry, header: &TmodHeader) -> u64 {
    entry.size.unwrap_or_else(|| {
        header
            .entries
            .last()
            .map(|e| e.offset + e.compressed_size as u64)
            .unwrap_or(0)
    })
}

fn validate_extract_entry(name: &str) -> Result<(), CliError> {
    if name.is_empty() {
        return Err(CliError::msg("empty entry name in .tmod"));
    }

    let path = Path::new(name);
    for component in path.components() {
        match component {
            Component::ParentDir => {
                return Err(CliError::msg(format!(
                    "unsafe entry path in .tmod (contains '..'): {name}"
                )));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(CliError::msg(format!(
                    "unsafe absolute entry path in .tmod: {name}"
                )));
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    Ok(())
}

fn format_elapsed(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    if secs >= 60 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn part_path(dest: &Path) -> Result<PathBuf, CliError> {
    let name = dest.file_name().ok_or_else(|| {
        CliError::msg(format!("output path has no file name: {}", dest.display()))
    })?;
    let mut part = name.to_os_string();
    part.push(".part");
    Ok(dest.with_file_name(part))
}

struct PartGuard {
    part: PathBuf,
    armed: bool,
}

impl PartGuard {
    fn new(part: PathBuf) -> Self {
        Self { part, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.part);
        }
    }
}

async fn save_to_part<F, Fut>(dest: &Path, op: F) -> Result<u64, CliError>
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = Result<u64, CliError>>,
{
    let part = part_path(dest)?;
    let mut guard = PartGuard::new(part.clone());
    let bytes = op(part.clone()).await?;
    tokio::fs::rename(&part, dest)
        .await
        .map_err(|e| io_error("move into place", dest, e))?;
    guard.disarm();
    Ok(bytes)
}

struct CountingWriter<W> {
    inner: W,
    bar: Option<ProgressBar>,
}

impl<W> CountingWriter<W> {
    fn new(inner: W, bar: Option<ProgressBar>) -> Self {
        Self { inner, bar }
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for CountingWriter<W> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let written = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = written
            && let Some(bar) = &self.bar
        {
            bar.inc(n as u64);
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

impl<W: Unpin> Unpin for CountingWriter<W> {}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> OutputContext {
        OutputContext {
            item_id: ItemId::new(2986383249),
            manifest_id: ManifestId::new(6272043491709940234),
            mod_name: "ExternalLocalizer".to_string(),
            mod_version: "0.1.14.11".to_string(),
        }
    }

    #[test]
    fn default_template_saves_a_file() {
        let target = resolve_target("./output/{modname}.tmod", &context(), false).expect("target");
        assert_eq!(
            target,
            Target::File(PathBuf::from("./output/ExternalLocalizer.tmod"))
        );
    }

    #[test]
    fn trailing_separator_saves_inside_the_directory() {
        let target = resolve_target("./ext/{modname}/", &context(), false).expect("resolve target");
        assert_eq!(
            target,
            Target::File(PathBuf::from(
                "./ext/ExternalLocalizer/ExternalLocalizer.tmod"
            ))
        );
    }

    #[test]
    fn extensionless_path_is_used_as_a_file_without_extract() {
        let target = resolve_target("./ext/{modname}", &context(), false).expect("target");
        assert_eq!(
            target,
            Target::File(PathBuf::from("./ext/ExternalLocalizer"))
        );
    }

    #[test]
    fn extract_keeps_the_tmod_suffix_in_the_directory_name() {
        let target = resolve_target("./output/{modname}.tmod", &context(), true).expect("target");
        assert_eq!(
            target,
            Target::Extract(PathBuf::from("./output/ExternalLocalizer.tmod"))
        );
    }

    #[test]
    fn extract_uses_extensionless_paths_as_directories() {
        for template in ["./ext/{modname}", "./ext/{modname}/"] {
            let target = resolve_target(template, &context(), true).expect("target");
            assert_eq!(
                target,
                Target::Extract(PathBuf::from("./ext/ExternalLocalizer"))
            );
        }
    }

    #[test]
    fn extract_rejects_a_root_output() {
        for template in ["/", ""] {
            let error = resolve_target(template, &context(), true).expect_err("must fail");
            assert!(error.to_string().contains("does not name a directory"));
        }
    }

    #[test]
    fn current_and_parent_directories_are_valid_directory_targets() {
        let target = resolve_target(".", &context(), true).expect("target");
        assert_eq!(target, Target::Extract(PathBuf::from(".")));

        let target = resolve_target("./", &context(), true).expect("target");
        assert_eq!(target, Target::Extract(PathBuf::from(".")));

        let target = resolve_target("./", &context(), false).expect("target");
        assert_eq!(
            target,
            Target::File(PathBuf::from("./ExternalLocalizer.tmod"))
        );
    }

    #[test]
    fn mod_names_with_path_characters_are_rejected() {
        let error = validate_path_component("bad/name").expect_err("must fail");
        assert!(error.to_string().contains("invalid in a path component"));
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tml-workshop-download-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[tokio::test]
    async fn save_to_part_renames_on_success() {
        let dir = scratch_dir("success");
        let dest = dir.join("mod.tmod");

        let bytes = save_to_part(&dest, |part| async move {
            tokio::fs::write(&part, b"payload")
                .await
                .map_err(|e| io_error("write", &part, e))?;
            Ok(7)
        })
        .await
        .expect("save_to_part");

        assert_eq!(bytes, 7);
        assert_eq!(std::fs::read(&dest).expect("dest"), b"payload");
        assert!(!dir.join("mod.tmod.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn save_to_part_removes_partial_file_on_error() {
        let dir = scratch_dir("failure");
        let dest = dir.join("mod.tmod");

        let error = save_to_part(&dest, |part| async move {
            tokio::fs::write(&part, b"half")
                .await
                .map_err(|e| io_error("write", &part, e))?;
            Err(CliError::msg("download failed"))
        })
        .await
        .expect_err("must fail");

        assert_eq!(error.to_string(), "download failed");
        assert!(!dest.exists());
        assert!(!dir.join("mod.tmod.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn save_to_part_keeps_existing_file_on_error() {
        let dir = scratch_dir("keep");
        let dest = dir.join("mod.tmod");
        std::fs::write(&dest, b"previous").expect("seed dest");

        save_to_part(&dest, |part| async move {
            tokio::fs::write(&part, b"half")
                .await
                .map_err(|e| io_error("write", &part, e))?;
            Err(CliError::msg("download failed"))
        })
        .await
        .expect_err("must fail");

        assert_eq!(std::fs::read(&dest).expect("dest"), b"previous");
        assert!(!dir.join("mod.tmod.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn temp_dir_is_removed_on_drop() {
        let path = {
            let temp = TempDir::create().expect("temp dir");
            assert!(temp.path().is_dir());
            temp.path().to_path_buf()
        };
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn part_path_appends_suffix_to_file_name() {
        assert_eq!(
            part_path(Path::new("./out/mod.tmod")).expect("part path"),
            PathBuf::from("./out/mod.tmod.part")
        );
    }

    #[tokio::test]
    async fn part_path_rejects_path_without_file_name() {
        let error = part_path(Path::new(".")).expect_err("must fail");
        assert!(error.to_string().contains("no file name"));
    }

    #[test]
    fn sum_compressed_adds_chunk_compressed_sizes() {
        let chunks = vec![
            ChunkInfo {
                sha1: vec![0],
                crc: 0,
                offset: 0,
                uncompressed_size: 100,
                compressed_size: 40,
            },
            ChunkInfo {
                sha1: vec![1],
                crc: 0,
                offset: 100,
                uncompressed_size: 200,
                compressed_size: 90,
            },
        ];
        assert_eq!(sum_compressed(&chunks), 130);
        assert_eq!(sum_compressed(&[]), 0);
    }

    #[test]
    fn format_elapsed_switches_to_minutes() {
        assert_eq!(format_elapsed(Duration::from_secs(9)), "9s");
        assert_eq!(format_elapsed(Duration::from_secs(192)), "3m12s");
    }
}
