<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/title-dark.webp">
    <img src="assets/title.webp" width="660" alt="TaroBird Relay">
  </picture>
</p>

<p align="center">Reach your computers from your phone through a Rust relay on your own VPS.<br>Keep your TaroBird pairings and permissions. No port forwarding at home.</p>

<p align="center">
  <a href="docs/setup.en.md"><img height="32" alt="Set up" src="assets/setup-en.webp"></a>
  <a href="#agent"><img height="32" alt="Ask an agent" src="assets/agent-en.webp"></a>
  <a href="docs/screen-udp.md#en"><img height="32" alt="Screen UDP" src="assets/screen-en.webp"></a>
</p>

<p align="center"><sub><a href="https://github.com/cloveric/tarobird">TaroBird</a> &nbsp;·&nbsp; <a href="SECURITY.md">Security</a> &nbsp;·&nbsp; <a href="README.zh-CN.md">简体中文</a> &nbsp;·&nbsp; <a href="README.ja.md">日本語</a></sub></p>

<p align="center"><img src="assets/route-en.webp" width="100%" alt="One VPS links your phone to computers that each open their own authenticated tunnel."></p>

## Quick start

1. **Choose a Linux VPS.** Use a DNS name or a dedicated public IPv4 and a trusted HTTPS certificate. Keep the HTTPS private key on the computer running TaroBird.
2. **Deploy with Docker Compose or systemd.** The [setup guide](docs/setup.en.md) uses TCP 8443 for your phone and TCP 7443 for outbound Host tunnels. Keep health checks on loopback.
3. **Verify before switching.** On cellular data, verify HTTPS and the Host public key. Add the VPS route to the existing computer in TaroBird. New devices still need pairing.

<a id="agent"></a>
<details>
<summary><b>Copy these instructions for your agent</b></summary>

```text
Set up a Rust relay for this TaroBird computer on my Linux VPS using this guide.
https://github.com/cloveric/tarobird-relay/blob/main/docs/agent.md
Keep my existing routes and pairings. Never print secrets. Check existing services first.
Ask me to choose TCP (default) or TCP with experimental screen UDP before deployment.
On separate ports, verify HTTPS from outside, Host identity, an attachment and reconnection.
If enabled, verify video over UDP and fallback to TCP.
Report results and rollback steps. Ask before switching live traffic.
```

</details>

## Do I need UDP?

TCP alone supports chats, files, screen control and video. For frequent remote viewing, try [screen UDP](docs/screen-udp.md#en) on the same port number as the tunnel. You can enable it for specific Hosts. The screen starts on TCP, upgrades when UDP is available and attempts to return to TCP if UDP drops. Authorized input may also use the encrypted data channel. You may need to resume control after a network change.

## Can I share a VPS?

Connect up to 32 computers through one tunnel listener. Give each computer a distinct public port and tunnel certificate. See [multi-Host setup](docs/operations.md). The relay forwards encrypted traffic and can observe network addresses, timing and traffic volume. TaroBird manages pairing and screen permissions.

## Moving an existing relay

Test a copy of your TCP or screen UDP configuration first. Control protocols v1–v4 are supported. Screen UDP requires v3 or v4. Keep your existing service for hosted relays or website multiplexing with `localTls`. The following checks local configuration and certificate files without opening any ports.

```sh
cargo build --locked --release
target/release/tarobird-relay --config /etc/tarobird-relay/relay.json --check
```

[Operations](docs/operations.md) · [Testing](docs/testing.md) · [AGPL-3.0-only](LICENSE)
