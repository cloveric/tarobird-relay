#!/bin/sh
# On the Host. Only run when the Hub can safely reload the updated chain.
set -eu
umask 077
if ! openssl version 2>/dev/null | awk '$1=="OpenSSL" && $2+0>=3 {ok=1} END{exit !ok}'; then
  echo 'OpenSSL 3 or newer required. Check PATH, including the PATH of any scheduled task.' >&2
  exit 1
fi
test "$#" = 3 || { echo 'usage: accept-chain.sh DNS-or-IPv4 /host/dir /downloaded/chain.pem' >&2; exit 2; }
name=$1
dir=$2
case "$dir" in /*) ;; *) exit 2 ;; esac
case "$name" in ''|[.-]*|*[!a-zA-Z0-9.-]*) exit 2 ;; esac
match=-verify_hostname
if printf '%s\n' "$name" | grep -Eq '^[0-9.]+$'; then match=-verify_ip; fi
tmp=$(mktemp -d "$dir/.check.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
cp -- "$3" "$tmp/chain.pem"
chmod 0600 "$tmp/chain.pem"
openssl verify -purpose sslserver "$match" "$name" -untrusted "$tmp/chain.pem" "$tmp/chain.pem"
openssl x509 -in "$tmp/chain.pem" -noout -checkend 86400
openssl x509 -in "$tmp/chain.pem" -noout -pubkey >"$tmp/cert.pub"
openssl pkey -in "$dir/hub.key" -pubout >"$tmp/local.pub"
cmp -s "$tmp/cert.pub" "$tmp/local.pub" || { echo 'Certificate does not match local key.' >&2; exit 1; }
if test -f "$dir/fullchain.pem"; then
  if cmp -s "$dir/fullchain.pem" "$tmp/chain.pem"; then echo 'Unchanged'; exit 0; fi
  end_date() { openssl x509 -in "$1" -noout -enddate -dateopt iso_8601; }
  old=$(end_date "$dir/fullchain.pem")
  new=$(end_date "$tmp/chain.pem")
  test "$new" \> "$old" || { echo 'Not a newer chain.' >&2; exit 1; }
  cp "$dir/fullchain.pem" "$tmp/previous.pem"
  mv -f "$tmp/previous.pem" "$dir/fullchain.previous.pem"
fi
mv -f "$tmp/chain.pem" "$dir/fullchain.pem"
echo 'Chain installed. Reload the Hub when idle, then verify HTTPS and Host identity.'
