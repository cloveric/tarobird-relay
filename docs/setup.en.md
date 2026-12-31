# Connect through your VPS

[English](setup.en.md) · [简体中文](setup.md) · [日本語](setup.ja.md)

## Install with one line

If TaroBird on your computer asks for the IP of your server under Settings → Devices & network → this computer → Your own server, use that and skip the steps below. Copy the line it shows and run it on the server. The certificate, the tunnel and the address are set up for you.

TCP 80, 8443 and 7443 of the server must be reachable from outside. Each further computer needs one more pair (8444 and 7444, and so on). TaroBird names the ports to open and tells you which are still blocked. No website may use port 80, and the server needs access to GitHub, ghcr.io and Docker Hub. Running the same line again updates the relay.

To stop using it, remove it in TaroBird first. Then delete the listed `tarobird-relay-…` containers and the files on the server:

```sh
docker ps -a --filter name=tarobird-relay
docker rm -f NAMES_FROM_THE_LIST
rm -rf /opt/tarobird-relay
```

The steps for a manual setup follow.

## 1. Choose an endpoint

Use a fresh Linux VPS, an existing TaroBird computer and a phone. For upgrades, preserve the running service and test a copy on separate ports. Pick a DNS name pointing to the VPS or a dedicated public IPv4 with a matching trusted HTTPS certificate. Pass TLS through to the Host. Verify the SSH host key and replace `my-relay` and `relay.example.com` with your own values. Review the same revision on both machines.

```sh
git clone https://github.com/cloveric/tarobird-relay.git
cd tarobird-relay
git rev-parse HEAD
```

| Example port | Purpose | Scope |
|---|---|---|
| TCP 8443 | Phone to Host over HTTPS | Public on VPS |
| TCP 7443 | Outbound mutual TLS tunnel from each Host | Restrict to Host egress if possible |
| UDP 7443 | Optional video from both peers | Only when explicitly enabled |
| TCP 19878 | Health | VPS or container loopback |
| TCP 9443 | Host HTTPS | Host loopback |
| TCP 80 | HTTP-01 validation | Only for this ACME method |

## 2. Prepare on the Host

Use OpenSSL 3 or later and a new private directory outside the checkout. For [optional screen UDP](screen-udp.md#en), append `--screen-udp 192.0.2.10` to the prepare command with the real VPS IPv4 in place of this example. Only the first Host will be enabled.

```sh
umask 077
ENDPOINT=relay.example.com
WORK="$HOME/.tarobird-relay-private"
sh deploy/prepare.sh "$ENDPOINT" "$WORK"
ssh my-relay 'umask 077 && mkdir -m 700 relay-stage'
scp "$WORK/vps/relay.json" "$WORK/vps/tunnel-ca.pem" \
  "$WORK/vps/tunnel-server.key" "$WORK/vps/tunnel-server.pem" my-relay:relay-stage/
```

Keep `issuer/` offline and `host/` on the computer. Only the four indicated files belong on the VPS. The internal tunnel name needs no DNS record. Renew the one-year tunnel certificates separately from public HTTPS.

## 3. Deploy on the VPS

Choose one method. After verifying installation, securely remove the temporary copies from the VPS staging directory. Preserve the Host originals.

### Docker Compose

The official image `ghcr.io/cloveric/tarobird-relay` supports `linux/amd64` and `linux/arm64`. Compose uses `latest`; to stay on one release, write `TAROBIRD_RELAY_VERSION=0.1.0` to a file named `.env` next to `compose.yaml`. To build this checkout instead, run `docker compose build` in place of `docker compose pull`.

Stop if the destination already exists. Confirm UID 65532 is unassigned or substitute its mapped UID if using user namespaces. For UDP, replace **every** `docker compose` below with `docker compose -f compose.yaml -f compose.udp.yaml` and allow UDP on the tunnel port in both firewalls.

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

Check `systemctl --version` for 251 or later. Use Compose on older systems. Build with stable Rust and a C compiler on compatible Linux. The installer targets a fresh installation and enables startup after a successful health probe.

```sh
cargo build --locked --release -j 2
target/release/tarobird-relay --config "$HOME/relay-stage/relay.json" --check
sudo sh deploy/install.sh "$PWD/target/release/tarobird-relay" "$HOME/relay-stage"
sudo systemctl status tarobird-relay --no-pager
```

## 4. HTTPS for the phone

Reuse a matching trusted Host certificate and listener if available. Otherwise, send only the public request from the Host. Keep `hub.key` on your computer.

```sh
scp "$WORK/host/hub.csr" my-relay:hub.csr
```

On the VPS, this example requires a registered Certbot and a working HTTP-01 webroot at `/var/lib/tarobird-acme`. Verify the challenge path externally and ensure your issuer supports the DNS name or IP. See the [certificate guide](https://github.com/cloveric/tarobird/blob/main/docs/client/vps-relay-manual.md) or use another trusted issuer.

```sh
ENDPOINT=relay.example.com
sudo install -d -m 0755 /var/lib/tarobird-chain
sudo install -m 0644 "$HOME/hub.csr" /var/lib/tarobird-chain/hub.csr
sudo install -m 0755 deploy/renew.sh /usr/local/sbin/tarobird-renew
sudo /usr/local/sbin/tarobird-renew "$ENDPOINT" /var/lib/tarobird-chain /var/lib/tarobird-acme
```

Retrieve and validate the chain on the Host. Schedule [renewal](operations.md) on **both** machines. The phone sees the certificate loaded on the Host.

```sh
scp my-relay:/var/lib/tarobird-chain/fullchain.pem "$WORK/host/download.pem"
sh deploy/accept-chain.sh "$ENDPOINT" "$WORK/host" "$WORK/host/download.pem"
```

## 5. Connect and verify

1. Back up the running Hub configuration and public key privately. Replace `HOST_DIR` in `host/merge-fields.json` with the absolute Host directory. Merge the entries into `origins`, `tlsListeners` and `relays`. Migrate a singular `relay` first. Preserve the existing identity and other routes.
2. Reload when the Host is idle. Check `--health` for process health and `--status` for connected public ports. For UDP verify `screenUdp.listening` and the selected video route.
3. From a cellular network verify HTTPS and the expected public key at the public `/health` endpoint. Add this route to your existing paired computer. Test an attachment and reconnection before switching. Keep responses private.
