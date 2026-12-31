#!/bin/sh
# Installs Veyra.

# Run it again to upgrade. Settings, as environment variables of sh:
#   VEYRA_VERSION      such as 0.3.0; the newest release without it
#   VEYRA_BIN_DIR      where the command goes, ~/.local/bin without it
#   VEYRA_HOME         where the server keeps its settings, ~/.veyra without it
#   VEYRA_PORT         the server's port on this computer, 8080 without it
#   VEYRA_PUBLIC_URL   the address people open, http://localhost:<port> without it
#   VEYRA_COSIGN_PUBLIC_KEY  trusted key for a file:// release used in offline tests
set -eu

releases=${VEYRA_RELEASES:-https://github.com/ihyamarsdev/veyra/releases/download}

fail() { echo "error: $*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || fail "$1 is needed. $2"; }

version() {
  if [ -n "${VEYRA_VERSION:-}" ]; then echo "${VEYRA_VERSION#v}"; return; fi
  # Not releases/latest, which leaves out releases marked as early.
  found=$(curl -fsSL "https://api.github.com/repos/ihyamarsdev/veyra/releases?per_page=1" | sed -n 's/.*"tag_name": *"v\([^"]*\)".*/\1/p' | head -n 1)
  [ -n "$found" ] || fail "GitHub did not say which release is the newest. Set VEYRA_VERSION"
  echo "$found"
}

install_cli() {
  case "$(uname -s)" in
    Darwin) os=darwin ;;
    Linux) os=linux ;;
    *) fail "there is no veyra command for $(uname -s). On Windows, use WSL" ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) arch=amd64 ;;
    arm64 | aarch64) arch=arm64 ;;
    *) fail "there is no veyra command for $(uname -m)" ;;
  esac
  version=$(version); name=veyra-$os-$arch; dir=${VEYRA_BIN_DIR:-$HOME/.local/bin}
  work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
  echo "Downloading veyra $version for $os $arch"
  release="$releases/v$version"
  download_release "$release" "$work" "$version"
  curl -fsSL -o "$work/$name" "$release/$name" || fail "release $version has no $name"
  check_hash "$work" "$name" || fail "the download does not match its signed checksum"
  chmod +x "$work/$name"
  "$work/$name" --version >/dev/null || fail "this computer cannot run $name"
  mkdir -p "$dir"
  # Copied next to it first: replacing a command that is running must not fail halfway.
  cp "$work/$name" "$dir/.veyra.new"; mv -f "$dir/.veyra.new" "$dir/veyra"
  echo "Installed $dir/veyra"
  case ":$PATH:" in
    *":$dir:"*) ;;
    *) echo "Your PATH does not have $dir yet. Add this to ~/.zshrc or ~/.bashrc:"; echo "  export PATH=\"$dir:\$PATH\"" ;;
  esac
  echo "Next: veyra --api-url https://veyra.example.com auth login"
}

# Downloads and verifies the release metadata before using any release asset.
download_release() {
  release=$1; work=$2; expected_version=$3
  need cosign "Install cosign v3.1.5 first."
  for file in SHA256SUMS SHA256SUMS.bundle VERSION WEB_IMAGE install.sh; do
    curl -fsSL -o "$work/$file" "$release/$file" || fail "release $expected_version has no $file"
  done
  case "$releases" in
    file://*)
      [ -n "${VEYRA_COSIGN_PUBLIC_KEY:-}" ] || fail "file:// releases require VEYRA_COSIGN_PUBLIC_KEY"
      cosign verify-blob --key "$VEYRA_COSIGN_PUBLIC_KEY" --bundle "$work/SHA256SUMS.bundle" --insecure-ignore-tlog "$work/SHA256SUMS" >/dev/null || fail "release signature is not trusted"
      ;;
    *)
      [ -z "${VEYRA_COSIGN_PUBLIC_KEY:-}" ] || fail "VEYRA_COSIGN_PUBLIC_KEY is only allowed with file:// releases"
      cosign verify-blob --bundle "$work/SHA256SUMS.bundle" \
        --certificate-identity "https://github.com/ihyamarsdev/veyra/.github/workflows/release.yml@refs/tags/v$expected_version" \
        --certificate-oidc-issuer https://token.actions.githubusercontent.com "$work/SHA256SUMS" >/dev/null || fail "release signature is not trusted"
      ;;
  esac
  [ "$(cat "$work/VERSION")" = "$expected_version" ] || fail "signed release version does not match v$expected_version"
  for file in VERSION WEB_IMAGE install.sh; do
    check_hash "$work" "$file" || fail "$file is missing from or differs from the signed checksums"
  done
  image=$(cat "$work/WEB_IMAGE")
  case "$releases:$image" in
    file://*:ghcr.io/ihyamarsdev/veyra@sha256:*|file://*:127.0.0.1:5000/veyra@sha256:*) ;;
    *:ghcr.io/ihyamarsdev/veyra@sha256:*) ;;
    *) fail "signed WEB_IMAGE has an untrusted registry or is not immutable" ;;
  esac
  digest=${image##*@}
  case "$digest" in sha256:*) ;; *) fail "signed WEB_IMAGE has an invalid digest" ;; esac
  hash=${digest#sha256:}
  case "$hash" in *[!0-9a-f]*|'') fail "signed WEB_IMAGE has an invalid digest" ;; esac
  [ "${#hash}" -eq 64 ] || fail "signed WEB_IMAGE has an invalid digest"
}

check_hash() {
  file=$2
  want=$(awk -v n="$file" '$2 == n {print $1; count++} END {if (count != 1) exit 1}' "$1/SHA256SUMS") || return 1
  if command -v sha256sum >/dev/null 2>&1; then got=$(sha256sum "$1/$file"); else got=$(shasum -a 256 "$1/$file"); fi
  [ "$want" = "${got%% *}" ]
}

verified_digest() {
  work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
  version=$(version); release="$releases/v$version"
  download_release "$release" "$work" "$version"
  printf '%s\n' "$digest"
}

# keep <name> <value>: sets it in .env, replacing what was there.
keep() {
  grep -v "^$1=" .env >.env.new || true
  printf '%s=%s\n' "$1" "$2" >>.env.new
  mv .env.new .env
}
setting() { sed -n "s/^$1=//p" .env; }

install_web() {
  need docker "See https://docs.docker.com/get-docker/"
  need openssl "It makes the keys."
  docker compose version >/dev/null 2>&1 || fail "docker compose is needed. See https://docs.docker.com/compose/install/"
  docker info >/dev/null 2>&1 || fail "Docker is not running, or you may not use it"
  if [ "$(uname -s)-$(uname -m)" = Linux-aarch64 ]; then echo "The image is for amd64. On this computer it needs QEMU, or an image you build yourself." >&2; fi
  version=$(version); home=${VEYRA_HOME:-$HOME/.veyra}
  work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
  release="$releases/v$version"
  download_release "$release" "$work" "$version"
  web_image=$(cat "$work/WEB_IMAGE")
  umask 077
  mkdir -p "$home"; cd "$home"
  if [ ! -f .env ]; then
    # Its password and the key to its secrets were in the .env that is gone.
    if docker volume inspect veyra_postgres >/dev/null 2>&1; then
      fail "there is a database of an earlier installation (Docker volume veyra_postgres), but no $home/.env that belongs to it. Put that file back, or set VEYRA_HOME to where it is"
    fi
    password=$(openssl rand -hex 24)
    # Written whole or not at all.
    cat >.env.new <<X
# Settings of Veyra: https://github.com/ihyamarsdev/veyra/blob/main/docs/configuration.md#settings
# Keep a copy of this file somewhere safe. Without MASTER_KEY, the secrets in the database are lost.
POSTGRES_PASSWORD=$password
DATABASE_URL=postgres://postgres:$password@postgres:5432/veyra
MASTER_KEY=$(openssl rand -base64 32)
X
    mv .env.new .env
    port=${VEYRA_PORT:-8080}
    keep VEYRA_PORT "$port"
    keep PUBLIC_URL "${VEYRA_PUBLIC_URL:-http://localhost:$port}"
  else
    if [ -n "${VEYRA_PORT:-}" ]; then
      # An address that was only made from the port moves along with it.
      if [ "$(setting PUBLIC_URL)" = "http://localhost:$(setting VEYRA_PORT)" ]; then keep PUBLIC_URL "http://localhost:$VEYRA_PORT"; fi
      keep VEYRA_PORT "$VEYRA_PORT"
    fi
    if [ -n "${VEYRA_PUBLIC_URL:-}" ]; then keep PUBLIC_URL "$VEYRA_PUBLIC_URL"; fi
  fi
  # Preserve the original login only for the one-shot migration. Never switch a
  # customized installation to a different database behind the operator's back.
  [ "$(setting DATABASE_URL)" = "postgres://postgres:$(setting POSTGRES_PASSWORD)@postgres:5432/veyra" ] ||
    fail "custom DATABASE_URL: migrate and provision runtime roles separately (docs/operations.md)"
  for component in API WORKER SCHEDULER; do
    key=${component}_DB_PASSWORD
    if [ -z "$(setting "$key")" ]; then
      password=$(openssl rand -hex 24)
      keep "$key" "$password"
    fi
    case "$(setting "$key")" in *[!a-f0-9]*|'') fail "$key must be hexadecimal" ;; esac
  done
  keep VEYRA_VERSION "$version"
  keep VEYRA_IMAGE "$web_image"
  # The shell's own values would win over those in .env.
  unset VEYRA_PORT VEYRA_VERSION VEYRA_IMAGE POSTGRES_PASSWORD
  cat >compose.yaml <<'X'
# Made by install.sh, which writes it anew on every upgrade. Your settings go into .env.
name: veyra
x-veyra: &veyra
  image: ${VEYRA_IMAGE}
  platform: linux/amd64
  environment: &common
    AUTO_MIGRATE: "false"
    RUST_LOG:
    OTEL_EXPORTER_OTLP_ENDPOINT:
  restart: unless-stopped
  depends_on: {postgres: {condition: service_healthy}}
x-connected: &connected
  <<: *common
  MASTER_KEY: "${MASTER_KEY:?missing MASTER_KEY}"
  MASTER_KEY_PREVIOUS:
  PUBLIC_URL:
  GITHUB_APP_ID:
  GITHUB_APP_SLUG:
  GITHUB_APP_PRIVATE_KEY:
  GITHUB_APP_CLIENT_ID:
  GITHUB_URL:
  GITHUB_API_URL:
  PRIVATE_WEBHOOKS:
  DOPPLER_API_URL:
  DOPPLER_PREVIEW_CONFIGS:
services:
  migrate:
    profiles: [maintenance]
    image: ${VEYRA_IMAGE}
    platform: linux/amd64
    command: [veyra-api, migrate, --grant]
    environment: {DATABASE_URL: "${DATABASE_URL:?missing DATABASE_URL}"}
  postgres:
    image: postgres:17-alpine
    environment: {POSTGRES_PASSWORD: "${POSTGRES_PASSWORD}", POSTGRES_DB: veyra}
    volumes: [postgres:/var/lib/postgresql/data]
    restart: unless-stopped
    healthcheck: {test: [CMD, pg_isready, -h, 127.0.0.1, -U, postgres], interval: 2s, retries: 30}
  api:
    <<: *veyra
    command: [veyra-api]
    environment:
      <<: *connected
      DATABASE_URL: "postgres://veyra_api:${API_DB_PASSWORD:?missing API_DB_PASSWORD}@postgres:5432/veyra"
      OIDC_ISSUER:
      OIDC_CLIENT_ID:
      OIDC_CLIENT_SECRET:
      PASSWORD_LOGIN:
      CLUSTER_ADMIN_MFA:
      CI_OIDC_AUDIENCE:
      GITHUB_APP_CLIENT_SECRET:
      GITHUB_WEBHOOK_SECRET:
      GITHUB_OIDC_ISSUER:
      TRUST_PROXY:
      REQUESTS_PER_MINUTE:
      LISTEN_ADDR:
      METRICS_ADDR:
      STATIC_DIR: "${STATIC_DIR:-/srv/frontend}"
    # Only from this computer. For others, put a proxy with HTTPS in front.
    ports: ["127.0.0.1:${VEYRA_PORT}:8080"]
  worker:
    <<: *veyra
    command: [veyra-worker]
    environment:
      <<: *connected
      DATABASE_URL: "postgres://veyra_worker:${WORKER_DB_PASSWORD:?missing WORKER_DB_PASSWORD}@postgres:5432/veyra"
      AUDIT_EXPORT_URL:
      AUDIT_EXPORT_SECRET:
      WORKER_CONCURRENCY:
      AWS_ACCESS_KEY_ID:
      AWS_SECRET_ACCESS_KEY:
      AWS_SESSION_TOKEN:
      AWS_REGION:
      AWS_DEFAULT_REGION:
  scheduler:
    <<: *veyra
    command: [veyra-scheduler]
    environment:
      <<: *common
      DATABASE_URL: "postgres://veyra_scheduler:${SCHEDULER_DB_PASSWORD:?missing SCHEDULER_DB_PASSWORD}@postgres:5432/veyra"
volumes:
  postgres:
X
  # Compose resolves bare keys from the calling shell before .env. Never import host credentials.
  unset DATABASE_URL MASTER_KEY MASTER_KEY_PREVIOUS RUST_LOG OTEL_EXPORTER_OTLP_ENDPOINT PUBLIC_URL \
    GITHUB_APP_ID GITHUB_APP_SLUG GITHUB_APP_PRIVATE_KEY GITHUB_APP_CLIENT_ID GITHUB_URL GITHUB_API_URL \
    PRIVATE_WEBHOOKS DOPPLER_API_URL OIDC_ISSUER OIDC_CLIENT_ID OIDC_CLIENT_SECRET PASSWORD_LOGIN \
    CLUSTER_ADMIN_MFA CI_OIDC_AUDIENCE GITHUB_APP_CLIENT_SECRET GITHUB_WEBHOOK_SECRET GITHUB_OIDC_ISSUER \
    TRUST_PROXY REQUESTS_PER_MINUTE LISTEN_ADDR METRICS_ADDR STATIC_DIR WORKER_CONCURRENCY \
    AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN AWS_REGION AWS_DEFAULT_REGION \
    DOPPLER_PREVIEW_CONFIGS AUDIT_EXPORT_URL AUDIT_EXPORT_SECRET API_DB_PASSWORD WORKER_DB_PASSWORD SCHEDULER_DB_PASSWORD
  echo "Starting Veyra $version from $home"
  docker compose up -d --wait postgres
  # Hex passwords go over stdin, never in process arguments.
  docker compose exec -T postgres psql -Xq -v ON_ERROR_STOP=1 -U postgres -d veyra <<SQL
BEGIN;
SELECT format('CREATE ROLE %I LOGIN', role_name)
FROM (VALUES ('veyra_api'), ('veyra_worker'), ('veyra_scheduler')) AS users(role_name)
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = role_name)
\\gexec
ALTER ROLE veyra_api PASSWORD '$(setting API_DB_PASSWORD)';
ALTER ROLE veyra_worker PASSWORD '$(setting WORKER_DB_PASSWORD)';
ALTER ROLE veyra_scheduler PASSWORD '$(setting SCHEDULER_DB_PASSWORD)';
COMMIT;
SQL
  docker compose run --rm -T --no-deps migrate
  docker compose up -d --quiet-pull || fail "Docker could not start it. If the port is taken, choose another: VEYRA_PORT=8090"
  here=http://127.0.0.1:$(setting VEYRA_PORT); url=$(setting PUBLIC_URL)
  tries=90
  until curl -fsS -o /dev/null "$here/readyz" 2>/dev/null; do
    tries=$((tries - 1))
    [ "$tries" -gt 0 ] || fail "it does not answer. See what it says: docker compose -f $home/compose.yaml logs api"
    sleep 1
  done
  echo "Veyra runs at $url"
  if curl -fsS "$here/api/v1/auth/methods" | grep -q '"setup": *true'; then
    echo "Create the first account with this link. Whoever has it can take over, so do not share it:"
    echo "  $url/#setup=$(docker compose exec -T api veyra-api setup-code </dev/null)"
  fi
  echo "Keep a copy of $home/.env somewhere safe: it holds the key to every stored secret."
  echo "Stop it with: docker compose -f $home/compose.yaml down"
}

# In a function call at the end, so that a download cut short runs nothing.
main() {
  need curl "Install it first."
  case "${1:-cli}" in
    cli) install_cli ;;
    web) install_web ;;
    digest) verified_digest ;;
    *) fail "usage: install.sh [cli|web|digest]" ;;
  esac
}
main "$@"
