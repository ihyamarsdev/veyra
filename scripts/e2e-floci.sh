#!/usr/bin/env bash
# Runs the agent test against Floci, an AWS emulator: real STS and IAM decisions, the ECR role from
# deploy/terraform, images in its ECR and an EKS cluster (k3s) that pulls them.
# Floci needs a Docker daemon. It gets one of its own in a privileged container, not yours.
# Never uses your AWS profile or kubectl context. KEEP=1 leaves it running to look around.
# With arguments, runs that command in the finished setup instead of the test.
set -euo pipefail
cd "$(dirname "$0")/.."
name=veyra-floci region=ap-southeast-3 eks=acme-staging-eks
ecr=123456789012.dkr.ecr.$region
floci=floci/floci@sha256:a1e100040c3930a17ac3cf475a26688bd9c11b87ddfed37a3064259312338687
work=$(mktemp -d); export E2E_KUBECONFIG="$work/kubeconfig" E2E_ROLE_MODULE="$work/ecr-role"

export AWS_CONFIG_FILE=/dev/null AWS_SHARED_CREDENTIALS_FILE=/dev/null AWS_EC2_METADATA_DISABLED=true
export AWS_ENDPOINT_URL=http://127.0.0.1:4566 AWS_REGION=$region AWS_PAGER=
unset AWS_PROFILE AWS_SESSION_TOKEN
admin() { AWS_ACCESS_KEY_ID=floci AWS_SECRET_ACCESS_KEY=floci "$@"; }
inner() { docker exec -i $name docker "$@"; }
k() { kubectl --kubeconfig "$E2E_KUBECONFIG" "$@"; }
# until_ok <seconds> <what> <command...>
until_ok() { local n=$1 what=$2; shift 2; until "$@" >/dev/null 2>&1; do n=$((n - 1)); [ $n -gt 0 ] || { echo "timed out: $what" >&2; return 1; }; sleep 1; done; }

cleanup() {
  [ -n "${KEEP:-}" ] && { echo "kept: container $name, $work"; return; }
  docker rm -f -v $name $name-pg >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

docker rm -f -v $name $name-pg >/dev/null 2>&1 || true
docker run -d --name $name --privileged -e DOCKER_TLS_CERTDIR= --add-host $ecr.localhost:127.0.0.1 \
  -p 127.0.0.1:4566:4566 -p 127.0.0.1:6500:6500 -p 127.0.0.1:57011:7001 -p 127.0.0.1:58082:8082 \
  docker:29-dind --insecure-registry $ecr.localhost:4566 >/dev/null
docker run -d --name $name-pg --tmpfs /var/lib/postgresql/data -e POSTGRES_PASSWORD=test \
  -p 127.0.0.1:55434:5432 postgres:17-alpine -c max_connections=400 -c fsync=off >/dev/null
until_ok 60 "inner Docker" inner info

# Your Docker caches the images; the inner one gets copies.
app=nginxinc/nginx-unprivileged:1.27-alpine
images=(rancher/k3s:v1.36.0-k3s1 registry:2 python:3.13-alpine alpine/socat:1.8.0.3 postgres:17-alpine redis:8-alpine $app)
docker build -q --target agent -t $name/agent . >/dev/null & build=$!
(docker pull -q $floci >/dev/null; docker tag $floci $name/floci) & pull=$!
for i in "${images[@]}"; do docker image inspect "$i" >/dev/null 2>&1 || docker pull -q "$i" >/dev/null; done
wait $build; wait $pull
docker save $name/agent $name/floci "${images[@]}" | inner load >/dev/null

inner network create aws >/dev/null
inner run -d --name floci --network aws -p 4566:4566 -v /var/run/docker.sock:/var/run/docker.sock \
  -e FLOCI_DOCKER_NETWORK=aws -e FLOCI_DOCKER_PUBLISHED_PORT_BIND_ADDRESS=0.0.0.0 -e FLOCI_DEFAULT_ACCOUNT_ID=123456789012 \
  -e FLOCI_SERVICES_IAM_ENFORCEMENT_ENABLED=true -e FLOCI_SERVICES_IAM_SEED_DEPLOYER_PRINCIPAL=true $name/floci >/dev/null
until_ok 60 Floci admin aws sts get-caller-identity

# What the platform team owns: the cluster, the repositories and the identity Veyra's worker runs as.
admin aws iam create-role --role-name eks --assume-role-policy-document \
  '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":{"Service":"eks.amazonaws.com"},"Action":"sts:AssumeRole"}]}' >/dev/null
admin aws eks create-cluster --name $eks --role-arn arn:aws:iam::123456789012:role/eks --resources-vpc-config '{}' >/dev/null
for r in veyra-agent storefront postgres redis; do admin aws ecr create-repository --repository-name $r >/dev/null; done
inner tag $name/agent $ecr.localhost:4566/veyra-agent:e2e; inner tag $app $ecr.localhost:4566/storefront:v1
inner tag postgres:17-alpine $ecr.localhost:4566/postgres:17; inner push -q $ecr.localhost:4566/postgres:17 >/dev/null
inner tag redis:8-alpine $ecr.localhost:4566/redis:8; inner push -q $ecr.localhost:4566/redis:8 >/dev/null
inner push -q $ecr.localhost:4566/veyra-agent:e2e >/dev/null; inner push -q $ecr.localhost:4566/storefront:v1 >/dev/null
digest() { admin aws ecr describe-images --repository-name "$1" --image-ids imageTag="$2" --query 'imageDetails[0].imageDigest' --output text; }
E2E_AGENT_DIGEST=$(digest veyra-agent e2e) E2E_STOREFRONT_DIGEST=$(digest storefront v1) E2E_POSTGRES_DIGEST=$(digest postgres 17) E2E_REDIS_DIGEST=$(digest redis 8)
admin aws iam create-user --user-name veyra-worker >/dev/null
admin aws iam put-user-policy --user-name veyra-worker --policy-name assume --policy-document \
  '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"sts:AssumeRole","Resource":"arn:aws:iam::123456789012:role/veyra-ecr"}]}'
read -r AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY < <(admin aws iam create-access-key --user-name veyra-worker --query 'AccessKey.[AccessKeyId,SecretAccessKey]' --output text)
cp -r deploy/terraform/ecr-role "$E2E_ROLE_MODULE"; terraform -chdir="$E2E_ROLE_MODULE" init -input=false >/dev/null

admin aws eks wait cluster-active --name $eks
node=$(inner ps --filter name=floci-aws-eks- --format '{{.Names}}')
(umask 077; inner exec "$node" cat /etc/rancher/k3s/k3s.yaml | sed 's#127.0.0.1:[0-9]*#localhost:6500#' >"$E2E_KUBECONFIG")
until_ok 60 "Kubernetes API" k get --raw /readyz

# Floci starts k3s without Traefik, as EKS has none. Its packaged chart stands in for the team's gateway.
# The chart's default tag has a "v" that Rancher's image lacks; follow the chart when k3s changes.
inner exec -i "$node" sh -c 'cd /var/lib/rancher/k3s/server; for c in traefik-crd traefik; do
  f=$(cd static/charts; ls $c-[0-9]*.tgz)
  printf "apiVersion: helm.cattle.io/v1\nkind: HelmChart\nmetadata: {name: %s, namespace: kube-system}\nspec: {chart: \"https://%%{KUBERNETES_API}%%/static/charts/%s\", set: {image.tag: \"3.6.12\"}}\n---\n" $c "$f"
done >manifests/gateway.yaml'
# EKS has no default storage either; this stands in for the team's EBS driver.
k apply -f https://raw.githubusercontent.com/rancher/local-path-provisioner/v0.0.30/deploy/local-path-storage.yaml
k apply -f scripts/e2e-gateway.yaml
until_ok 180 "Traefik with the Gateway API" k get gatewayclass traefik
k apply -f - <<'Y'
apiVersion: gateway.networking.k8s.io/v1
kind: Gateway
metadata: {name: shared, namespace: gateway-system}
spec:
  gatewayClassName: traefik
  listeners:
    - {name: web, protocol: HTTP, port: 8000, allowedRoutes: {namespaces: {from: Selector, selector: {matchLabels: {veyra.dev/preview-pool: "true"}}}}}
Y
k -n staging rollout status deploy/api --timeout=120s
k -n kube-system rollout status deploy/traefik --timeout=120s

# From here into the inner network: to the gateway, and from the agent back to the API in the test.
address() { inner inspect -f '{{.NetworkSettings.Networks.aws.IPAddress}}' "$1"; }
inner run -d --network aws -p 8082:80 alpine/socat:1.8.0.3 tcp-listen:80,fork,reuseaddr tcp:"$(address "$node")":80 >/dev/null
docker cp -q scripts/e2e-relay.py $name:/relay.py
inner run -d --name relay --network aws -p 7001:7001 -v /relay.py:/relay.py:ro python:3.13-alpine python /relay.py >/dev/null

export AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY E2E_AGENT_DIGEST E2E_STOREFRONT_DIGEST E2E_POSTGRES_DIGEST E2E_REDIS_DIGEST E2E_ECR=$ecr.amazonaws.com
export TEST_DATABASE_URL=postgres://postgres:test@127.0.0.1:55434/postgres
export E2E_INGRESS=http://127.0.0.1:58082 E2E_RELAY=127.0.0.1:57011 E2E_VEYRA_URL=http://$(address relay):8080
if [ $# -gt 0 ]; then "$@"; else
  cargo test -p veyra-api --test platform -- --include-ignored --nocapture on_an_agent_cluster
fi
