#!/usr/bin/env bash
# Runs every test that needs infrastructure, on a throwaway PostgreSQL and k3d cluster.
# Never uses or changes your current kubectl context, and never talks to AWS.
# KEEP=1 leaves everything running for a faster rerun. ONLY=<name> runs one test.
set -euo pipefail
cd "$(dirname "$0")/.."
name=veyra-e2e
ecr=123456789012.dkr.ecr.ap-southeast-3.amazonaws.com
work="${TMPDIR:-/tmp}/$name"; mkdir -p "$work"
export E2E_KUBECONFIG="$work/kubeconfig"
k() { kubectl --kubeconfig "$E2E_KUBECONFIG" "$@"; }

cleanup() {
  [ -n "${KEEP:-}" ] && return
  docker rm -f $name-pg $name-relay >/dev/null 2>&1 || true
  k3d cluster delete $name >/dev/null 2>&1 || true
  k3d registry delete k3d-$name-reg >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

docker start $name-pg >/dev/null 2>&1 ||
  docker run -d --name $name-pg --tmpfs /var/lib/postgresql/data -e POSTGRES_PASSWORD=test \
    -p 127.0.0.1:55433:5432 postgres:17-alpine -c max_connections=400 -c fsync=off >/dev/null
k3d registry list k3d-$name-reg >/dev/null 2>&1 || k3d registry create $name-reg --port 127.0.0.1:5000
# Nodes pull from the "ECR" host, and get the local registry.
printf 'mirrors:\n  "%s":\n    endpoint: ["http://k3d-%s-reg:5000"]\n' $ecr $name >"$work/registries.yaml"
k3d cluster list $name >/dev/null 2>&1 ||
  k3d cluster create $name --image rancher/k3s:v1.36.4-k3s1 --registry-use k3d-$name-reg:5000 \
    --registry-config "$work/registries.yaml" --port 127.0.0.1:58080:80@loadbalancer --api-port 127.0.0.1:56444 \
    --kubeconfig-update-default=false --kubeconfig-switch-context=false --wait
(umask 077; k3d kubeconfig get $name >"$E2E_KUBECONFIG")

docker build -q --target agent -t 127.0.0.1:5000/veyra-agent:e2e . >/dev/null & build=$!
(docker pull -q nginxinc/nginx-unprivileged:1.27-alpine >/dev/null; docker tag nginxinc/nginx-unprivileged:1.27-alpine 127.0.0.1:5000/storefront:v1) &
(docker image inspect postgres:17-alpine >/dev/null 2>&1 || docker pull -q postgres:17-alpine >/dev/null; docker tag postgres:17-alpine 127.0.0.1:5000/postgres:17) &
(docker image inspect redis:8-alpine >/dev/null 2>&1 || docker pull -q redis:8-alpine >/dev/null; docker tag redis:8-alpine 127.0.0.1:5000/redis:8) &
wait $build   # a plain wait hides a failed build, and an old agent would be tested
wait
for i in veyra-agent:e2e storefront:v1 postgres:17 redis:8; do docker push -q 127.0.0.1:5000/$i >/dev/null; done

docker rm -f $name-relay >/dev/null 2>&1 || true
docker run -d --name $name-relay --network k3d-$name -p 127.0.0.1:57001:7001 \
  -v "$PWD/scripts/e2e-relay.py:/relay.py:ro" python:3.13-alpine python /relay.py >/dev/null
relay=$(docker inspect -f "{{(index .NetworkSettings.Networks \"k3d-$name\").IPAddress}}" $name-relay)

k apply -f deploy/kubernetes/cluster-access.yaml -f scripts/e2e-gateway.yaml
direct_sa=system:serviceaccount:veyra-access:veyra-access
for permission in 'get secrets' 'create roles.rbac.authorization.k8s.io' 'create jobs.batch' 'delete secrets'; do
  # A connection error is not proof of a denial.
  [ "$(k auth can-i $permission -n staging --as="$direct_sa")" = no ] || exit 1
done
k auth can-i create jobs.batch -n veyra-builds --as="$direct_sa" >/dev/null
denied() {
  local why
  if why=$(k --as="$direct_sa" "$@" --dry-run=server 2>&1) || [[ $why != *"veyra-direct-"* ]]; then
    echo "expected Veyra admission denial: $why" >&2; exit 1
  fi
}
# The API server takes a few seconds to act on a new policy.
admitted() { k --as="$direct_sa" "$@" --dry-run=server >/dev/null 2>&1; }
for _ in $(seq 30); do
  admitted -n staging create secret generic app --from-literal=x=y || admitted create namespace veyra-rbac-probe || break
  sleep 1
done
denied -n staging create secret generic app --from-literal=x=y
denied -n staging create -f - <<'Y'
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: {name: allow-preview}
spec: {podSelector: {}}
Y
denied create namespace veyra-rbac-probe
until k get crd httproutes.gateway.networking.k8s.io gatewayclass/traefik >/dev/null 2>&1 || k get gatewayclass traefik >/dev/null 2>&1; do sleep 2; done
k apply -f - <<'Y'
apiVersion: gateway.networking.k8s.io/v1
kind: Gateway
metadata: {name: shared, namespace: gateway-system}
spec:
  gatewayClassName: traefik
  listeners:
    - {name: web, protocol: HTTP, port: 8000, allowedRoutes: {namespaces: {from: Selector, selector: {matchLabels: {veyra.dev/preview-pool: "true"}}}}}
Y
k -n staging rollout status deploy/api --timeout=90s
until docker exec $name-pg pg_isready -U postgres -q; do sleep 1; done
k delete namespace foreign --ignore-not-found

export TEST_DATABASE_URL=postgres://postgres:test@127.0.0.1:55433/postgres
export E2E_API_SERVER=https://127.0.0.1:56444 E2E_REGISTRY=k3d-$name-reg:5000 E2E_INGRESS=http://127.0.0.1:58080 E2E_ECR=$ecr
export E2E_RELAY=127.0.0.1:57001 E2E_VEYRA_URL=http://$relay:8080
if [ -n "${ONLY:-}" ]; then
  cargo test -p veyra-api --test platform -- --include-ignored --nocapture "$ONLY"
else
  cargo test --workspace -- --include-ignored
fi
