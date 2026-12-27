<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/title-dark.webp">
    <img src="assets/title.webp" width="660" alt="TaroBird Relay">
  </picture>
</p>

<p align="center">The self-hosted relay for TaroBird. Written in Rust, running on your own VPS.<br>Your phone reaches the computers at home from anywhere.</p>

<p align="center">
  <a href="docs/setup.en.md"><img height="32" alt="Set up" src="assets/setup-en.webp"></a>
  <a href="#agent"><img height="32" alt="Ask an agent" src="assets/agent-en.webp"></a>
  <a href="docs/screen-udp.md#en"><img height="32" alt="Screen UDP" src="assets/screen-en.webp"></a>
</p>

<p align="center"><sub><a href="#start">Quick start</a> &nbsp;·&nbsp; <a href="#ports">Ports</a> &nbsp;·&nbsp; <a href="#faq">FAQ</a> &nbsp;·&nbsp; <a href="SECURITY.md">Security</a> &nbsp;·&nbsp; <a href="https://github.com/cloveric/tarobird">TaroBird</a> &nbsp;·&nbsp; <a href="README.zh-CN.md">简体中文</a> &nbsp;·&nbsp; <a href="README.ja.md">日本語</a></sub></p>

<p align="center"><img src="assets/route-en.webp" width="100%" alt="Reach home from anywhere: the phone connects to your VPS over HTTPS, the computers at home hold encrypted tunnels to the same VPS, and both sides show the same conversation"></p>
<p align="center"><sub>Docker Compose or systemd · Linux VPS · AGPL-3.0</sub></p>

<a id="start"></a>

## Quick start

<p align="center"><img src="assets/steps-en.webp" width="100%" alt="Three steps: get a Linux VPS, let an agent set it up, try it on mobile data"></p>

1. **Get a Linux VPS.** A domain name is best. A dedicated public IPv4 address also works. You also need an HTTPS certificate your phone trusts; the guide shows how to get one.
2. **Install the relay.** Send the prompt below to your agent, or follow the [setup guide](docs/setup.en.md) yourself.
3. **Try it on mobile data.** [Enter the relay address](https://cloveric.github.io/tarobird-site/guide.html#server) in TaroBird on the computer, then turn off Wi-Fi on the phone. Existing pairings keep working. A new phone still has to pair.

<a id="agent"></a>

### Send this to your agent

It needs a terminal on this computer and SSH access to the VPS. Codex or Claude Code, for example. Never paste passwords or private keys into the chat.

```text
Set up a Rust relay for this TaroBird computer on my Linux VPS using this guide.
https://github.com/cloveric/tarobird-relay/blob/main/docs/agent.md
Keep my existing routes and pairings. Never print secrets. Check existing services first.
Ask me to choose TCP (default) or TCP with experimental screen UDP before deployment.
On separate ports, verify HTTPS from outside, Host identity, an attachment and reconnection.
If enabled, verify video over UDP and fallback to TCP.
Report results and rollback steps. Ask before switching live traffic.
```

## How it works

<p align="center"><img src="assets/tile-ports-en.webp" width="50%" alt="No open ports at home: computers dial out to the VPS, so the port forwarding table stays empty"><img src="assets/tile-hosts-en.webp" width="50%" alt="One VPS, up to 32 computers: each has its own port and certificate"></p>
<p align="center"><img src="assets/tile-keys-en.webp" width="50%" alt="Your keys stay on your computer: a message is encrypted while it passes through the VPS and readable again on the computer"><img src="assets/tile-screen-en.webp" width="50%" alt="A smoother screen: it starts on TCP and switches to UDP when that works"></p>
<p align="center"><sub>The HTTPS private key stays on your computer, never on the VPS. The relay still sees addresses, timing and traffic volume · <a href="SECURITY.md">Security</a></sub></p>

<a id="ports"></a>

## Ports

| Port on the VPS | Who connects | What for |
|---|---|---|
| **TCP 8443** | Phone | HTTPS entry for this computer. One per computer |
| **TCP 7443** | Computers | Encrypted tunnel, shared by all of them |
| **UDP 7443** | Phone and computer | Optional screen acceleration |

These are example ports and you can change them. The VPS also needs TCP 80 if you validate the certificate over HTTP. Your router at home needs no setup.

<a id="faq"></a>

## FAQ

<details>
<summary><b>Do I need UDP?</b></summary>

No. Chats, files, screen viewing and remote control all work over TCP.

If you often watch a remote screen, try the experimental [screen UDP](docs/screen-udp.md#en). You can turn it on for chosen computers only. The picture starts on TCP and switches once UDP is available. If UDP drops, it tries to return to TCP, and you may need to resume control.

</details>

<details>
<summary><b>How do I add another computer?</b></summary>

Give it a new public port and its own tunnel certificate. All computers share the tunnel port. See [multi-Host setup](docs/operations.md).

</details>

<details>
<summary><b>I already run a relay. How do I move?</b></summary>

Copy the configuration and test it on separate ports first, then switch. Control protocols v1–v4 are supported. Screen UDP needs v3 or v4.

Keep your current service if it is a hosted relay, or if it uses `localTls` to share a port with a website.

This command only checks the configuration and certificate files. It opens no ports:

```sh
cargo build --locked --release
target/release/tarobird-relay --config /etc/tarobird-relay/relay.json --check
```

</details>

[Setup guide](docs/setup.en.md) · [Operations](docs/operations.md) · [Screen UDP](docs/screen-udp.md#en) · [Testing](docs/testing.md) · [AGPL-3.0-only](LICENSE)
