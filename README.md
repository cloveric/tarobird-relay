# TaroBird Relay

用自己的 Linux VPS 连接家里的 TaroBird 主机。手机沿用 TaroBird 的配对和权限，VPS 只转发加密连接。中继用 Rust 编写，运行时无需 Node、数据库或云端账号。

**[从零部署](docs/setup.md) · [给 Agent 的操作清单](docs/agent.md) · [运行维护](docs/operations.md) · [隐私边界](SECURITY.md)**

```text
手机 ── HTTPS ──▶ VPS 公网端口 A ─┐
                                   ├── 经各自的加密隧道 ──▶ 对应主机的 HTTPS 监听
手机 ── HTTPS ──▶ VPS 公网端口 B ─┘
                    共享隧道入口 ◀── 每台主机主动连接，使用独立证书
```

手机验证的是主机的 HTTPS 证书。中继根据公网端口和隧道客户端证书选择主机，不能用它登录一台尚未配对的电脑。主机不需要对家庭路由器做端口转发。

## 交给自己的 Agent

复制下面这段话，指定你自己的主机和 VPS。私钥、登录码和配对链接都留在设备上。

> 请按 https://github.com/cloveric/tarobird-relay/blob/main/docs/agent.md 为这台 TaroBird 主机准备自建中继。先检查已有线路、证书和端口，用独立端口验证。从主机向外连，保留局域网和原配对。不要输出密钥。完成后说明哪台主机已连、外网 HTTPS 和主机身份是否验证、如何回退。

## 已有隧道配置

如果已有常规自建 TCP 中继，可以复用原证书和配置副本。先在隔离端口测试，避免抢占现有服务。

```sh
cargo build --locked --release
target/release/tarobird-relay --config /etc/tarobird-relay/relay.json --check
target/release/tarobird-relay --config /etc/tarobird-relay/relay.json
```

新建线路请先按[部署步骤](docs/setup.md)生成专用凭据。支持 DNS、独立 IPv4、systemd 和 Docker Compose。示例只需开放两个 TCP 端口。运行中可随时查询：

```sh
tarobird-relay --config /etc/tarobird-relay/relay.json --status
```

- `--check` 解析路由、CA、证书链文件与密钥，检查端口配置冲突和证书私钥匹配，不监听端口。不能证明端口空闲、证书有效期、网络可达或主机已接入。
- `--health` 检查本机事件循环和端口配置。主机关机时仍能成功，适合健康探测。
- `--status` 输出本地 JSON。全部主机控制连接在线才返回成功。最终验收还要实际通过公网访问 HTTPS，核对主机身份。

## 兼容范围

| 能力 | 当前行为 |
|---|---|
| 自建 TCP 隧道 | 支持控制协议 v1–v4、按需建连、v4 预热、来源地址和 IP 无 SNI 连接 |
| 一台 VPS 多台主机 | 最多 32 台，每台独立公网端口与证书指纹，共享一个隧道入口 |
| 控制连接丢失 | 释放旧的等待项和预热连接。已配对的数据流可继续，前提是数据连接本身和两端仍然存活 |
| 远程屏幕 | 保留现有 TCP 路径，不要求开放 UDP。暂不提供可选屏幕 UDP 加速 |
| 其他产品功能 | 不提供托管中继账号、任意 TCP 转发或同端口网站 `localTls` 分流。含 `screenUdp`、`localTls` 等不支持字段的配置会明确报错 |

本仓库只提供自建中继。设备配对、线路选择和远程控制授权仍在 [TaroBird](https://github.com/cloveric/tarobird) 内管理。已依赖额外功能的用户请保留原线路。

## 复现测试

Rust 1.95、Node 24 和 OpenSSL 3 或更高版本 可运行下列测试。Node 只用于测试。测试使用临时凭据，不读取日常 Hub 的配置。

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
export RELAY_BIN="$PWD/target/release/tarobird-relay"
RELAY_LOAD=1 RELAY_SLOW=1 node --test tests/protocol.mjs
sh tests/certificates.sh  # Linux，模拟签发机构，无需真实域名
# 另一个已装好依赖的 TaroBird 源码目录
TAROBIRD_SOURCE=/path/to/tarobird node --test tests/interop.mjs
```

协议测试覆盖模拟旧版控制连接、重复接入、错误和重复令牌、预热超时、慢握手以及下载中途控制重连。`RELAY_LOAD=1` 追加 1,000 次独立传输并记录进程 RSS。 `RELAY_SLOW=1` 会用真实计时器验证单向心跳失效和暂停一分钟的文件传输，建议在 Linux 上运行。互通测试包含同一出口的并发请求，直接启动 TaroBird 的 RelayTunnel 和 HubServer，核对两个主机身份、按需连接、预热池、重连和代理路径上的加密数据。这些是隔离测试，不能代替公网、真实手机和长期负载验收。

AGPL-3.0-only · [License](LICENSE)
