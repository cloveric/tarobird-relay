#!/bin/sh
# First installation only. Refuse upgrades or overwriting a previous relay.
set -eu
umask 077
test "$#" = 2 || { echo 'usage: sudo sh deploy/install.sh /path/to/tarobird-relay /private/path/to/vps' >&2; exit 2; }
test "$(id -u)" = 0 || { echo 'Run with sudo after reviewing the binary and unit.' >&2; exit 1; }
test -d /run/systemd/system || { echo 'systemd required' >&2; exit 1; }
if ! systemctl --version | awk 'NR==1 && $1=="systemd" && $2+0>=251 {ok=1} END{exit !ok}'; then
  echo 'This unit requires systemd 251 or newer. Use Docker Compose on older systems.' >&2
  exit 1
fi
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
# A successful mkdir reserves this first install. Never remove an existing
# service, or files introduced by a different installer.
mkdir -m 0700 "$dest"
created_exe=no
created_unit=no
started=no
enabled=no
tmp=
rollback() {
  rc=$?
  trap - EXIT HUP INT TERM
  set +e
  if test "$started" = yes; then
    echo 'Startup failed. Check port conflicts and journalctl -u tarobird-relay.service -n 20 locally.' >&2
    systemctl stop tarobird-relay.service
    systemctl reset-failed tarobird-relay.service 2>/dev/null || :
  fi
  if test "$enabled" = yes; then systemctl disable tarobird-relay.service; fi
  if test "$created_unit" = yes; then
    rm -f -- "$service"
    systemctl daemon-reload
  fi
  if test "$created_exe" = yes; then rm -f -- "$exe"; fi
  if test -n "$tmp"; then rm -f -- "$tmp"; fi
  for name in $files; do rm -f -- "$dest/$name"; done
  rmdir "$dest"
  exit "$rc"
}
trap rollback EXIT
trap 'exit 1' HUP INT TERM
for name in $files; do install -m 0600 -- "$source_dir/$name" "$dest/$name"; done
"$binary" --config "$dest/relay.json" --check

# Publish each file only if the destination is still absent.
put() {
  tmp=$(mktemp "$3.tmp.XXXXXXXX")
  install -m "$1" -- "$2" "$tmp"
  ln -T -- "$tmp" "$3"
}
put 0755 "$binary" "$exe"
created_exe=yes
rm -f -- "$tmp"
tmp=
put 0644 "$unit" "$service"
created_unit=yes
rm -f -- "$tmp"
tmp=
if ! systemd-analyze verify "$service"; then
  echo 'Cannot load this unit. Check systemd credential support or use Docker Compose.' >&2
  exit 1
fi
systemctl daemon-reload
started=yes
systemctl start tarobird-relay.service
sleep 1
systemctl is-active --quiet tarobird-relay.service
"$exe" --health --config "$dest/relay.json"
enabled=yes
systemctl enable tarobird-relay.service
trap - EXIT HUP INT TERM
echo 'Service is responding. Connect the Host and check --status next.'
