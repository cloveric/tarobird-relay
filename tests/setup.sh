#!/bin/sh
# Needs a disposable Linux machine with Docker, sudo and free ports 80, 8443,
# 7443, 8444 and 7444. Used by .github/workflows/setup.yml.
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
address=$(ip -4 -o addr show docker0 | awk '{ sub("/.*", "", $4); print $4 }')
setup=$tmp/setup.sh
cp deploy/setup.sh "$setup"
check() { printf '\n### %s\n' "$1"; }
bad() { echo "FAILED: $1" >&2; sudo docker logs tarobird-relay-web 2>&1 | tail -60 >&2 || :; exit 1; }

check 'Pebble stands in for the public certificate authority and looks at port 80'
cat >"$tmp/pebble.json" <<JSON
{ "pebble": { "listenAddress": "0.0.0.0:14000", "managementListenAddress": "0.0.0.0:15000",
  "certificate": "test/certs/localhost/cert.pem", "privateKey": "test/certs/localhost/key.pem",
  "httpPort": 80, "tlsPort": 443, "ocspResponderURL": "", "externalAccountBindingRequired": false,
  "profiles": {
    "default": { "description": "ordinary", "validityPeriod": 7776000 },
    "shortlived": { "description": "short", "validityPeriod": 576000 } } } }
JSON
chmod 0755 "$tmp"; chmod 0644 "$tmp/pebble.json"
docker run -d --name pebble --network host -e PEBBLE_VA_NOSLEEP=1 -e PEBBLE_WFE_NONCEREJECT=0 \
  -v "$tmp/pebble.json:/pebble.json:ro" ghcr.io/letsencrypt/pebble:latest -config /pebble.json >/dev/null
TAROBIRD_CERTBOT_ARGS="--server https://$address:14000/dir --no-verify-ssl"
export TAROBIRD_CERTBOT_ARGS

# The same code as TaroBird makes: a small gzipped tar in base64.
code() {
  id=$1 dir=$tmp/$1
  sh deploy/prepare.sh "$address" "$dir" >/dev/null 2>&1
  mkdir "$dir/code"
  cp "$dir"/vps/* "$dir/host/hub.csr" "$dir/code/"
  echo "$id" >"$dir/code/id"
  echo "$address" >"$dir/code/name"
  tar -C "$dir/code" -cf - id name relay.json tunnel-ca.pem tunnel-server.pem tunnel-server.key hub.csr | gzip | base64 -w0
}
run() { sudo -E sh -s -- "$@" <"$setup"; }
status() { curl -fsS "http://$address/.well-known/tarobird/$1.json"; }
wait_for_chain() {
  for attempt in $(seq 60); do
    if status "$1" | jq -e '.chain' >/dev/null; then return; fi
    sleep 1
  done
  bad "no certificate for $1"
}
matches() {
  status "$1" | jq -r .chain | openssl x509 -noout -pubkey >"$tmp/leaf.pub"
  openssl pkey -in "$tmp/$1/host/hub.key" -pubout | cmp - "$tmp/leaf.pub" || bad "the certificate of $1 is for another key"
}
tunnel() {
  printf '' | timeout 5 openssl s_client -connect "$address:$2" -servername tarobot-tunnel.internal -verify_return_error \
    -verify_hostname tarobot-tunnel.internal -tls1_3 -alpn tarocub-relay-control-v4 -CAfile "$tmp/$1/host/tunnel-ca.pem" \
    -cert "$tmp/$1/host/tunnel-client.pem" -key "$tmp/$1/host/tunnel-client.key" 2>&1 | grep -q 'Verify return code: 0' ||
    bad "the tunnel port $2 of $1 does not answer"
}

check 'A damaged code changes nothing'
if run bm90IGEgY29kZQ==; then bad 'a damaged code was accepted'; fi
test ! -e /opt/tarobird-relay || bad 'a damaged code left files'

check 'First computer'
first=$(code aaaaaaaaaaaaaaaa)
run "$first"
status aaaaaaaaaaaaaaaa | jq -e '.v == 1 and .publicPort == 8443 and .tunnelPort == 7443' >/dev/null || bad 'wrong ports'
wait_for_chain aaaaaaaaaaaaaaaa
matches aaaaaaaaaaaaaaaa
status aaaaaaaaaaaaaaaa | jq -r .chain | openssl x509 -noout -text | grep -q "IP Address:$address" || bad 'the certificate does not name the address'
tunnel aaaaaaaaaaaaaaaa 7443

check 'The same line again keeps ports and certificate'
status aaaaaaaaaaaaaaaa | jq -r .chain >"$tmp/before"
run "$first" >/dev/null
sleep 2
status aaaaaaaaaaaaaaaa | jq -r .chain | cmp - "$tmp/before" || bad 'the certificate changed'
test "$(sudo docker ps -q --filter name=tarobird-relay- | wc -l)" = 2 || bad 'expected two containers'

check 'A second computer gets its own ports'
# Named before the line runs, for the firewall. Asking does not request anything.
status bbbbbbbbbbbbbbbb | jq -e '.publicPort == 8444 and .tunnelPort == 7444 and .installed == false and .chain == null' >/dev/null || bad 'the next ports are not named'
run "$(code bbbbbbbbbbbbbbbb)" | tail -3
status bbbbbbbbbbbbbbbb | jq -e '.publicPort == 8444 and .tunnelPort == 7444' >/dev/null || bad 'wrong ports for the second computer'
wait_for_chain bbbbbbbbbbbbbbbb
matches bbbbbbbbbbbbbbbb
tunnel bbbbbbbbbbbbbbbb 7444
status aaaaaaaaaaaaaaaa | jq -r .chain | cmp - "$tmp/before" || bad 'the first computer lost its certificate'

check 'New keys of the first computer replace the old ones on the same ports'
rm -rf "$tmp/aaaaaaaaaaaaaaaa"
run "$(code aaaaaaaaaaaaaaaa)" >/dev/null
status aaaaaaaaaaaaaaaa | jq -e '.publicPort == 8443' >/dev/null || bad 'the ports changed'
wait_for_chain aaaaaaaaaaaaaaaa
matches aaaaaaaaaaaaaaaa
tunnel aaaaaaaaaaaaaaaa 7443

check 'Nothing else is served, no private key lies in the web folder'
for path in / /.well-known/tarobird/ /.well-known/acme-challenge/../../sites/aaaaaaaaaaaaaaaa/hub.csr /serve.py; do
  test "$(curl -s --path-as-is -o /dev/null -w '%{http_code}' "http://$address$path")" = 404 || bad "$path is served"
done
if sudo grep -rl 'PRIVATE KEY' /opt/tarobird-relay | grep -v '/config/tunnel-server.key$' | grep -v '/web/data/certbot/accounts/'; then bad 'an unexpected private key'; fi
test "$(sudo docker inspect --format '{{.Config.User}} {{.HostConfig.ReadonlyRootfs}} {{.HostConfig.CapDrop}}' tarobird-relay-web)" = '65532:65532 true [ALL]' || bad 'the web container has too many rights'

check 'Port 80 in use is reported before anything changes'
sudo docker rm -f tarobird-relay-web >/dev/null
sudo python3 -m http.server 80 --bind 0.0.0.0 >/dev/null 2>&1 &
sleep 1
if run "$first" 2>"$tmp/busy"; then bad 'port 80 in use was ignored'; fi
grep -q 'port 80 is already used' "$tmp/busy" || bad 'wrong message for port 80'
# The same on a server without Docker: hidden here, for this one run only.
if sudo -E unshare -m sh -c 'mount --bind /dev/null "$(command -v docker)"; ! command -v docker >/dev/null || exit 0; exec sh -s -- "$1"' sh "$first" \
  <"$setup" >"$tmp/bare" 2>&1; then bad 'port 80 in use was ignored without Docker'; fi
grep -q 'port 80 is already used' "$tmp/bare" || { cat "$tmp/bare" >&2; bad 'wrong message for port 80 without Docker'; }
if grep -q 'Installing Docker' "$tmp/bare"; then bad 'Docker was installed although port 80 is in use'; fi
echo
echo 'All checks passed.'
