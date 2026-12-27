#!/bin/sh
# On the VPS. The operator owns these directories and the Certbot account.
set -eu
umask 077
test "$#" = 3 || { echo 'usage: renew.sh DNS-or-IPv4 /absolute/chain-dir /absolute/webroot' >&2; exit 2; }
name=$1
dir=$2
webroot=$3
case "$name" in ''|[.-]*|*[!a-zA-Z0-9.-]*) exit 2 ;; esac
case "$dir" in /*) ;; *) exit 2 ;; esac
case "$webroot" in /*) ;; *) exit 2 ;; esac
test -f "$dir/hub.csr" && test -d "$webroot" || exit 1
exec 9>"$dir/renew.lock"
flock -n 9 || exit 0
if printf '%s\n' "$name" | grep -Eq '^[0-9.]+$'; then
  match=-verify_ip
  set -- --ip-address "$name" --preferred-profile shortlived
else
  match=-verify_hostname
  set -- -d "$name"
fi
# Rely on the local OS CA store, never accept a trust anchor from the download.
verify() {
  openssl x509 -in "$1" -noout -checkend 259200 >/dev/null &&
    openssl verify -purpose sslserver "$match" "$name" -untrusted "$1" "$1" >/dev/null &&
    openssl x509 -in "$1" -noout -pubkey >"$tmp/leaf.pub" &&
    cmp -s "$tmp/csr.pub" "$tmp/leaf.pub"
}
tmp=$(mktemp -d "$dir/.renew.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
openssl req -in "$dir/hub.csr" -verify -noout -pubkey >"$tmp/csr.pub"
if test -f "$dir/fullchain.pem" && verify "$dir/fullchain.pem" 2>/dev/null; then exit 0; fi
certbot certonly --non-interactive --webroot -w "$webroot" "$@" \
  --csr "$dir/hub.csr" --cert-path "$tmp/leaf.pem" \
  --chain-path "$tmp/chain.pem" --fullchain-path "$tmp/fullchain.pem"
verify "$tmp/fullchain.pem" || { echo 'Certificate verification failed. Existing chain unchanged.' >&2; exit 1; }
chmod 0644 "$tmp/fullchain.pem"
mv -f "$tmp/fullchain.pem" "$dir/fullchain.pem"
