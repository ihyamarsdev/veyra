#!/bin/sh
# Makes an offline, test-only signed release; the private key stays in RUNNER_TEMP.
set -eu

[ "$#" -eq 1 ] || { echo "usage: sign-local.sh RELEASE_DIRECTORY" >&2; exit 2; }
: "${RUNNER_TEMP:?RUNNER_TEMP must point to a temporary directory}"
release=$1
mkdir -p "$RUNNER_TEMP"
cosign generate-key-pair --output-key-prefix "$RUNNER_TEMP/cosign"
cosign signing-config create --no-default-fulcio --no-default-oidc --no-default-rekor --no-default-tsa --out "$RUNNER_TEMP/signing-config.json"
(
  cd "$release"
  : >SHA256SUMS
  for file in VERSION WEB_IMAGE AGENT_IMAGE install.sh veyra-*; do
    [ -f "$file" ] || continue
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$file" >>SHA256SUMS; else shasum -a 256 "$file" >>SHA256SUMS; fi
  done
  cosign sign-blob --key "$RUNNER_TEMP/cosign.key" --signing-config "$RUNNER_TEMP/signing-config.json" --bundle SHA256SUMS.bundle SHA256SUMS
)
