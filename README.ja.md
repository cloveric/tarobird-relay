<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/title-dark.webp">
    <img src="assets/title.webp" width="660" alt="TaroBird Relay">
  </picture>
</p>

<p align="center">自分の VPS に Rust 製の中継を置き、外出先からスマホでパソコンに接続。<br>TaroBird のペアリングと権限を引き継げます。自宅ルーターのポート開放は不要です。</p>

<p align="center">
  <a href="docs/setup.ja.md"><img height="35" alt="導入手順" src="assets/setup-ja.webp"></a>
  <a href="#agent"><img height="35" alt="AI に依頼" src="assets/agent-ja.webp"></a>
  <a href="docs/screen-udp.md#ja"><img height="35" alt="画面 UDP" src="assets/screen-ja.webp"></a>
</p>

<p align="center"><sub><a href="https://github.com/cloveric/tarobird">TaroBird</a> &nbsp;·&nbsp; <a href="SECURITY.md">セキュリティ</a> &nbsp;·&nbsp; <a href="README.md">English</a> &nbsp;·&nbsp; <a href="README.zh-CN.md">简体中文</a></sub></p>

<p align="center"><img src="assets/route-ja.webp" width="100%" alt="スマホから自分の VPS を経由して、個別のトンネルを持つ複数のパソコンに接続"></p>

## はじめに

1. **Linux VPS を用意します。** ドメイン名または専用のグローバル IPv4 と、スマホが信頼する HTTPS 証明書を使います。秘密鍵はパソコンに保管します。
2. **Docker Compose または systemd で導入します。** [導入例](docs/setup.ja.md)ではスマホ用に TCP 8443、パソコンからの接続用に TCP 7443 を使います。ヘルスチェックはローカル限定です。
3. **接続を確認します。** 携帯回線から HTTPS とホストの公開鍵を確認し、既存のパソコンに VPS 経路を追加します。初めて使う端末はペアリングが必要です。

<a id="agent"></a>
<details>
<summary><b>AI に渡す手順をコピー</b></summary>

```text
この手順で自分の Linux VPS に TaroBird 用の Rust リレーを構築してください。
https://github.com/cloveric/tarobird-relay/blob/main/docs/agent.md
既存のサービスを確認し、接続経路とペアリングを維持してください。秘密鍵は表示しないでください。
標準の TCP のみか、実験的な画面用 UDP も使うか、導入前に私に確認してください。
別のポートで外部からの HTTPS 接続、ホストの識別、添付ファイルの転送、再接続をテストしてください。
UDP を有効にした場合は、実際の映像と TCP への復帰も確認してください。
結果と元に戻す手順を報告し、本番経路の切り替え前に確認を取ってください。
```

</details>

## UDP は必要ですか？

チャット、ファイル、画面操作、映像には TCP が使えます。頻繁に画面を見るなら、トンネルと同じポート番号で[画面用 UDP](docs/screen-udp.md#ja) を試せます。パソコンごとに選択できます。最初は TCP で表示し、利用可能になると UDP に切り替わります。UDP が途切れたときは TCP への復帰を試みます。許可された操作も暗号化されたデータチャネルを使えます。回線の切り替え後は操作の再開が必要な場合があります。

## 1 台の VPS を共有できますか？

最大 32 台のパソコンを 1 つのトンネル入口に接続できます。それぞれに専用の公開ポートと証明書を割り当てます。[複数ホストの設定](docs/operations.md)をご覧ください。中継は暗号化されたデータを転送し、接続元のアドレス、時刻、通信量を把握できます。ペアリングと画面操作の権限は TaroBird で管理します。

## 既存の中継を移行するには？

まず TCP または画面用 UDP の設定をコピーして検証します。制御プロトコルは v1〜v4、画面用 UDP は v3 と v4 に対応しています。マネージド中継や `localTls` によるウェブサイトとのポート共有には既存のサービスを残してください。次のコマンドでポートを開かずに設定と証明書ファイルを確認できます。

```sh
cargo build --locked --release
target/release/tarobird-relay --config /etc/tarobird-relay/relay.json --check
```

[運用ガイド](docs/operations.md) · [テスト手順](docs/testing.md) · [AGPL-3.0-only](LICENSE)
