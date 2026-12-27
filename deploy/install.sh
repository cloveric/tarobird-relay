#!/bin/sh
# First installation only. Refuse upgrades or overwriting a previous relay.
set -eu
umask 077
test "$#" = 2 || { echo 'usage: sudo sh deploy/install.sh /path/to/tarobird-relay /private/path/to/vps' >&2; exit 2; }
test "$(id -u)" = 0 || { echo 'Run with sudo after reviewing the binary and unit.' >&2; exit 1; }
test -d /run/systemd/system || { echo 'systemd required' >&2; exit 1; }
unit=$(dirname "$0")/tarobird-relay.service
binary=$1
source_dir=$2
dest=/etc/tarobird-relay
exe=/usr/local/bin/tarobird-relay
service=/etc/systemd/system/tarobird-relay.service
for path in "$dest" "$exe" "$service"; do
  if test -e "$path" || test -L "$path"; then echo 'Existing installation found. See the upgrade instructions.' >&2; exit 1; fi
done
test -x "$binary" && test -r "$unit" || exit 1
if systemctl cat tarobird-relay.service >/dev/null 2>&1; then echo 'A service with this name already exists.' >&2; exit 1; fi
files='relay.json tunnel-ca.pem tunnel-server.pem tunnel-server.key'
for name in $files; do
  file=$source_dir/$name
  test ! -L "$file" && test -f "$file" && test -s "$file" || { echo "Missing or unsafe $name" >&2; exit 1; }
done
mkdir -m 0700 "$dest"
for name in $files; do install -m 0600 -- "$source_dir/$name" "$dest/$name"; done
install -m 0755 -- "$binary" "$exe"
install -m 0644 -- "$unit" "$service"
"$exe" --config "$dest/relay.json" --check
systemctl daemon-reload
systemctl enable --now tarobird-relay.service
sleep 1
systemctl is-active --quiet tarobird-relay.service
"$exe" --health --config "$dest/relay.json"
echo 'Service is responding. Connect the Host and check --status next.'
