<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/title-dark.webp">
    <img src="assets/title.webp" width="660" alt="TaroBird Relay">
  </picture>
</p>

<p align="center">在自己的 VPS 上，用 Rust 中继连接电脑。<br>出门用手机，沿用原来的配对和权限。</p>

<p align="center">
  <a href="docs/setup.md"><img height="38" alt="部署指南" src="assets/setup-zh.webp"></a>
  <a href="#agent"><img height="38" alt="交给 AI" src="assets/agent-zh.webp"></a>
  <a href="docs/screen-udp.md"><img height="38" alt="屏幕加速" src="assets/screen-zh.webp"></a>
</p>

<p align="center"><sub><a href="https://github.com/cloveric/tarobird">TaroBird</a> &nbsp;·&nbsp; <a href="SECURITY.md">安全与隐私</a> &nbsp;·&nbsp; <a href="README.md">English</a> &nbsp;·&nbsp; <a href="README.ja.md">日本語</a></sub></p>

<p align="center"><img src="assets/route-zh.webp" width="100%" alt="手机通过自建 VPS 连接多台电脑，每台电脑主动建立独立的加密隧道"></p>

## 快速开始

1. **准备一台 Linux VPS。** 选择域名或独立公网 IPv4，准备手机可验证的 HTTPS 证书。证书私钥留在电脑上。
2. **选择部署方式。** 按[部署指南](docs/setup.md)使用 Docker Compose 或 systemd。示例中手机访问 TCP 8443，电脑主动连接 TCP 7443。健康接口仅在本机开放。
3. **验证后添加线路。** 在手机上用流量检查 HTTPS 和主机公钥，再给原来的电脑添加 VPS 线路。已有配对可以继续用，首次使用仍需配对。

<a id="agent"></a>
<details>
<summary><b>复制给 AI 的部署提示词</b></summary>

```text
请按这份指南，在我的 Linux VPS 上给这台 TaroBird 电脑搭建 Rust 中继。
https://github.com/cloveric/tarobird-relay/blob/main/docs/agent.md
先检查已有服务，保留原线路和配对，不要输出密钥。
新建前问我选默认 TCP，还是另加实验性屏幕 UDP。
用独立端口测试外网 HTTPS、主机身份、附件和重连。
若开启 UDP，验证实际画面和 TCP 回退。
告诉我实测结果和回退办法，切换正式线路前先问我。
```

</details>

## 什么时候需要 UDP？

聊天、传文件、远程控制和看屏幕都能用 TCP。如果你经常远程看屏幕，可以试试[屏幕 UDP 加速](docs/screen-udp.md)。它与隧道使用相同端口号，可只给指定电脑开启。画面先通过 TCP 显示，UDP 可用时再切换，UDP 中断时会尝试回到 TCP。已获授权的操作也可以走加密数据通道，切换网络后可能需要重新点击控制。

## 一台 VPS 可以连几台电脑？

最多 32 台。每台独立使用一个公网端口和一张隧道证书，共享同一个隧道入口。按[多主机配置](docs/operations.md)逐台添加。中继转发加密数据，可以看到连接地址、流量大小和时间。设备配对和屏幕控制权限由 TaroBird 管理。

## 已有中继怎么迁移？

常规 TCP 和屏幕 UDP 配置可以先用副本验证。控制协议支持 v1–v4，屏幕 UDP 需要 v3 或 v4。使用同端口网站分流 `localTls` 或托管中继的用户请保留原服务。下列命令只检查配置和证书文件，不会启动监听。

```sh
cargo build --locked --release
target/release/tarobird-relay --config /etc/tarobird-relay/relay.json --check
```

[运行维护](docs/operations.md) · [复现测试](docs/testing.md) · [AGPL-3.0-only](LICENSE)
