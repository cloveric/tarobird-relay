# VPS 経由で TaroBird に接続する

[English](setup.en.md) · [简体中文](setup.md) · [日本語](setup.ja.md)

## 1 行でインストール

パソコンの TaroBird の「設定 → デバイスとネットワーク → このパソコン → 自分のサーバー」でサーバーの IP を入力できる場合は、この方法を使います。下の手順は不要です。表示された 1 行をコピーしてサーバーで実行すると、証明書、トンネル、アドレスは自動で設定されます。

サーバーの TCP 80、8443、7443 に外から接続できること（パソコンを 1 台増やすごとに 8444 と 7444 のように 1 組ずつ追加。開くポートと、まだ許可されていないポートは TaroBird が表示します）、ポート 80 を使うサイトがないこと、GitHub、ghcr.io、Docker Hub に接続できることが必要です。同じ 1 行をもう一度実行すると更新されます。

使わなくなったら、先に TaroBird で削除し、次にサーバーで一覧の `tarobird-relay-…` コンテナとファイルを削除します。

```sh
docker ps -a --filter name=tarobird-relay
docker rm -f 一覧の名前
rm -rf /opt/tarobird-relay
```

以下は手動で設定する手順です。

## 1. 接続先を決める

既存のパソコンと新しい Linux VPS を使います。移行時は稼働中の設定を残し、別ポートでテストしてください。VPS を指すドメイン名または専用のグローバル IPv4 と、対応する HTTPS 証明書を用意します。公開ポートは TLS をパソコンまで通します。SSH ホスト鍵を確認し、`my-relay` と `relay.example.com` を自分の値に置き換えます。両方で同じリビジョンを確認します。

```sh
git clone https://github.com/cloveric/tarobird-relay.git
cd tarobird-relay
git rev-parse HEAD
```

| ポート例 | 用途 | 公開範囲 |
|---|---|---|
| TCP 8443 | スマホからの HTTPS | VPS の公開ポート |
| TCP 7443 | パソコンからの相互 TLS | 可能なら接続元を限定 |
| UDP 7443 | 画面の映像 | 有効時のみ両端から VPS へ |
| TCP 19878 | 稼働確認 | VPS またはコンテナ内のループバック |
| TCP 9443 | パソコンの HTTPS | パソコンのループバック |
| TCP 80 | HTTP-01 認証 | この方式を使う場合のみ |

## 2. パソコンで準備する

OpenSSL 3 以降を使い、リポジトリの外に新しい非公開ディレクトリを用意します。[画面用 UDP](screen-udp.md#ja) を使う場合は生成コマンドに `--screen-udp 192.0.2.10` を追加し、例の IP を実際の VPS の IPv4 に置き換えます。最初のパソコンのみが対象です。

```sh
umask 077
ENDPOINT=relay.example.com
WORK="$HOME/.tarobird-relay-private"
sh deploy/prepare.sh "$ENDPOINT" "$WORK"
ssh my-relay 'umask 077 && mkdir -m 700 relay-stage'
scp "$WORK/vps/relay.json" "$WORK/vps/tunnel-ca.pem" \
  "$WORK/vps/tunnel-server.key" "$WORK/vps/tunnel-server.pem" my-relay:relay-stage/
```

`issuer/` はオフライン、`host/` はパソコンで保管します。VPS に転送するのは上記 4 ファイルだけです。トンネル用の内部名は DNS 登録不要です。有効期間 1 年のトンネル証明書と公開 HTTPS 証明書は別々に更新します。

## 3. VPS に導入する

次のいずれかを選びます。導入後は VPS 上の一時コピーを安全に削除し、パソコン側の原本は残します。

### Docker Compose

公式イメージ `ghcr.io/cloveric/tarobird-relay` は `linux/amd64` と `linux/arm64` に対応しています。Compose は既定で `latest` を使います。バージョンを固定するには、`compose.yaml` と同じ場所の `.env` に `TAROBIRD_RELAY_VERSION=0.1.0` と書きます。このソースからビルドする場合は、下の `docker compose pull` を `docker compose build` に置き換えます。

既存ディレクトリは上書きせず、UID 65532 が未使用であることを確認します。ユーザー名前空間に合わせて調整してください。UDP を使う場合は各 `docker compose` を `docker compose -f compose.yaml -f compose.udp.yaml` に置き換え、クラウドと VPS の両方でトンネルと同じ番号の UDP を許可します。

```sh
set -eu
sudo mkdir -m 0700 /etc/tarobird-relay
for file in relay.json tunnel-ca.pem tunnel-server.pem tunnel-server.key; do
  sudo install -m 0600 -o 65532 -g 65532 "$HOME/relay-stage/$file" /etc/tarobird-relay/
done
sudo chown 65532:65532 /etc/tarobird-relay
docker compose pull
docker compose run --rm --no-deps relay --check
docker compose up -d
docker compose exec -T relay tarobird-relay --health
```

### systemd

`systemctl --version` で 251 以降を確認します。古い環境では Compose を使います。互換性のある Linux 上で Rust 安定版と C コンパイラを使います。新規導入専用で、稼働確認後に自動起動を設定します。

```sh
cargo build --locked --release -j 2
target/release/tarobird-relay --config "$HOME/relay-stage/relay.json" --check
sudo sh deploy/install.sh "$PWD/target/release/tarobird-relay" "$HOME/relay-stage"
sudo systemctl status tarobird-relay --no-pager
```

## 4. スマホ用 HTTPS 証明書

既存の証明書とリスナーを再利用できます。新規発行時は証明書署名要求だけを送信します。`hub.key` はパソコンに残します。

```sh
scp "$WORK/host/hub.csr" my-relay:hub.csr
```

VPS 側の例では登録済みの Certbot と `/var/lib/tarobird-acme` の HTTP-01 用 webroot を使います。認証パスに外部から接続でき、ドメインまたは IP の証明書を発行できることを確認します。[手順](https://github.com/cloveric/tarobird/blob/main/docs/client/vps-relay-manual.md)を参照するか、別の認証局を使ってください。

```sh
ENDPOINT=relay.example.com
sudo install -d -m 0755 /var/lib/tarobird-chain
sudo install -m 0644 "$HOME/hub.csr" /var/lib/tarobird-chain/hub.csr
sudo install -m 0755 deploy/renew.sh /usr/local/sbin/tarobird-renew
sudo /usr/local/sbin/tarobird-renew "$ENDPOINT" /var/lib/tarobird-chain /var/lib/tarobird-acme
```

パソコンで証明書を取得し、検証します。スマホにはパソコンの証明書が提示されます。両方で[更新](operations.md)を設定します。

```sh
scp my-relay:/var/lib/tarobird-chain/fullchain.pem "$WORK/host/download.pem"
sh deploy/accept-chain.sh "$ENDPOINT" "$WORK/host" "$WORK/host/download.pem"
```

## 5. 接続を確認する

1. 既存 Hub の設定と公開鍵を非公開でバックアップします。`host/merge-fields.json` の `HOST_DIR` を絶対パスに変更し、`origins`、`tlsListeners`、`relays` に項目を追加します。単数形の `relay` は先に配列に移します。設定全体は置き換えないでください。
2. パソコンがアイドル状態のときに設定を再読み込みし、`--health` で稼働を、`--status` で各ホストの接続を確認します。UDP 使用時は `screenUdp.listening` と映像経路も確認します。
3. 携帯回線から公開ポートの `/health` を開き、HTTPS と接続先の公開鍵を確認します。ペアリング済みのパソコンに経路を追加し、添付ファイルと再接続を試します。既存の経路を残してください。
