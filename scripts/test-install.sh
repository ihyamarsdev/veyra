#!/usr/bin/env bash
# Installs, upgrades and restores a built platform image as a signed release, without publishing it.
# Usage: RUNNER_TEMP=<empty folder> test-install.sh IMAGE. Needs Docker and cosign, and port 5000.
set -euo pipefail
cd "$(dirname "$0")/.."
image=${1:?usage: test-install.sh IMAGE}
: "${RUNNER_TEMP:?RUNNER_TEMP must point to a temporary directory}"
# A folder and Compose project of its own: this ends with deleting the data.
export COSIGN_PASSWORD="" VEYRA_VERSION=0.0.0 VEYRA_PORT="${VEYRA_PORT:-8099}"
export VEYRA_HOME="$RUNNER_TEMP/veyra" COMPOSE_PROJECT_NAME=veyra-test-install
url=http://localhost:$VEYRA_PORT

registry=$(docker run -d -p 127.0.0.1:5000:5000 registry:2)
trap 'docker rm -fv "$registry" >/dev/null' EXIT
timeout 30 sh -c 'until curl -fsS -o /dev/null http://127.0.0.1:5000/v2/; do sleep 1; done'
docker tag "$image" 127.0.0.1:5000/veyra:test
docker push -q 127.0.0.1:5000/veyra:test

dir="$RUNNER_TEMP/releases/v$VEYRA_VERSION"
mkdir -p "$dir"
cp install.sh "$dir/"
echo "$VEYRA_VERSION" >"$dir/VERSION"
# The image may also have a digest from another registry.
docker image inspect 127.0.0.1:5000/veyra:test --format '{{range .RepoDigests}}{{println .}}{{end}}' | grep '^127.0.0.1:5000/' >"$dir/WEB_IMAGE"
sh scripts/sign-local.sh "$dir"
export VEYRA_RELEASES="file://$RUNNER_TEMP/releases" VEYRA_COSIGN_PUBLIC_KEY="$RUNNER_TEMP/cosign.pub"
test "127.0.0.1:5000/veyra@$(sh install.sh digest)" = "$(cat "$dir/WEB_IMAGE")"

echo "Installing"
sh install.sh web >"$RUNNER_TEMP/first"
grep -q "$url/#setup=" "$RUNNER_TEMP/first"
grep '^MASTER_KEY=' "$VEYRA_HOME/.env" >"$RUNNER_TEMP/key"
echo "Upgrading"
sh install.sh web >/dev/null
grep -qxFf "$RUNNER_TEMP/key" "$VEYRA_HOME/.env"
curl -fsS -o /dev/null "$url/cli/veyra-linux-amd64"

# A backup is worth what restoring it gives, the restricted logins included.
echo "Restoring a backup"
c() { docker compose -f "$VEYRA_HOME/compose.yaml" "$@"; }
sql() { c exec -T postgres psql -XqAt -v ON_ERROR_STOP=1 -U postgres "$@"; }
platform=$(sql -d veyra -c 'select id from platform')
c stop api worker scheduler
c exec -T postgres pg_dump -U postgres veyra >"$RUNNER_TEMP/veyra.sql"
sql -c 'drop database veyra' -c 'create database veyra'
sql -d veyra <"$RUNNER_TEMP/veyra.sql" >/dev/null
c run --rm -T --no-deps migrate
c up -d
timeout 60 sh -c "until curl -fsS -o /dev/null $url/ 2>/dev/null; do sleep 1; done"
test "$(sql -d veyra -c 'select id from platform')" = "$platform"
test "$(c ps -q --status running api worker scheduler | wc -l)" = 3

echo "Refusing a changed release"
echo x >>"$dir/SHA256SUMS"
if sh install.sh web; then echo "accepted an invalid signature" >&2; exit 1; fi
c down --volumes
echo "The image installs, upgrades and restores"
