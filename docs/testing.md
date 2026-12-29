# 复现测试

Rust 1.95、Node 24 和 OpenSSL 3 或更高版本可运行下列测试。Node 只用于测试。测试使用临时凭据，不读取日常 Hub 的配置。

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

## 街机房间

`cargo test` 已包含街机部分：状态机、限额，以及经过真实 TCP 和 TLS 的完整流程。下面的命令另外模拟 64 间房同时对战 20 秒，打印经过中转的往返延迟：

```sh
ARCADE_ROOMS=64 cargo test --release arcade::tests::load -- --ignored --nocapture
```

这是本机回环测试，不代表公网延迟。

## Screen UDP

The Host interoperability tests include real mTLS tunnels, UDP negotiation and two concurrent Hosts. For video, install Playwright and the desired browser in the TaroBird client checkout. The optional fixture uses a synthetic canvas and two relay-only WebRTC peers. It checks both candidate types, transport, decoded frames, changing pixels and per-Host byte counts. It never captures a real desktop.

```sh
export TAROBIRD_SOURCE=/path/to/tarobird
RELAY_BROWSER=1 node --test --test-name-pattern 'screen UDP' tests/interop.mjs
RELAY_BROWSER=1 RELAY_WEBKIT=1 node --test --test-name-pattern 'screen UDP' tests/interop.mjs
```

For acceptance, also use an isolated TaroBird Host and an authorized viewer. Verify the TCP screen first, select the VPS path, observe increasing media counters, interrupt only UDP and confirm the TCP view resumes without disconnecting. Restore the network and verify that a new screen can use the relay. A STUN response confirms reachability only.


## Test a network interruption

Use a TaroBird checkout with the optional `--rust-relay` smoke fixture, installed client dependencies, Electron, Playwright, Node 24 and OpenSSL 3. Run the following in the TaroBird checkout. Set `RELAY_BIN` and `ELECTRON` to absolute executable paths and `LAB` to a short, private, absolute lab path ending in `.noindex`. The fixture generates temporary keys. Keep its output private and remove that run directory when finished.

```sh
node --import tsx client/electron/tests/screen-udp.smoke.mjs \
  --lab "$LAB" --electron "$ELECTRON" --rust-relay "$RELAY_BIN" \
  --mode relay --quality qhd --sustain-seconds 365
```

The fixture creates an isolated Host, a synthetic Electron screen and a real viewer. It pauses UDP at a loopback proxy, verifies moving TCP frames in the same session, then checks that UDP video and relay byte counts resume. For a shorter interaction test, replace `--sustain-seconds 365` with `--interaction`. Passing the fixture does not verify a phone, an ISP or a VPS firewall.
