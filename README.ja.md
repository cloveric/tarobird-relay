<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/title-dark.webp">
    <img src="assets/title.webp" width="660" alt="TaroBird Relay">
  </picture>
</p>

<p align="center">自分の VPS で動かす、TaroBird 用の Rust 製リレーです。<br>外出先のスマホから、家の PC につながります。</p>

<p align="center">
  <a href="docs/setup.ja.md"><img height="35" alt="導入手順" src="assets/setup-ja.webp"></a>
  <a href="#agent"><img height="35" alt="AI に依頼" src="assets/agent-ja.webp"></a>
  <a href="docs/screen-udp.md#ja"><img height="35" alt="画面 UDP" src="assets/screen-ja.webp"></a>
</p>

<p align="center"><sub><a href="#start">はじめに</a> &nbsp;·&nbsp; <a href="#ports">ポート</a> &nbsp;·&nbsp; <a href="#faq">よくある質問</a> &nbsp;·&nbsp; <a href="SECURITY.md">セキュリティ</a> &nbsp;·&nbsp; <a href="https://github.com/cloveric/tarobird">TaroBird</a> &nbsp;·&nbsp; <a href="README.md">English</a> &nbsp;·&nbsp; <a href="README.zh-CN.md">简体中文</a></sub></p>

<p align="center"><img src="assets/route-ja.webp" width="100%" alt="外出先から家の PC へ：スマホは HTTPS で自分の VPS に、家の PC は暗号化トンネルで同じ VPS につながり、どちらにも同じ会話が表示されている"></p>
<p align="center"><sub>Docker Compose または systemd · Linux VPS · AGPL-3.0</sub></p>

<a id="start"></a>

## はじめに

<p align="center"><img src="assets/steps-ja.webp" width="100%" alt="3 ステップ：VPS を用意、導入は AI に任せる、モバイル回線で確認"></p>

1. **Linux VPS を用意します。** ドメイン名があると便利ですが、専用のグローバル IPv4 だけでも使えます。スマホが信頼する HTTPS 証明書も必要です。取得方法は手順にあります。
2. **リレーを導入します。** 下のプロンプトを AI に渡すか、[導入手順](docs/setup.ja.md)に沿って自分で設定します。
3. **モバイル回線で確認します。** PC の TaroBird に[リレーアドレスを入力](https://cloveric.github.io/tarobird-site/ja/guide.html#server)し、スマホの Wi-Fi を切って試します。既存のペアリングはそのまま使えます。新しいスマホはペアリングが必要です。

<a id="agent"></a>

### AI に渡すプロンプト

この PC のターミナルと、VPS への SSH 接続を使える AI が必要です（Codex、Claude Code など）。パスワードや秘密鍵はチャットに貼り付けないでください。

```text
この手順で自分の Linux VPS に TaroBird 用の Rust リレーを構築してください。
https://github.com/cloveric/tarobird-relay/blob/main/docs/agent.md
既存のサービスを確認し、接続経路とペアリングを維持してください。秘密鍵は表示しないでください。
標準の TCP のみか、実験的な画面用 UDP も使うか、導入前に私に確認してください。
別のポートで外部からの HTTPS 接続、ホストの識別、添付ファイルの転送、再接続をテストしてください。
UDP を有効にした場合は、実際の映像と TCP への復帰も確認してください。
結果と元に戻す手順を報告し、本番経路の切り替え前に確認を取ってください。
```

## しくみ

<p align="center"><img src="assets/tile-ports-ja.webp" width="50%" alt="自宅のポート開放は不要：PC のほうから VPS に接続するので、ルーターの転送ルールは空のまま"><img src="assets/tile-hosts-ja.webp" width="50%" alt="VPS 1 台で最大 32 台：PC ごとに専用のポートと証明書"></p>
<p align="center"><img src="assets/tile-keys-ja.webp" width="50%" alt="鍵は自分の PC に：スマホから送ったメッセージは VPS 上では暗号化されたままで、PC で元に戻る"><img src="assets/tile-screen-ja.webp" width="50%" alt="画面をよりなめらかに：まず TCP で表示し、つながれば UDP に切り替わる"></p>
<p align="center"><sub>HTTPS の秘密鍵は自分の PC にだけあり、VPS には置きません。接続元のアドレス、時刻、通信量はリレーから見えます · <a href="SECURITY.md">セキュリティ</a></sub></p>

<a id="ports"></a>

## 使うポート

| VPS のポート | 接続する側 | 用途 |
|---|---|---|
| **TCP 8443** | スマホ | この PC の HTTPS 入口。PC ごとに 1 つ |
| **TCP 7443** | PC | 暗号化トンネル。すべての PC で共有 |
| **UDP 7443** | スマホと PC | 任意。画面の高速化 |

番号は例なので変更できます。証明書を HTTP で検証する場合は、VPS の TCP 80 も使います。自宅のルーターの設定は不要です。

<a id="faq"></a>

## よくある質問

<details>
<summary><b>UDP は必要ですか？</b></summary>

いいえ。チャット、ファイル、画面の表示、リモート操作は、どれも TCP で使えます。

画面をよく見る場合は、実験的な[画面用 UDP](docs/screen-udp.md#ja)を試せます。対象の PC だけ有効にすることもできます。最初は TCP で表示し、UDP がつながると切り替わります。UDP が途切れると TCP への復帰を試み、操作の再開が必要になる場合があります。

</details>

<details>
<summary><b>PC を追加するには？</b></summary>

新しい公開ポートと、その PC 専用のトンネル証明書を割り当てます。トンネルの入口は共有です。手順は[複数ホストの設定](docs/operations.md)をご覧ください。

</details>

<details>
<summary><b>すでにリレーがあります。移行できますか？</b></summary>

まず設定をコピーし、別のポートで確認してから切り替えます。制御プロトコルは v1〜v4、画面用 UDP は v3 と v4 に対応しています。

マネージド中継や、`localTls` でウェブサイトとポートを共有している場合は、今のサービスを残してください。

次のコマンドは設定と証明書ファイルを確認するだけで、ポートは開きません。

```sh
cargo build --locked --release
target/release/tarobird-relay --config /etc/tarobird-relay/relay.json --check
```

</details>

[導入手順](docs/setup.ja.md) · [運用ガイド](docs/operations.md) · [画面 UDP](docs/screen-udp.md#ja) · [テスト手順](docs/testing.md) · [AGPL-3.0-only](LICENSE)
