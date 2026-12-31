# 自建 TaroBird 中继

[English](setup.en.md) · [简体中文](setup.md) · [日本語](setup.ja.md)

本指南用一台已有 TaroBird 的电脑和一台独立 Linux VPS。已有线路请先看[升级与回退](operations.md)。下面使用的 `relay.example.com`、`192.0.2.10` 和 SSH 别名 `my-relay` 都是示例。不要把真实值提交到 Git。

## 一行命令安装

电脑上的 TaroBird 如果在「设置 → 设备与网络 → 这台电脑 → 自己的服务器」里让你填写服务器 IP，就用这种方式，不用照下面的步骤做。填好后复制它给出的那一行，在服务器上运行，证书、隧道和地址都会自动完成。

服务器要能从外面访问 TCP 80、8443 和 7443，每多接一台电脑，再多开一对端口（8444 和 7444，依次往后）。TaroBird 会写明要开哪几个，也会提示哪几个还没放行。80 端口不能被别的网站占用，还要能访问 GitHub、ghcr.io 和 Docker Hub。再运行一次同一行就是更新。

不用了，先在 TaroBird 里移除，再到服务器上删除列出的 `tarobird-relay-…` 容器和文件：

```sh
docker ps -a --filter name=tarobird-relay
docker rm -f 列出的名字
rm -rf /opt/tarobird-relay
```

下面是手动安装的步骤。

## 1. 选线路

| 已有条件 | 怎么配 |
|---|---|
| 域名 | 将专用主机名解析到 VPS。用该主机名申请 HTTPS 证书。公网入口必须透传原始 TLS，普通终止 TLS 的 HTTP 反代不适用。 |
| 只有独立公网 IPv4 | 用实际 IP 生成 CSR，申请包含该 IP 的受信证书。手机使用同一个 IP。到期前必须续期并让电脑加载新链。 |
| 已有 TaroBird 自建中继 | TCP 和可选屏幕 UDP 配置可先用 `--check` 验证。保留原指纹和公网地址，避免重新配对。旧配置若使用绝对路径，请在副本中改成对应的容器路径或 systemd 凭据目录下的相对文件名。 |

先核对 VPS 的 SSH 主机密钥、系统架构、防火墙、云安全组和监听端口。不要为本项目停止已有服务。两端均从可信检出目录操作：

```sh
git clone https://github.com/cloveric/tarobird-relay.git
cd tarobird-relay
git rev-parse HEAD
```

| 默认示例端口 | 用途 | 暴露范围 |
|---|---|---|
| TCP 8443 | 手机访问该主机的 HTTPS 地址 | VPS 公网 |
| TCP 7443 | 主机主动建立 mTLS 隧道 | VPS，能限制到主机出口地址时优先限制 |
| UDP 7443 | 可选屏幕画面加速，端口号与隧道相同 | 仅启用时，VPS 需允许两端访问 |
| TCP 19878 | 中继健康接口 | 仅 VPS 或容器内的 127.0.0.1 |
| TCP 9443 | 主机端 HTTPS 监听 | 仅电脑的 127.0.0.1 |
| TCP 80 | 选用 HTTP-01 签发时的验证路径 | 仅相应 ACME 验证服务需要 |

如果修改端口，需要同步调整配置、Compose 映射、主机和防火墙。默认无需开放 UDP。若要加速远程屏幕，生成凭据前先看[屏幕 UDP](screen-udp.md)。DNS 记录会暴露它所指向的 VPS 地址，请勿填写家中主机的地址。

## 2. 在电脑准备隧道

先运行 `openssl version`，确认使用 OpenSSL 3 或更新版本。macOS 自带的 LibreSSL 不适用。若已通过 Homebrew 安装 OpenSSL 3，可先运行 `export PATH="$(brew --prefix openssl@3)/bin:$PATH"`，定时取证的脚本也要使用同一版本。输出目录必须是新目录，放在源码树之外。若用独立 IP，将 `ENDPOINT` 改成自己的 IPv4。

```sh
umask 077
ENDPOINT=relay.example.com
WORK="$HOME/.tarobird-relay-private"
sh deploy/prepare.sh "$ENDPOINT" "$WORK"
ssh my-relay 'umask 077 && mkdir -m 700 relay-stage'
scp "$WORK/vps/relay.json" "$WORK/vps/tunnel-ca.pem" \
  "$WORK/vps/tunnel-server.key" "$WORK/vps/tunnel-server.pem" my-relay:relay-stage/
```

私有 CA 的密钥在 `issuer/`，请离线保存。主机文件在 `host/`。不要将整个目录传到服务器。隧道证书名 `tarobot-tunnel.internal` 只供隧道验证，不用配置 DNS。示例隧道证书有效期一年，需与业务 HTTPS 证书分开管理。

## 3. 在 VPS 二选一

### Docker Compose

若选用屏幕 UDP，将下文每个 `docker compose` 替换为 `docker compose -f compose.yaml -f compose.udp.yaml`，按[加速指南](screen-udp.md)配置。

官方镜像 `ghcr.io/cloveric/tarobird-relay` 支持 `linux/amd64` 和 `linux/arm64`。Compose 默认使用 `latest`；想固定版本，在 `compose.yaml` 旁边的 `.env` 文件里写 `TAROBIRD_RELAY_VERSION=0.1.0`。想用本目录源码构建，把下面的 `docker compose pull` 换成 `docker compose build`。

使用 Linux 上的 Docker Engine 和 Compose。配置文件以只读方式挂载给容器内的非特权用户。以下命令针对全新安装，目录已存在时停止。确认 UID 65532 没有分配给其他本机用户。启用了用户命名空间映射的环境需使用相应的宿主 UID。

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

容器健康检查不会因家里电脑休眠而失败。进程退出由重启策略处理；单独的 unhealthy 标记不会触发 Docker 自动重启。

### 原生 systemd

先运行 `systemctl --version`。本服务文件要求 systemd 251 或更高版本，使用 `LoadCredential` 和 `%d`。Ubuntu 22.04 默认的 systemd 249 请用上面的 Docker Compose。编译时使用稳定 Rust 工具链和 C 编译器，执行阶段只运行 Rust 程序。在资源充足的同架构 Linux 上构建，再传到 VPS 也可以，注意 libc 兼容性。

```sh
cargo build --locked --release -j 2
target/release/tarobird-relay --config "$HOME/relay-stage/relay.json" --check
sudo sh deploy/install.sh "$PWD/target/release/tarobird-relay" "$HOME/relay-stage"
sudo systemctl status tarobird-relay --no-pager
```

安装脚本仅支持首次安装，启动且健康检查通过后才启用开机自启。失败时先在本机看 `journalctl -u tarobird-relay.service -n 20`，排除配置错误或端口冲突再重试。不要停止其他服务来腾端口。服务使用临时系统用户和只读凭据，`/etc/tarobird-relay` 由 root 独占。两种安装方式均需在复核后安全移除 VPS 上临时的 `relay-stage` 文件副本。不要删除电脑上的签发材料。

## 4. 配置手机访问用的 HTTPS

已有对应名称的受信任证书和本地监听时，可沿用原监听与原业务密钥，不需要生成第二套业务身份。新建时，由电脑的 `host/hub.csr` 申请公开证书，私钥 `host/hub.key` 留在电脑上。

下面的流程使用已注册的 Certbot 和现有 HTTP-01 webroot。确认从公网可以访问 `http://你的地址/.well-known/acme-challenge/` 下的测试文件，且服务实际使用 `/var/lib/tarobird-acme` 作为 webroot。没有此条件时先按 [TaroBird 公网证书指南](https://github.com/cloveric/tarobird/blob/main/docs/client/vps-relay-manual.zh-CN.md) 配置，或用其他受信任的签发方式。用 IP 时请先核对 [Certbot 的 IP 证书支持](https://letsencrypt.org/2026/03/11/shorter-certs-certbot) 和 [Certbot 参数说明](https://eff-certbot.readthedocs.io/en/stable/using.html)。

```sh
# 电脑，只传公开请求
scp "$WORK/host/hub.csr" my-relay:hub.csr
```

```sh
# VPS，替换为相同的域名或 IP
ENDPOINT=relay.example.com
sudo install -d -m 0755 /var/lib/tarobird-chain
sudo install -m 0644 "$HOME/hub.csr" /var/lib/tarobird-chain/hub.csr
sudo install -m 0755 deploy/renew.sh /usr/local/sbin/tarobird-renew
sudo /usr/local/sbin/tarobird-renew "$ENDPOINT" /var/lib/tarobird-chain /var/lib/tarobird-acme
```

```sh
# 电脑，接收证书，核对信任链、名称、期限和本地私钥
scp my-relay:/var/lib/tarobird-chain/fullchain.pem "$WORK/host/download.pem"
sh deploy/accept-chain.sh "$ENDPOINT" "$WORK/host" "$WORK/host/download.pem"
```

首次签发后马上安排[两端续期](operations.md)。只在 VPS 更新证书，手机仍会看到电脑上的旧证书。

## 5. 接入原主机并验证

1. 在运行中的主机查清实际状态目录。私下备份配置和原主机公钥。不要新建第二个 Hub。
2. 在电脑上打开 `$WORK/host/merge-fields.json`，把 `HOST_DIR` 替换为 `$WORK/host` 的实际绝对路径。将 `origins`、`tlsListeners`、`relays` 三个数组的条目合入现有配置，保留其他字段。已有单数 `relay` 时先按[原主机配置说明](https://github.com/cloveric/tarobird/blob/main/docs/client/vps-relay-manual.zh-CN.md) 迁入数组。不要用片段覆盖整份配置。
3. 主机空闲后按原方式加载配置。检查中继 `--status` 中对应公网端口的 `connected`。Docker 用 `docker compose exec -T relay tarobird-relay --status`，systemd 用 `sudo tarobird-relay --config /etc/tarobird-relay/relay.json --status`。
4. 换到外部网络，从 `https://你的地址:8443/health` 访问主机，核对 HTTPS 证书和返回的主机公钥。不要跳过 TLS 校验。不要把完整响应贴进公开工单。
5. 已配对手机为原主机添加线路，未配对设备走原有的配对流程。用移动数据试发消息、下载测试附件，核对目标和文件。失败时保留旧线路，按[维护说明](operations.md)查找断点。
