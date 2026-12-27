#!/bin/sh
# Run on the trusted Host computer. Never send the whole output tree.
set -eu
umask 077
test "$#" = 2 || { echo 'usage: sh deploy/prepare.sh <DNS-name-or-IPv4> <new-private-directory>' >&2; exit 2; }
endpoint=$1
dest=$2
case "$endpoint" in
  ''|*[!a-zA-Z0-9.-]*) echo "expected a DNS name or IPv4 address" >&2; exit 2 ;;
esac
kind=DNS
if printf '%s\n' "$endpoint" | grep -Eq '^[0-9.]+$'; then
  kind=IP
  printf '%s\n' "$endpoint" | awk -F. 'NF!=4{exit 1}{for(i=1;i<=NF;i++)if($i!~/^(0|[1-9][0-9]?[0-9]?)$/||$i>255)exit 1}' || exit 2
else
  printf '%s\n' "$endpoint" | awk -F. 'length>253||NF<2{exit 1}{for(i=1;i<=NF;i++)if(!length($i)||length($i)>63||$i~/^-|-$/)exit 1}' || exit 2
fi
case "$dest" in /*) ;; *) dest="./$dest" ;; esac
mkdir -m 700 "$dest"
cd "$dest"
printf "%s\n" "*" > .gitignore
mkdir host issuer vps
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
  -subj '/CN=Private relay CA' -addext 'basicConstraints=critical,CA:TRUE' \
  -addext 'keyUsage=critical,keyCertSign,cRLSign' \
  -out host/tunnel-ca.pem -keyout issuer/tunnel-ca.key
cp host/tunnel-ca.pem vps/
issue() {
  name=$1 dir=$2 role=$3 cn=$4
  openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
    -subj "/CN=$cn" -keyout "$dir/$name.key" -out "issuer/$name.csr"
  {
    printf '%s\n' 'basicConstraints=critical,CA:FALSE' 'keyUsage=critical,digitalSignature' "extendedKeyUsage=$role"
    if test "$role" = serverAuth; then echo "subjectAltName=DNS:$cn"; fi
  } > "issuer/$name.ext"
  openssl x509 -req -in "issuer/$name.csr" -CA host/tunnel-ca.pem -CAkey issuer/tunnel-ca.key \
    -CAserial issuer/serial -CAcreateserial -days 365 -extfile "issuer/$name.ext" -out "$dir/$name.pem"
}
issue tunnel-server vps serverAuth tarobot-tunnel.internal
issue tunnel-client host clientAuth tarobird-host
openssl verify -purpose sslclient -CAfile vps/tunnel-ca.pem host/tunnel-client.pem
openssl verify -purpose sslserver -verify_hostname tarobot-tunnel.internal -CAfile host/tunnel-ca.pem vps/tunnel-server.pem
pin=$(openssl x509 -in host/tunnel-client.pem -noout -fingerprint -sha256)
pin=$(printf '%s' "$pin" | cut -d= -f2)
printf '%s\n' "$pin" | grep -Eq '^([a-fA-F0-9]{2}:){31}[a-fA-F0-9]{2}$'
# The public TLS key stays with the Hub. Only the CSR goes to the certificate issuer.
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj '/' \
  -addext "subjectAltName=$kind:$endpoint" -keyout host/hub.key -out host/hub.csr
cat >vps/relay.json <<JSON
{
  "serverName": "$endpoint",
  "publicPort": 8443,
  "tunnelPort": 7443,
  "healthPort": 19878,
  "maxConnections": 128,
  "clientFingerprint256": "$pin",
  "tls": {"ca":"tunnel-ca.pem","cert":"tunnel-server.pem","key":"tunnel-server.key"}
}
JSON
cat >host/merge-fields.json <<JSON
{
  "origins": ["https://$endpoint:8443"],
  "tlsListeners": [
    {"host":"127.0.0.1","port":9443,"tls":{"cert":"HOST_DIR/fullchain.pem","key":"HOST_DIR/hub.key"}}
  ],
  "relays": [
    {"id":"vps-primary","label":"My VPS","host":"$endpoint","port":7443,
     "servername":"tarobot-tunnel.internal","targetHost":"127.0.0.1","targetPort":9443,
     "tls":{"ca":"HOST_DIR/tunnel-ca.pem","cert":"HOST_DIR/tunnel-client.pem","key":"HOST_DIR/tunnel-client.key"}}
  ]
}
JSON
echo 'Ready. Transfer only vps/ over verified SSH. Keep issuer/ offline and host/ on this computer.'
echo 'Obtain a public TLS chain for host/hub.csr. Replace HOST_DIR and merge fields without overwriting your existing Hub.'
