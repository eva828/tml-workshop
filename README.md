# tml-workshop

tModLoader の Steam Workshop アイテムを取得・解析する Rust ライブラリと CLI。

- **取得**: アイテム詳細・最新マニフェスト ID・マニフェストのファイル一覧
- **バージョン解決**: `.tmod` ヘッダから mod バージョンを解決し、一覧・指定取得に対応
- **ダウンロード**: `.tmod` のストリーム保存と内容の展開
- **ローカライズ**: `.tmod` 内の `.hjson` をカルチャー別に抽出し、hjson・json・csv・table で出力
- **キャッシュ**: CDN のマニフェストとチャンクをディスクにキャッシュ

## 必要環境

- Rust 1.88 以降（edition 2024）
- Nix を使う場合は `flake.nix` の devShell
- 実行には Steam への接続が必要

## インストール

```bash
cargo install --path .
# または
nix build
```

## クイックスタート

`<ITEM>` は Workshop のアイテム ID（数値）または slug（例 `ExternalLocalizer`）。

```bash
tml-workshop info ExternalLocalizer
tml-workshop versions ExternalLocalizer --limit 5
tml-workshop download ExternalLocalizer --extract
tml-workshop localize ExternalLocalizer --culture ja-JP --format json
```

## リファレンス

- CLI: `tml-workshop --help`、`tml-workshop <command> --help`
- ライブラリ: `cargo doc --open`
- 実行例: [examples/load_localization.rs](examples/load_localization.rs)、[examples/save_tmod.rs](examples/save_tmod.rs)

## 開発

```bash
cargo fmt --check
cargo clippy --all-targets
cargo test --lib --bins   # ネットワーク不要
cargo test --doc          # ドキュメントのコンパイル
cargo test                # Steam CDN 接続
```

`tests/client.rs` は実際の Workshop アイテムに接続するため、ネットワークとアイテムの公開状態が必要。
Nix では `nix develop -c cargo test` のように devShell 経由で実行する。

## 備考

このプロジェクトは AI の支援を受けて開発している。

## ライセンス

MIT（[LICENSE](LICENSE)）
