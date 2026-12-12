# tml-workshop

tModLoader の Steam Workshop アイテムを取得・解析する Rust ライブラリと CLI。

## 機能

- **Steam / CDN**
  - 特定バージョンの `.tmod` ファイルの取得
  - チャンク単位のディスクキャッシュ
- **.tmod**
  - ヘッダ解析とエントリ読み出し
  - `.hjson` の抽出・パースと行位置付きフラット化

## インストール

```bash
cargo install --git https://github.com/eva828/tml-workshop

# Nix 2.30+
nix profile add github:eva828/tml-workshop
```

## クイックスタート

```bash
tml-workshop info <ITEMID/SLUG>
tml-workshop versions <ITEMID/SLUG> --limit 5   # VERSION / MANIFEST ID / UPDATED
tml-workshop download <ITEMID/SLUG>             # ./output/<modname>.tmod
tml-workshop download <ITEMID/SLUG> --extract   # ./output/<modname>.tmod/ に展開
tml-workshop localize <ITEMID/SLUG> --culture ja-JP --format json
```

## 開発

```bash
cargo fmt --check
cargo clippy --all-targets
cargo test --lib --bins   # ネットワーク不要
cargo test --doc          # ドキュメントのコンパイル
cargo test                # Steam CDN 接続
```

## 備考

AI を使用

## ライセンス

MIT
