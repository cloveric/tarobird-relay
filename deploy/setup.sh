#!/bin/sh
# Installs or updates the relay for one TaroBird computer on this Linux server.
# TaroBird shows the complete line, including the setup code. Run it as is:
#   curl -fsSL https://raw.githubusercontent.com/cloveric/tarobird-relay/main/deploy/setup.sh | sh -s -- <setup code>
#
# Everything lives in Docker containers and in /opt/tarobird-relay:
#   tarobird-relay-<id>   the relay of one computer, with its own pair of ports
#   tarobird-relay-web    port 80, requests and renews the public certificates
# The private key of the HTTPS certificate never leaves your computer.
set -eu
umask 077

url=${TAROBIRD_SETUP_URL:-https://raw.githubusercontent.com/cloveric/tarobird-relay/main/deploy/setup.sh}
relay_image=${TAROBIRD_RELAY_IMAGE:-ghcr.io/cloveric/tarobird-relay:latest}
certbot_image=${TAROBIRD_CERTBOT_IMAGE:-certbot/certbot:latest}
base=/opt/tarobird-relay
owner=65532

fail() { printf '\nSetup stopped: %s\n' "$1" >&2; exit 1; }
step() { printf '==> %s\n' "$1"; }

# Free means that nothing on this server listens on the TCP port.
port_free() {
  hex=$(printf ':%04X' "$1")
  ! cat /proc/net/tcp /proc/net/tcp6 2>/dev/null |
    awk -v port="$hex" '$4 == "0A" && substr($2, length($2) - 4) == port { found = 1 } END { exit !found }'
}

need_port_80() {
  port_free 80 || fail 'port 80 is already used on this server, by a website for example. The certificate needs it. Free the port and run this line again, or let a Bot set up the relay beside your website: TaroBird has a button for that.'
}

install_docker() {
  step 'Installing Docker'
  if command -v apt-get >/dev/null 2>&1; then
    # The package of the distribution comes from the mirror the server already uses.
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -q && apt-get install -y -q docker.io || fail 'Docker could not be installed. Install it yourself, then run this line again.'
  else
    curl -fsSL https://get.docker.com | sh || fail 'Docker could not be installed. Install it yourself, then run this line again.'
  fi
  if command -v systemctl >/dev/null 2>&1; then systemctl enable --now docker >/dev/null 2>&1 || :; fi
}

# Options shared by both containers: no root, no capabilities, nothing writable
# outside the mounted folder, small limits and a short log.
run_container() {
  name=$1
  shift
  docker rm -f "$name" >/dev/null 2>&1 || :
  docker run --detach --name "$name" --restart unless-stopped --user "$owner:$owner" --read-only \
    --cap-drop ALL --security-opt no-new-privileges:true \
    --log-opt max-size=1m --log-opt max-file=3 "$@" >/dev/null
}

# Waits until a container that was just started answers.
answers() {
  name=$1 tries=0
  shift
  until "$@" >/dev/null 2>&1; do
    tries=$((tries + 1))
    if test "$tries" -ge 30; then
      docker logs --tail 20 "$name" >&2 || :
      fail "$name did not start."
    fi
    sleep 1
  done
}

main() {
  test "$#" = 1 || fail 'the setup code is missing. Copy the whole line from TaroBird.'
  test "$(uname -s)" = Linux || fail 'this line belongs on your Linux server, not on this computer.'
  if test "$(id -u)" != 0; then
    command -v sudo >/dev/null 2>&1 || fail 'run this line as root.'
    script=$(curl -fsSL "$url") || fail 'the setup script could not be downloaded again.'
    exec sudo sh -c "$script" tarobird-relay-setup "$1"
  fi
  case "$(uname -m)" in x86_64|amd64|aarch64|arm64) ;; *) fail "there is no relay image for $(uname -m)." ;; esac
  for tool in curl base64 tar gzip awk; do command -v "$tool" >/dev/null 2>&1 || fail "$tool is missing on this server."; done

  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  trap 'exit 1' HUP INT TERM
  mkdir "$tmp/in"
  # Only these names are taken from the code.
  printf '%s' "$1" | base64 -d 2>/dev/null | gzip -dc 2>/dev/null | tar -xf - -C "$tmp/in" \
    id name relay.json tunnel-ca.pem tunnel-server.pem tunnel-server.key hub.csr 2>/dev/null ||
    fail 'the setup code is damaged. Copy the whole line from TaroBird again.'
  for file in id name relay.json tunnel-ca.pem tunnel-server.pem tunnel-server.key hub.csr; do
    test -f "$tmp/in/$file" && ! test -L "$tmp/in/$file" || fail 'the setup code is damaged. Copy the whole line from TaroBird again.'
  done
  id=$(cat "$tmp/in/id")
  address=$(cat "$tmp/in/name")
  case "$id" in ''|*[!a-f0-9]*) fail 'the setup code is damaged. Copy the whole line from TaroBird again.' ;; esac
  case "$address" in ''|[.-]*|*[!a-z0-9.-]*) fail 'the setup code is damaged. Copy the whole line from TaroBird again.' ;; esac

  if ! command -v docker >/dev/null 2>&1; then
    # Before Docker is installed: a server that cannot be used stays as it was.
    need_port_80
    install_docker
  fi
  docker info >/dev/null 2>&1 || fail 'Docker is installed but not running. Start it, then run this line again.'

  relay=tarobird-relay-$id
  web=tarobird-relay-web
  if test -z "$(docker ps -q --filter "name=^$web\$")"; then
    need_port_80
  fi
  # A computer keeps its ports. A second computer gets the next free pair.
  public=
  if test -f "$base/$id/ports"; then read -r public tunnel <"$base/$id/ports" || :; fi
  if test -z "$public" || test -z "$(docker ps -q --filter "name=^$relay\$")"; then
    set -- "$public" 8443 8444 8445 8446 8447 8448 8449 8450
    public=
    for port; do
      if test -n "$port" && port_free "$port" && port_free "$((port - 1000))"; then public=$port; break; fi
    done
    test -n "$public" || fail 'the ports 8443 to 8450 are all in use on this server.'
    tunnel=$((public - 1000))
  fi

  step 'Downloading the relay'
  docker pull -q "$relay_image" >/dev/null || docker image inspect "$relay_image" >/dev/null 2>&1 || fail 'the relay image could not be downloaded from ghcr.io.'
  docker pull -q "$certbot_image" >/dev/null || docker image inspect "$certbot_image" >/dev/null 2>&1 || fail 'the Certbot image could not be downloaded from Docker Hub. Where Docker Hub is blocked, set up a registry mirror for Docker first, then run this line again.'

  step "Starting the relay on the ports $public and $tunnel"
  site=$base/web/data/sites/$id
  mkdir -p "$base/$id/config" "$site"
  chmod 0755 "$base" "$base/web"
  chmod 0711 "$base/$id"
  printf '%s %s\n' "$public" "$tunnel" >"$base/$id/ports"
  for file in relay.json tunnel-ca.pem tunnel-server.pem tunnel-server.key; do
    install -m 0400 "$tmp/in/$file" "$base/$id/config/$file"
  done
  install -m 0400 "$tmp/in/hub.csr" "$site/hub.csr"
  printf '{"name":"%s","publicPort":%s,"tunnelPort":%s}\n' "$address" "$public" "$tunnel" >"$site/site.json"
  chown -R "$owner:$owner" "$base/$id/config" "$base/web/data"
  docker run --rm --user "$owner:$owner" --read-only --network none --cap-drop ALL \
    -v "$base/$id/config:/config:ro,Z" "$relay_image" --config /config/relay.json --check >/dev/null ||
    fail 'the relay refused its settings. Create a new line in TaroBird and try again.'
  run_container "$relay" --pids-limit 16 --memory 256m --ulimit core=0 --ulimit nofile=16384:16384 \
    -p "$public:8443/tcp" -p "$tunnel:7443/tcp" -v "$base/$id/config:/config:ro,Z" "$relay_image" ||
    fail "the ports $public and $tunnel could not be opened."

  step 'Starting the certificate service on port 80'
  web_service >"$base/web/serve.py"
  chmod 0644 "$base/web/serve.py"
  run_container "$web" --pids-limit 64 --memory 256m --tmpfs /tmp:mode=1777,size=16m \
    -e PYTHONDONTWRITEBYTECODE=1 -e "TAROBIRD_CERTBOT_ARGS=${TAROBIRD_CERTBOT_ARGS:-}" \
    -p 80:8080/tcp -v "$base/web/serve.py:/serve.py:ro,Z" -v "$base/web/data:/data:Z" \
    --entrypoint python3 "$certbot_image" -u /serve.py || fail 'port 80 could not be opened.'

  # Not the status of this computer: the first look at it starts the request for
  # the certificate, and that has to come from outside.
  answers "$relay" docker exec "$relay" /usr/local/bin/tarobird-relay --config /config/relay.json --health
  answers "$web" curl -s --noproxy '*' -o /dev/null http://127.0.0.1/
  cat <<DONE

The relay is running. Go back to TaroBird, it finishes the setup by itself.

If TaroBird keeps waiting, open these TCP ports in the firewall of your
cloud provider: 80, $public and $tunnel
DONE
}

web_service() {
  cat <<'PYTHON'
"""Port 80 of a TaroBird relay server.

Answers the HTTP-01 challenge, renews the certificates and hands out the public
part of them. TaroBird checks each chain against the private key it keeps on the
computer and against the public certificate authorities.
"""
import http.server
import ipaddress
import json
import os
import re
import shlex
import shutil
import subprocess
import tempfile
import threading
import time

from cryptography import x509
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

DATA = "/data"
SITES = f"{DATA}/sites"
WEBROOT = f"{DATA}/webroot"
PATH = re.compile(r"/\.well-known/(?:tarobird/([a-f0-9]{8,64})\.json|acme-challenge/([A-Za-z0-9_-]{1,200}))")
HOUR = 3600
EXTRA = shlex.split(os.environ.get("TAROBIRD_CERTBOT_ARGS", ""))

wake = threading.Event()
asked = set()     # computers that reached this server, so port 80 is open
problems = {}     # id -> "failed" or "limited"
retry_at = {}     # id -> time of the next attempt after a failure


def log(text):
    print(time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), text, flush=True)


def public_key(item):
    return item.public_key().public_bytes(Encoding.DER, PublicFormat.SubjectPublicKeyInfo)


def read(site, name):
    with open(f"{SITES}/{site}/{name}", "rb") as file:
        return file.read()


def matching(site, chain):
    """The leaf, when the chain belongs to the current request of this computer."""
    leaf = x509.load_pem_x509_certificates(chain)[0]
    request = x509.load_pem_x509_csr(read(site, "hub.csr"))
    return leaf if public_key(leaf) == public_key(request) else None


def current(site):
    try:
        chain = read(site, "fullchain.pem")
        leaf = matching(site, chain)
    except (OSError, ValueError):
        return None, None
    if leaf is None or leaf.not_valid_after_utc.timestamp() <= time.time():
        return None, None
    return chain, leaf


def due(site):
    if time.time() < retry_at.get(site, 0):
        return False
    _, leaf = current(site)
    if leaf is None:
        # The first request waits until TaroBird got through on port 80. Failed
        # attempts count against a limit of the certificate authority.
        return site in asked
    start, end = leaf.not_valid_before_utc.timestamp(), leaf.not_valid_after_utc.timestamp()
    # Certificates for an IP address last less than a week. Leave the computer
    # three days to collect a new one, and a third of the time for longer ones.
    return end - time.time() < max(3 * 24 * HOUR, (end - start) / 3)


def issue(site):
    name = json.loads(read(site, "site.json"))["name"]
    try:
        ipaddress.ip_address(name)
        target = ["--ip-address", name, "--preferred-profile", "shortlived"]
    except ValueError:
        target = ["-d", name]
    log(f"{site}: requesting a certificate")
    with tempfile.TemporaryDirectory(dir=f"{SITES}/{site}", prefix=".new-") as tmp:
        result = subprocess.run([
            "certbot", "certonly", "--non-interactive", "--agree-tos", "--register-unsafely-without-email",
            "--config-dir", f"{DATA}/certbot", "--work-dir", f"{DATA}/certbot/work",
            "--logs-dir", f"{DATA}/certbot/logs", "--max-log-backups", "5",
            "--webroot", "-w", WEBROOT, *target, "--csr", f"{SITES}/{site}/hub.csr",
            "--cert-path", f"{tmp}/leaf.pem", "--chain-path", f"{tmp}/chain.pem",
            "--fullchain-path", f"{tmp}/fullchain.pem", *EXTRA,
        ], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=300)
        log(result.stdout.strip())
        if result.returncode == 0:
            with open(f"{tmp}/fullchain.pem", "rb") as file:
                if matching(site, file.read()):
                    os.replace(f"{tmp}/fullchain.pem", f"{SITES}/{site}/fullchain.pem")
                    problems.pop(site, None)
                    retry_at.pop(site, None)
                    log(f"{site}: certificate saved")
                    return
        limited = re.search("ratelimited|too many", result.stdout, re.IGNORECASE)
    failed(site, "limited" if limited else "failed")


def failed(site, problem):
    problems[site] = problem
    retry_at[site] = time.time() + (6 * HOUR if problem == "limited" else HOUR / 4)
    log(f"{site}: no certificate ({problem})")


def renew():
    while True:
        for site in sorted(os.listdir(SITES)):
            try:
                if due(site):
                    issue(site)
            except Exception as error:  # one computer must not stop the others
                log(f"{site}: {error!r}")
                failed(site, "failed")
        wake.wait(60)
        wake.clear()


class Handler(http.server.BaseHTTPRequestHandler):
    timeout = 10

    def do_GET(self):
        match = PATH.fullmatch(self.path)
        body = None
        if match and match[1]:
            body = self.status(match[1])
        elif match:
            try:
                with open(f"{WEBROOT}/.well-known/acme-challenge/{match[2]}", "rb") as file:
                    body = file.read()
            except OSError:
                pass
        self.send_response(200 if body is not None else 404)
        self.send_header("Content-Type", "application/json" if match and match[1] else "text/plain")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body or b"")))
        self.end_headers()
        self.wfile.write(body or b"")

    def status(self, site):
        try:
            info = json.loads(read(site, "site.json"))
        except OSError:
            # Not installed yet. The ports it will get, so that TaroBird can
            # name them for the firewall before the line runs.
            used = {json.loads(read(other, "site.json"))["publicPort"] for other in os.listdir(SITES)}
            free = next((port for port in range(8443, 8451) if port not in used), None)
            return free and json.dumps({
                "v": 1, "publicPort": free, "tunnelPort": free - 1000,
                "chain": None, "problem": None, "installed": False,
            }).encode()
        chain, _ = current(site)
        if chain is None and site not in asked:
            asked.add(site)
            wake.set()
        return json.dumps({
            "v": 1, "publicPort": info["publicPort"], "tunnelPort": info["tunnelPort"],
            "chain": chain and chain.decode("ascii"), "problem": problems.get(site),
        }).encode()

    def version_string(self):
        return "tarobird-relay"

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    os.makedirs(SITES, exist_ok=True)
    os.makedirs(WEBROOT, exist_ok=True)
    for site in os.listdir(SITES):
        for left in os.listdir(f"{SITES}/{site}"):
            if left.startswith(".new-"):
                shutil.rmtree(f"{SITES}/{site}/{left}", ignore_errors=True)
    threading.Thread(target=renew, daemon=True).start()
    log("ready")
    http.server.ThreadingHTTPServer(("0.0.0.0", 8080), Handler).serve_forever()
PYTHON
}

# The last line starts everything, so that half a download does nothing.
main "$@"
