use std::fmt;

use clap::{ArgAction, ArgGroup, Args, Parser, Subcommand, ValueEnum};

#[derive(Parser, Debug)]
#[command(
    name = "tml-workshop",
    author,
    version,
    about = "Download and inspect tModLoader Steam Workshop items",
    long_about = "Download and inspect tModLoader Steam Workshop items.\n\n<ITEM> is a numeric Workshop item ID or a slug (item name). Non-numeric values are searched by slug; zero or multiple matches are errors.\n\nA connection to Steam is required. On runtime failure the command prints 'error: ...' to stderr and exits with code 1; invalid arguments exit with code 2; an interrupt (Ctrl-C) stops the command and exits with code 130. Progress is only drawn when stderr is a terminal.",
    after_long_help = "Examples:\n  tml-workshop info ExternalLocalizer\n  tml-workshop versions ExternalLocalizer --limit 5\n  tml-workshop download ExternalLocalizer --extract\n  tml-workshop localize ExternalLocalizer --culture ja-JP --format json"
)]
pub struct Cli {
    #[arg(
        short,
        long,
        global = true,
        action = ArgAction::Count,
        help = "Increase logging verbosity (-v: info, -vv: debug)",
        long_help = "Increase logging verbosity. -v enables info logs for this tool and the CDN crate; -vv enables debug logs with noisy dependencies filtered out. RUST_LOG takes precedence when it is set."
    )]
    pub verbose: u8,

    #[arg(
        long,
        global = true,
        help = "Disable progress output",
        long_help = "Disable progress output. Progress is only drawn when stderr is a terminal."
    )]
    pub no_progress: bool,

    #[arg(
        long,
        global = true,
        help = "Disable the global cache",
        long_help = "Disable the on-disk cache for CDN manifests and chunks. The cache is stored in TML_WORKSHOP_CACHE_DIR if set, otherwise under the OS cache directory in 'tml-workshop'."
    )]
    pub no_cache: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Show details for a workshop item
    Info(InfoArgs),
    /// List the mod versions of a workshop item
    #[command(
        long_about = "List the mod versions of a workshop item.\n\nEach row shows the mod version, the Steam manifest ID, and the update date (UTC). Versions are resolved from .tmod headers, so long histories take time. The MANIFEST ID can be passed to 'download --manifest-id'.\n\nSteam change history can contain reverts, so the listed versions are not monotonic; the same version may appear more than once with different MANIFEST IDs. Entries without a manifest, repeated manifests, and generations without a .tmod are skipped.",
        after_long_help = "Examples:\n  tml-workshop versions ExternalLocalizer\n  tml-workshop versions ExternalLocalizer --limit 5"
    )]
    Versions(VersionsArgs),
    /// Download a .tmod file from a workshop item
    #[command(
        long_about = "Download a .tmod file from a workshop item.\n\n--version and --manifest-id are mutually exclusive. The output path is a template; invalid path characters are errors.\n\nWithout --extract the rendered path is the .tmod file, and a trailing separator means a directory to save <modname>.tmod into.\n\nWith --extract the rendered path (trailing separators removed) is the directory to unpack into, and the .tmod itself is downloaded to the system temporary directory and removed afterwards. Entries whose name is absolute on the current platform or contains '..' are rejected.\n\n--version looks up a generation with that mod version; the newest 4 generations are checked first. Steam history can contain reverts, so older versions may resolve to an earlier generation.",
        after_long_help = "Examples:\n  tml-workshop download ExternalLocalizer\n  tml-workshop download ExternalLocalizer --version 0.1.14.11\n  tml-workshop download ExternalLocalizer --manifest-id 6272043491709940234\n  tml-workshop download ExternalLocalizer -o './ext/{modname}/'\n  tml-workshop download ExternalLocalizer --extract\n  tml-workshop download ExternalLocalizer -o './ext/{modname}' --extract"
    )]
    Download(DownloadArgs),
    /// Dump the localization files of a workshop item's mod
    #[command(
        long_about = "Dump the localization files of a workshop item's mod.\n\nOnly .hjson files whose path has a segment equal to the culture string are selected; matching ignores ASCII case. The default is en-US; any culture string is accepted, and a miss lists the cultures present in the .tmod. Formats: hjson, json, csv, table. For hjson, multiple files are merged under their path prefixes and a single file is printed as-is. If no file matches, the command fails.",
        after_long_help = "Examples:\n  tml-workshop localize ExternalLocalizer\n  tml-workshop localize ExternalLocalizer --culture ja-JP\n  tml-workshop localize ExternalLocalizer --format json\n  tml-workshop localize ExternalLocalizer --format csv"
    )]
    Localize(LocalizeArgs),
}

#[derive(Debug, Clone)]
pub enum ItemSpec {
    Id(u64),
    Slug(String),
}

impl std::str::FromStr for ItemSpec {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(s.parse::<u64>()
            .map(ItemSpec::Id)
            .unwrap_or_else(|_| ItemSpec::Slug(s.to_string())))
    }
}

impl fmt::Display for ItemSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ItemSpec::Id(id) => write!(f, "{id}"),
            ItemSpec::Slug(slug) => write!(f, "{slug}"),
        }
    }
}

#[derive(Args, Debug)]
pub struct InfoArgs {
    /// Workshop item ID (numeric) or slug (non-numeric)
    #[arg(
        value_name = "ITEM",
        help = "Workshop item ID (numeric) or slug (non-numeric)",
        long_help = "Numeric values are used as Workshop item IDs. Non-numeric values are searched by slug; zero or multiple matches are errors."
    )]
    pub item: ItemSpec,
}

#[derive(Args, Debug)]
pub struct VersionsArgs {
    /// Workshop item ID (numeric) or slug (non-numeric)
    #[arg(
        value_name = "ITEM",
        help = "Workshop item ID (numeric) or slug (non-numeric)",
        long_help = "Numeric values are used as Workshop item IDs. Non-numeric values are searched by slug; zero or multiple matches are errors."
    )]
    pub item: ItemSpec,

    /// Maximum number of versions to list
    #[arg(
        short,
        long,
        help = "Maximum number of change-history entries to fetch",
        long_help = "Maximum number of Steam change-history entries to fetch. Entries without a manifest, repeated manifests, and generations without a .tmod are skipped, so fewer rows may be printed. If omitted, the whole history is fetched."
    )]
    pub limit: Option<u32>,
}

#[derive(Args, Debug)]
#[command(group(
    ArgGroup::new("version_spec")
        .args(["version", "manifest_id"])
        .multiple(false)
))]
pub struct DownloadArgs {
    /// Workshop item ID (numeric) or slug (non-numeric)
    #[arg(
        value_name = "ITEM",
        help = "Workshop item ID (numeric) or slug (non-numeric)",
        long_help = "Numeric values are used as Workshop item IDs. Non-numeric values are searched by slug; zero or multiple matches are errors."
    )]
    pub item: ItemSpec,

    /// Download the .tmod for this mod version
    #[arg(
        long,
        group = "version_spec",
        value_name = "VERSION",
        help = "Download the .tmod for this mod version",
        long_help = "Download the .tmod for this mod version. Cannot be combined with --manifest-id.\n\nThe search returns a generation with this version. The newest 4 generations are checked first, so recent versions resolve to the newest build; older versions may resolve to an earlier generation when reverts exist. The same version string can map to different builds, so use 'versions' and --manifest-id when an exact build matters. If no generation matches, every generation in the history is checked, which can take a while on long histories."
    )]
    pub version: Option<String>,

    /// Download the .tmod for this manifest ID
    #[arg(
        long,
        group = "version_spec",
        value_name = "MANIFEST_ID",
        help = "Download the .tmod for this manifest ID",
        long_help = "Download the .tmod for this manifest ID. Cannot be combined with --version."
    )]
    pub manifest_id: Option<u64>,

    /// Output path template. Supported placeholders:
    /// {modname}, {modversion}, {itemid}, {manifestid}
    #[arg(
        short,
        long,
        default_value = "./output/{modname}.tmod",
        value_name = "TEMPLATE",
        help = "Output path template. Supported placeholders: {modname}, {modversion}, {itemid}, {manifestid}",
        long_help = "Output path template. Placeholders: {modname}, {modversion}, {itemid}, {manifestid}. Default: ./output/{modname}.tmod. Without --extract a trailing separator makes the path a directory that receives <modname>.tmod; with --extract the path is the directory to unpack into (the .tmod goes to the system temporary directory). Values with invalid path characters are rejected."
    )]
    pub output: String,

    /// Extract the .tmod contents into the output directory
    #[arg(
        long,
        help = "Extract the .tmod contents into the output directory",
        long_help = "Extract the .tmod contents into the directory given by -o and do not keep the .tmod. With the default -o this is ./output/<modname>.tmod/ (a directory whose name keeps the .tmod suffix). The download is written to the system temporary directory (TMPDIR) and removed afterwards, so point TMPDIR at a disk-backed path when extracting large mods. Entry names that are absolute on the current platform or contain '..' are rejected. Ctrl-C works during download and extraction; if extraction is interrupted or fails, files already written remain in the directory."
    )]
    pub extract: bool,
}

#[derive(Args, Debug)]
#[command(group(
    ArgGroup::new("version_spec")
        .args(["version", "manifest_id"])
        .multiple(false)
))]
pub struct LocalizeArgs {
    /// Workshop item ID (numeric) or slug (non-numeric)
    #[arg(
        value_name = "ITEM",
        help = "Workshop item ID (numeric) or slug (non-numeric)",
        long_help = "Numeric values are used as Workshop item IDs. Non-numeric values are searched by slug; zero or multiple matches are errors."
    )]
    pub item: ItemSpec,

    /// Dump the localization for this mod version
    #[arg(
        long,
        group = "version_spec",
        value_name = "VERSION",
        help = "Dump the localization for this mod version",
        long_help = "Dump the localization for this mod version. Cannot be combined with --manifest-id."
    )]
    pub version: Option<String>,

    /// Dump the localization for this manifest ID
    #[arg(
        long,
        group = "version_spec",
        value_name = "MANIFEST_ID",
        help = "Dump the localization for this manifest ID",
        long_help = "Dump the localization for this manifest ID. Cannot be combined with --version."
    )]
    pub manifest_id: Option<u64>,

    /// Output format
    #[arg(
        short,
        long,
        value_enum,
        default_value = "hjson",
        help = "Output format",
        long_help = "Output format: hjson (default), json, csv, or table."
    )]
    pub format: OutputFormat,

    /// Only include entries for this culture (e.g. ja-JP)
    #[arg(
        long,
        default_value = "en-US",
        help = "Only include entries for this culture (e.g. ja-JP)",
        long_help = "Only include .hjson files with a path segment equal to this culture (e.g. ja-JP_Mods.X.hjson). Matching ignores ASCII case, so ja-jp also selects ja-JP. Default: en-US. Any culture string is accepted; if nothing matches, the error lists the cultures present in the .tmod."
    )]
    pub culture: String,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    /// HJSON (default).
    Hjson,
    /// JSON keyed by file path.
    Json,
    /// CSV with path, culture, prefix, key, and value columns.
    Csv,
    /// Aligned table with path, culture, key, and value columns.
    Table,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn verbose_flag_counts_occurrences() {
        let quiet = Cli::try_parse_from(["tml-workshop", "info", "1"]).expect("parse");
        assert_eq!(quiet.verbose, 0);

        let info = Cli::try_parse_from(["tml-workshop", "-v", "info", "1"]).expect("parse");
        assert_eq!(info.verbose, 1);

        let debug = Cli::try_parse_from(["tml-workshop", "-vv", "info", "1"]).expect("parse");
        assert_eq!(debug.verbose, 2);
    }

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn top_level_long_help_covers_item_resolution() {
        let help = Cli::command().render_long_help().to_string();
        assert!(help.contains("slug"));
        assert!(help.contains("code 1"));
        assert!(help.contains("code 2"));
    }

    #[test]
    fn download_long_help_covers_template_and_extract() {
        let mut command = Cli::command();
        let help = command
            .find_subcommand_mut("download")
            .expect("download")
            .render_long_help()
            .to_string();
        assert!(help.contains("{modname}"));
        assert!(help.contains("--manifest-id"));
        assert!(help.contains(".."));
    }

    #[test]
    fn localize_long_help_covers_culture_and_merge() {
        let mut command = Cli::command();
        let help = command
            .find_subcommand_mut("localize")
            .expect("localize")
            .render_long_help()
            .to_string();
        assert!(help.contains("en-US"));
        assert!(help.contains("merged"));
        assert!(help.contains("ja-JP"));
    }
}
