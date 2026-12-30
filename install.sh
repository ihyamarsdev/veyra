#!/bin/sh
# Installs Veyra.
#   curl -fsSL https://raw.githubusercontent.com/ihyamarsdev/veyra/main/install.sh | sh             the veyra command, for macOS and Linux
#   curl -fsSL https://raw.githubusercontent.com/ihyamarsdev/veyra/main/install.sh | sh -s -- web   the server with its dashboard, in Docker
# Run it again to upgrade. Settings, as environment variables of sh:
#   VEYRA_VERSION      such as 0.3.0; the newest release without it
#   VEYRA_BIN_DIR      where the command goes, ~/.local/bin without it
#   VEYRA_HOME         where the server keeps its settings, ~/.veyra without it
#   VEYRA_PORT         the server's port on this computer, 8080 without it
#   VEYRA_PUBLIC_URL   the address people open, http://localhost:<port> without it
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
  curl -fsSL -o "$work/$name" "$releases/v$version/$name" || fail "release $version has no $name"
  curl -fsSL -o "$work/SHA256SUMS" "$releases/v$version/SHA256SUMS" || fail "release $version has no checksums"
  want=$(awk -v n="$name" '$2 == n {print $1}' "$work/SHA256SUMS")
  if command -v sha256sum >/dev/null 2>&1; then got=$(sha256sum "$work/$name"); else got=$(shasum -a 256 "$work/$name"); fi
  if [ -z "$want" ] || [ "${got%% *}" != "$want" ]; then fail "the download does not match its checksum, nothing was installed"; fi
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
  keep VEYRA_VERSION "$version"
  # The shell's own values would win over those in .env.
  unset VEYRA_PORT VEYRA_VERSION POSTGRES_PASSWORD
  cat >compose.yaml <<'X'
# Made by install.sh, which writes it anew on every upgrade. Your settings go into .env.
name: veyra
x-veyra: &veyra
  image: ghcr.io/ihyamarsdev/veyra:${VEYRA_VERSION}
  platform: linux/amd64
  env_file: .env
  restart: unless-stopped
  depends_on: {postgres: {condition: service_healthy}}
services:
  postgres:
    image: postgres:17-alpine
    environment: {POSTGRES_PASSWORD: "${POSTGRES_PASSWORD}", POSTGRES_DB: veyra}
    volumes: [postgres:/var/lib/postgresql/data]
    restart: unless-stopped
    healthcheck: {test: [CMD, pg_isready, -h, 127.0.0.1, -U, postgres], interval: 2s, retries: 30}
  api:
    <<: *veyra
    command: [veyra-api]
    # Only from this computer. For others, put a proxy with HTTPS in front.
    ports: ["127.0.0.1:${VEYRA_PORT}:8080"]
  worker:
    <<: *veyra
    command: [veyra-worker]
  scheduler:
    <<: *veyra
    command: [veyra-scheduler]
volumes:
  postgres:
X
  echo "Starting Veyra $version from $home"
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
    *) fail "usage: install.sh [cli|web]" ;;
  esac
}
main "$@"
