#!/usr/bin/env bash
# Veyra on this computer to click around in, with an emulated EKS and ECR (see e2e-floci.sh).
#   scripts/demo.sh          builds everything from nothing, a few minutes; earlier demo data is lost
#   scripts/demo.sh restart  after a code change: new server, pages and agent, same data
#   scripts/demo.sh stop     removes it all
# Everything is kept in memory, so after the computer restarts it has to be made again.
set -euo pipefail
cd "$(dirname "$0")/.."
state=$PWD/target/demo; mkdir -p "$state"

halt() { [ ! -f "$state/pids" ] || while read -r p; do kill "$p" 2>/dev/null || true; done <"$state/pids"; rm -f "$state/pids"; }
up() { local log=$1; shift; setsid nohup "$@" >"$state/$log.log" 2>&1 </dev/null & echo $! >>"$state/pids"; }
serve() {
  set -a; . "$state/env"; set +a
  METRICS_ADDR=127.0.0.1:18091 up api target/debug/veyra-api
  local n=60; until curl -sf -o /dev/null http://127.0.0.1:18090/; do n=$((n - 1)); [ $n -gt 0 ] || { tail -5 "$state/api.log" >&2; exit 1; }; sleep .5; done
  METRICS_ADDR=127.0.0.1:18092 up worker target/debug/veyra-worker
  METRICS_ADDR=127.0.0.1:18093 up scheduler target/debug/veyra-scheduler
  up relay node scripts/demo.mjs relay
}
build() { cargo build -q --bins & local rust=$!; (cd frontend && { [ -d node_modules ] || npm ci --silent; } && npm run --silent build >/dev/null); wait $rust; }

# The server goes first, as in a real upgrade. Veyra checks a changed agent by itself.
renew_agent() {
  local ecr=123456789012.dkr.ecr.ap-southeast-3.localhost:4566 id digest
  id=$(docker build -q --target agent -t veyra-floci/agent .)
  [ "$id" != "$(cat "$state/agent" 2>/dev/null)" ] || return 0
  docker save veyra-floci/agent | docker exec -i veyra-floci docker load >/dev/null
  docker exec veyra-floci docker tag veyra-floci/agent $ecr/veyra-agent:e2e
  docker exec veyra-floci docker push -q $ecr/veyra-agent:e2e >/dev/null
  digest=$(AWS_ACCESS_KEY_ID=floci AWS_SECRET_ACCESS_KEY=floci aws ecr describe-images --repository-name veyra-agent --image-ids imageTag=e2e --query 'imageDetails[0].imageDigest' --output text)
  helm --kubeconfig "$E2E_KUBECONFIG" upgrade veyra-agent deploy/helm/veyra-agent -n veyra -f "$E2E_KUBECONFIG-values.json" --set provisioner.enabled=true --set "image.digest=$digest" --wait >/dev/null
  echo "$id" >"$state/agent"
}

case "${1:-start}" in
  start)
    build; halt; docker rm -f veyra-floci-web >/dev/null 2>&1 || true
    TMPDIR=$state KEEP=1 scripts/e2e-floci.sh "$PWD/scripts/demo.sh" inside
    echo "http://localhost:18090  demo@example.com  demo-password-local" ;;
  restart)
    [ -f "$state/pids" ] || { echo "no demo is running" >&2; exit 1; }
    build; halt; sleep 1; serve; renew_agent ;;
  stop)
    halt; docker rm -f -v veyra-floci-web veyra-floci veyra-floci-pg >/dev/null 2>&1 || true; rm -rf "$state" ;;
  inside) # called by e2e-floci.sh, once there is a cluster
    docker exec veyra-floci-pg psql -q -U postgres -c 'create database demo'
    (umask 077; { env | grep -E '^(AWS_|E2E_)[A-Z0-9_]*='; cat <<V
DATABASE_URL=${TEST_DATABASE_URL%/*}/demo
MASTER_KEY=$(openssl rand -base64 32)
PUBLIC_URL=http://localhost:18090
STATIC_DIR=$PWD/frontend/dist
LISTEN_ADDR=127.0.0.1:18090
REQUESTS_PER_MINUTE=6000
CLUSTER_ADMIN_MFA=false
V
    } | sed -E "s/=(.*)/='\1'/" >"$state/env")
    serve
    docker run -d --name veyra-floci-web --network host alpine/socat:1.8.0.3 tcp-listen:80,bind=127.0.0.2,fork,reuseaddr tcp:127.0.0.1:58082 >/dev/null
    SETUP_CODE=$(set -a; . "$state/env"; target/debug/veyra-api setup-code) node scripts/demo.mjs ;;
  *) echo "usage: scripts/demo.sh [restart|stop]" >&2; exit 2 ;;
esac
