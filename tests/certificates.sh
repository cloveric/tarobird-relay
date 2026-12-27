#!/bin/sh
# No network or ACME account. Test against a throwaway issuer on Linux.
set -eu
umask 077
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir "$root/bin" "$root/web"
cat > "$root/bin/certbot" <<'MOCK'
#!/bin/sh
set -eu
while test "$#" -gt 0; do
  case "$1" in
    --csr) csr=$2;shift ;;
    --fullchain-path) cert=$2;shift ;;
    --ip-address|-d) test "$2" = "$endpoint";shift ;;
    --preferred-profile) test "$2" = shortlived;shift ;;
    --chain-path|--cert-path|-w) test -n "$2";shift ;;
    certonly|--non-interactive|--webroot) ;;
    *) exit 2 ;;
  esac
  shift
done
echo issued >>"$calls"
echo "extendedKeyUsage=serverAuth" >"$base/leaf.ext"
openssl x509 -req -days 7 -in "$csr" -copy_extensions copy -extfile "$base/leaf.ext" \
  -CA "$base/host/tunnel-ca.pem" -CAkey "$base/issuer/tunnel-ca.key" -CAcreateserial -out "$cert"
MOCK
chmod 700 "$root/bin/certbot"
export PATH="$root/bin:$PATH"
export base calls endpoint
# A missing prerequisite or a failed key generation must not block a retry.
cat >"$root/bin/openssl" <<'TOOL'
#!/bin/sh
test "$1" = version || exit 1
echo "$TOOL_VERSION"
TOOL
chmod 700 "$root/bin/openssl"
for TOOL_VERSION in "LibreSSL 3.3.6" "OpenSSL 3.0"; do
  export TOOL_VERSION
  if sh deploy/prepare.sh relay.test "$root/retry" 2>/dev/null; then exit 1; fi
  test ! -e "$root/retry"
done
rm "$root/bin/openssl"

for endpoint in relay.test 192.0.2.1; do
  base="$root/$endpoint"
  sh deploy/prepare.sh "$endpoint" "$base"
  test "$(find "$base/vps" -type f | wc -l)" -eq 4
  test ! -e "$base/vps/hub.key" && test ! -e "$base/vps/tunnel-ca.key"
  export SSL_CERT_FILE="$base/host/tunnel-ca.pem"
  calls="$base/calls"
  mkdir "$base/cert"
  cp "$base/host/hub.csr" "$base/cert"
  sh deploy/renew.sh "$endpoint" "$base/cert" "$root/web"
  sh deploy/renew.sh "$endpoint" "$base/cert" "$root/web"
  test "$(wc -l < "$calls")" -eq 1
  chain="$base/cert/fullchain.pem"
  sh deploy/accept-chain.sh "$endpoint" "$base/host" "$chain"
  sh deploy/accept-chain.sh "$endpoint" "$base/host" "$chain"
  if sh deploy/accept-chain.sh unrelated.test "$base/host" "$chain" >/dev/null 2>&1; then exit 1; fi
  mkdir "$base/other"
  cp "$base/host/tunnel-client.key" "$base/other/hub.key"
  if sh deploy/accept-chain.sh "$endpoint" "$base/other" "$chain" >/dev/null 2>&1; then exit 1; fi
  test ! -f "$base/other/fullchain.pem"
  cmp "$chain" "$base/host/fullchain.pem"
done
echo "DNS and IP certificate tests passed"
