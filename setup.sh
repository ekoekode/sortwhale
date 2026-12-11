#!/bin/sh
# Make the password, certificate and settings for docker compose. Run once.
#   ./setup.sh /path/to/folder [address-you-will-type] [port]
# The address defaults to localhost, which only this machine can reach.
set -eu
[ $# -ge 1 ] || { echo "Use: ./setup.sh <folder to index> [address] [port]"; exit 1; }
ARCHIVE=$(cd "$1" && pwd)
ADDRESS=${2:-localhost}
PORT=${3:-8765}
case $ADDRESS in *[!A-Za-z0-9.-]*) echo "The address is a host name or IPv4 address"; exit 1;; esac
case $PORT in *[!0-9]*) echo "The port is a number"; exit 1;; esac
cd "$(dirname "$0")"
[ ! -e .env ] || { echo ".env already exists: edit it, or remove it to start again"; exit 1; }

case $ADDRESS in
    localhost) BIND=127.0.0.1; SAN="DNS:localhost,IP:127.0.0.1";;
    *[!0-9.]*) BIND=0.0.0.0; SAN="DNS:$ADDRESS";;
    *) BIND=$ADDRESS; SAN="IP:$ADDRESS";;
esac

umask 077
mkdir -p state secrets
[ -f secrets/password ] || head -c 24 /dev/urandom | base64 | tr '+/' '-_' > secrets/password
if [ ! -f secrets/cert.pem ]; then
    cat > secrets/cert.cnf <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $ADDRESS
[ext]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature,keyEncipherment
extendedKeyUsage = serverAuth
subjectAltName = $SAN
EOF
    openssl req -x509 -newkey rsa:2048 -nodes -days 820 -config secrets/cert.cnf \
        -keyout secrets/key.pem -out secrets/cert.pem 2>/dev/null
fi
# single quotes: Compose takes the path as written, "$" and all
quoted=$(printf '%s' "$ARCHIVE" | sed "s/'/\\\\'/g")
printf "ARCHIVE='%s'\nADDRESS=%s\nPORT=%s\nBIND=%s\nPUID=%s\nPGID=%s\n" \
    "$quoted" "$ADDRESS" "$PORT" "$BIND" "$(id -u)" "$(id -g)" > .env

echo "Ready. Next:  docker compose up -d --build"
echo "Then open     https://$ADDRESS:$PORT"
echo "Password:     cat secrets/password"
[ "$(id -u)" != 0 ] || echo "Warning: run as an ordinary user, not root, so SortWhale does not run as root."
