<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/title-dark.webp">
    <img src="assets/title.webp" width="660" alt="TaroBird Relay">
  </picture>
</p>

<p align="center">TaroBird 的自建中继，用 Rust 写成，跑在你自己的 VPS 上。<br>人在外面，手机照样连回家里的电脑。</p>

<p align="center">
  <a href="docs/setup.md"><img height="38" alt="部署指南" src="assets/setup-zh.webp"></a>
  <a href="#agent"><img height="38" alt="交给 AI" src="assets/agent-zh.webp"></a>
  <a href="docs/screen-udp.md"><img height="38" alt="屏幕加速" src="assets/screen-zh.webp"></a>
</p>

<p align="center"><sub><a href="#start">快速开始</a> &nbsp;·&nbsp; <a href="#ports">端口</a> &nbsp;·&nbsp; <a href="#faq">常见问题</a> &nbsp;·&nbsp; <a href="SECURITY.md">安全与隐私</a> &nbsp;·&nbsp; <a href="https://github.com/cloveric/tarobird">TaroBird</a> &nbsp;·&nbsp; <a href="README.md">English</a> &nbsp;·&nbsp; <a href="README.ja.md">日本語</a></sub></p>

<p align="center"><img src="assets/route-zh.webp" width="100%" alt="人在外面，电脑在家：手机用 HTTPS 连到你的 VPS，家里的电脑通过加密隧道连着同一台 VPS，两边打开的是同一段对话"></p>
<p align="center"><sub>Docker Compose 或 systemd · Linux VPS · AGPL-3.0</sub></p>

<a id="start"></a>

## 快速开始

<p align="center"><img src="assets/steps-zh.webp" width="100%" alt="三步：准备一台 VPS，交给 AI 去装，用流量试一次"></p>

1. **准备一台 Linux VPS。** 有域名最好，只有独立公网 IPv4 也可以。还要一张手机信任的 HTTPS 证书，指南里有申请方法。
2. **装上中继。** 把下面这段话发给你的 AI，或照着[部署指南](docs/setup.md)自己装。
3. **用手机流量试一次。** 先在电脑的 TaroBird 里[填上中转地址](https://cloveric.github.io/tarobird-site/zh/guide.html#server)，再关掉手机 Wi-Fi 试。原来的配对继续有效，新手机仍要扫码配对。

<a id="agent"></a>

### 发给你的 AI

它要能用这台电脑的终端，也能通过 SSH 登录 VPS，比如 Codex 或 Claude Code。密码和私钥不要发到聊天里。

```text
请按这份指南，在我的 Linux VPS 上给这台 TaroBird 电脑搭建 Rust 中继。
https://github.com/cloveric/tarobird-relay/blob/main/docs/agent.md
先检查已有服务，保留原线路和配对，不要输出密钥。
新建前问我选默认 TCP，还是另加实验性屏幕 UDP。
用独立端口测试外网 HTTPS、主机身份、附件和重连。
若开启 UDP，验证实际画面和 TCP 回退。
告诉我实测结果和回退办法，切换正式线路前先问我。
```

## 它怎么工作

<p align="center"><img src="assets/tile-ports-zh.webp" width="50%" alt="家里不用开端口：电脑主动连到 VPS，路由器的端口转发表一直是空的"><img src="assets/tile-hosts-zh.webp" width="50%" alt="一台 VPS，最多 32 台电脑：每台电脑有自己的端口和证书"></p>
<p align="center"><img src="assets/tile-keys-zh.webp" width="50%" alt="钥匙留在你的电脑上：手机发出的消息，经过 VPS 时是密文，到电脑上才还原"><img src="assets/tile-screen-zh.webp" width="50%" alt="看屏幕可以更流畅：先用 TCP 出画面，UDP 通了再切换"></p>
<p align="center"><sub>HTTPS 私钥只在你的电脑上，VPS 没有。中继仍能看到连接地址、时间和流量大小 · <a href="SECURITY.md">安全与隐私</a></sub></p>

<a id="ports"></a>

## 用到的端口

| VPS 上的端口 | 谁来连 | 做什么 |
|---|---|---|
| **TCP 8443** | 手机 | 这台电脑的 HTTPS 入口，每台电脑用一个 |
| **TCP 7443** | 电脑 | 加密隧道，所有电脑共用 |
| **UDP 7443** | 手机和电脑 | 可选，屏幕加速 |

这些是示例端口，都可以改。用 HTTP 方式申请证书时，VPS 还要开放 TCP 80。家里的路由器不用设置。

<a id="faq"></a>

## 常见问题

<details>
<summary><b>一定要开 UDP 吗？</b></summary>

不用。聊天、传文件、看屏幕和远程控制都能走 TCP。

经常远程看屏幕的话，可以试试实验性的[屏幕 UDP 加速](docs/screen-udp.md)，还可以只给指定的电脑开。画面先走 TCP，UDP 通了再切换；UDP 断开时会尝试回到 TCP，控制可能暂停，需要重新点一下。

</details>

<details>
<summary><b>怎么再加一台电脑？</b></summary>

给它分配一个新的公网端口和一张自己的隧道证书，隧道入口共用。步骤见[多主机配置](docs/operations.md)。

</details>

<details>
<summary><b>已经有中继了，怎么换过来？</b></summary>

先复制一份配置，在独立端口上测试，通过后再切换。控制协议支持 v1–v4，屏幕 UDP 需要 v3 或 v4。

如果你用的是托管中继，或用 `localTls` 让网站和中继共用端口，请保留原来的服务。

下面的命令只检查配置和证书文件，不会监听端口：

```sh
cargo build --locked --release
target/release/tarobird-relay --config /etc/tarobird-relay/relay.json --check
```

</details>

[部署指南](docs/setup.md) · [运行维护](docs/operations.md) · [屏幕 UDP](docs/screen-udp.md) · [复现测试](docs/testing.md) · [AGPL-3.0-only](LICENSE)
