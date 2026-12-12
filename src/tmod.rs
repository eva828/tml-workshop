use crate::error::{Error, TmodError, VersionError};
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

const TMOD_MAGIC: &[u8; 4] = b"TMOD";

/// `.tmod` アーカイブ内の1ファイル分のメタデータ。
#[derive(Debug, Clone)]
pub struct FileEntry {
    /// アーカイブ内のファイル名（ディレクトリを含む）。
    pub name: String,
    /// 展開後のバイト数。
    pub uncompressed_size: u32,
    /// アーカイブ内の圧縮バイト数。無圧縮なら `uncompressed_size` と等しい。
    pub compressed_size: u32,
    /// `.tmod` 先頭からデータまでのバイトオフセット。
    pub offset: u64,
}

/// `.tmod` のヘッダ情報。
#[derive(Debug, Clone)]
pub struct TmodHeader {
    /// ビルドに使われた tModLoader のバージョン。
    pub tml_version: String,
    /// mod 名。
    pub mod_name: String,
    /// mod のバージョン。
    pub mod_version: String,
    /// `.tmod` に記録された 20 バイトのハッシュ。
    pub hash: [u8; 20],
    /// アーカイブ内のファイル一覧。
    pub entries: Vec<FileEntry>,
}

/// `.tmod` を読み出すリーダー。
///
/// ヘッダと各エントリのオフセットを解析し、必要なエントリだけを読み出せる。
/// `R` は [`tokio::io::AsyncRead`] と [`tokio::io::AsyncSeek`] を実装する必要がある。
pub struct TmodReader<R> {
    inner: R,
}

impl<R> TmodReader<R> {
    /// 任意の非同期リーダーを包む。
    pub fn new(reader: R) -> Self {
        Self { inner: reader }
    }
}

impl<R: tokio::io::AsyncRead + tokio::io::AsyncSeek + Unpin + Send> TmodReader<R> {
    /// 先頭からヘッダを解析し、各エントリのデータ位置を計算する。
    ///
    /// 解析前にリーダーを先頭へシークする。
    pub async fn parse_header(&mut self) -> Result<TmodHeader, Error> {
        self.inner.seek(SeekFrom::Start(0)).await?;

        let mut magic = [0u8; 4];
        self.inner.read_exact(&mut magic).await?;
        if magic != *TMOD_MAGIC {
            return Err(TmodError::InvalidMagic.into());
        }

        let tml_version = read_string(&mut self.inner).await?;

        let mut hash = [0u8; 20];
        self.inner.read_exact(&mut hash).await?;

        let mut sig = [0u8; 256];
        self.inner.read_exact(&mut sig).await?;

        let _file_data_len = read_u32le(&mut self.inner).await?;

        let mod_name = read_string(&mut self.inner).await?;
        let mod_version = read_string(&mut self.inner).await?;

        let entry_count = read_i32le(&mut self.inner).await?;
        if entry_count < 0 {
            return Err(TmodError::InvalidEntryCount(entry_count).into());
        }

        let mut entries = Vec::with_capacity(entry_count as usize);
        for _ in 0..entry_count {
            let name = read_string(&mut self.inner).await?;
            let uncompressed_size = read_u32le(&mut self.inner).await?;
            let compressed_size = read_u32le(&mut self.inner).await?;
            entries.push(FileEntry {
                name,
                uncompressed_size,
                compressed_size,
                offset: 0,
            });
        }

        let data_start = self.inner.stream_position().await?;
        let mut offset = data_start;
        for entry in &mut entries {
            entry.offset = offset;
            offset += entry.compressed_size as u64;
        }

        Ok(TmodHeader {
            tml_version,
            mod_name,
            mod_version,
            hash,
            entries,
        })
    }

    /// エントリのデータを読み出す。
    ///
    /// `compressed_size` と `uncompressed_size` が異なる場合は Deflate で展開する。
    pub async fn extract_file(&mut self, entry: &FileEntry) -> Result<Vec<u8>, Error> {
        self.inner.seek(SeekFrom::Start(entry.offset)).await?;

        let mut compressed = vec![0u8; entry.compressed_size as usize];
        self.inner.read_exact(&mut compressed).await?;

        if entry.compressed_size == entry.uncompressed_size {
            return Ok(compressed);
        }

        let mut decompressed = Vec::with_capacity(entry.uncompressed_size as usize);
        let mut decoder = flate2::read::DeflateDecoder::new(&compressed[..]);
        std::io::Read::read_to_end(&mut decoder, &mut decompressed)?;
        Ok(decompressed)
    }

    /// エントリを UTF-8 テキストとして読み出す。
    ///
    /// 内容が UTF-8 でない場合は [`Error::Io`]（`InvalidData`）を返す。
    pub async fn extract_file_as_text(&mut self, entry: &FileEntry) -> Result<String, Error> {
        let bytes = self.extract_file(entry).await?;
        String::from_utf8(bytes)
            .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))
    }
}

async fn read_7bit_int<R: tokio::io::AsyncRead + Unpin>(reader: &mut R) -> Result<i32, Error> {
    let mut result: u32 = 0;
    let mut shift = 0u32;

    loop {
        if shift >= 35 {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "7-bit encoded integer overflow",
            )));
        }

        let mut buf = [0u8; 1];
        reader.read_exact(&mut buf).await?;
        let byte = buf[0];

        result |= ((byte & 0x7F) as u32) << shift;
        shift += 7;

        if byte & 0x80 == 0 {
            break;
        }
    }

    Ok(result as i32)
}

async fn read_string<R: tokio::io::AsyncRead + Unpin>(reader: &mut R) -> Result<String, Error> {
    let len = read_7bit_int(reader).await?;
    if len <= 0 {
        return Ok(String::new());
    }

    let mut buf = vec![0u8; len as usize];
    reader.read_exact(&mut buf).await?;
    String::from_utf8(buf)
        .map_err(|e| Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))
}

async fn read_i32le<R: tokio::io::AsyncRead + Unpin>(reader: &mut R) -> Result<i32, Error> {
    let mut buf = [0u8; 4];
    reader.read_exact(&mut buf).await?;
    Ok(i32::from_le_bytes(buf))
}

async fn read_u32le<R: tokio::io::AsyncRead + Unpin>(reader: &mut R) -> Result<u32, Error> {
    let mut buf = [0u8; 4];
    reader.read_exact(&mut buf).await?;
    Ok(u32::from_le_bytes(buf))
}

/// mod のバージョン。2〜4 個の数値をドットで区切った形式。
///
/// 2 要素・3 要素のバージョンは 0 で埋めて比較するため、`1.2` と `1.2.0` は等しい。
#[derive(Debug, Clone, Copy)]
pub enum Version {
    /// `major.minor` 形式。
    Two(u32, u32),
    /// `major.minor.patch` 形式。
    Three(u32, u32, u32),
    /// `major.minor.patch.build` 形式。
    Four(u32, u32, u32, u32),
}

impl Version {
    /// `1.2` / `1.2.3` / `1.2.3.4` 形式の文字列を解析する。
    ///
    /// 各要素は `u32` で、要素数が 2〜4 以外なら [`VersionError::Invalid`] を返す。
    pub fn parse(input: &str) -> Result<Self, VersionError> {
        let parts: Vec<&str> = input.split('.').collect();
        let nums: Vec<u32> = parts
            .iter()
            .map(|p| {
                p.parse()
                    .map_err(|_| VersionError::Invalid(input.to_string()))
            })
            .collect::<Result<_, _>>()?;

        match nums.as_slice() {
            [a, b] => Ok(Version::Two(*a, *b)),
            [a, b, c] => Ok(Version::Three(*a, *b, *c)),
            [a, b, c, d] => Ok(Version::Four(*a, *b, *c, *d)),
            _ => Err(VersionError::Invalid(input.to_string())),
        }
    }

    /// 4 要素に正規化した数値（2・3 要素のバージョンは 0 埋め）。
    pub fn components(&self) -> [u32; 4] {
        self.parts()
    }

    fn parts(&self) -> [u32; 4] {
        match *self {
            Version::Two(a, b) => [a, b, 0, 0],
            Version::Three(a, b, c) => [a, b, c, 0],
            Version::Four(a, b, c, d) => [a, b, c, d],
        }
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for Version {}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.parts().cmp(&other.parts())
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Version::Two(a, b) => write!(f, "{a}.{b}"),
            Version::Three(a, b, c) => write!(f, "{a}.{b}.{c}"),
            Version::Four(a, b, c, d) => write!(f, "{a}.{b}.{c}.{d}"),
        }
    }
}
