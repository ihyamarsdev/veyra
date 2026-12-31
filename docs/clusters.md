# Clusters

Environments run in your own Kubernetes clusters. Veyra does not create clusters, and does not change nodes, networks or IAM.

| | Through the agent (AWS EKS) | Direct |
|---|---|---|
| Direction | The agent calls out to Veyra | Veyra connects to the Kubernetes API |
| Blueprints, databases, jobs | Yes | No, single applications only |
| Building images from a Dockerfile | No, CI builds them | Yes |
| Where environments go | A pool of prepared namespaces | A new namespace for each |
| Routing | Gateway API | Ingress |

Use the agent unless you have a reason not to.

## EKS through the agent

![The page of a cluster](images/cluster.png)

### What must be there first

- **Gateway API** with a Gateway whose listener accepts routes from namespaces labelled `veyra.dev/preview-pool: "true"`.
- **Wildcard DNS and a certificate** for the preview domain, for example `*.preview.example.net`, pointing at that Gateway. Use a domain nothing else uses.
- **NetworkPolicy that is enforced** by the cluster's network plugin.
- **An `https://` address of Veyra** that the cluster can reach.
- **The agent's image** in your registry, and the chart `deploy/helm/veyra-agent`.
- For databases: a **StorageClass** with the reclaim policy `Delete`, and a copy of the `postgres` or `redis` image in ECR.

To copy the published amd64 agent, [verify the release](getting-started.md#installer) first. In that directory, check `AGENT_IMAGE` against the verified manifest before pulling it. Set `DEST` to your ECR repository and tag:

```sh
(
  set -eu
  curl -fsSL "https://github.com/ihyamarsdev/veyra/releases/download/v$VEYRA_VERSION/AGENT_IMAGE" -o AGENT_IMAGE
  awk '$2 == "AGENT_IMAGE" {print $1 "  AGENT_IMAGE"}' SHA256SUMS | shasum -a 256 -c -
  image=$(cat AGENT_IMAGE)
  docker pull "$image"
  docker tag "$image" "${DEST:?set DEST to your tagged ECR image}"
  docker push "$DEST"
)
```

Use the digest reported by the destination registry for `image.digest`.

For arm64 nodes, build it on an arm64 computer with `docker build --target agent .`.

### Steps

1. **ECR role.** Under **Clusters → Registries**, click **Add ECR role** and fill in its ARN. The role need not exist yet: Veyra shows the Terraform for it, External ID included. Apply that in your own repository, then click **Test**. Veyra's worker needs an AWS identity which the role trusts.
2. **Register.** Click **Add cluster → AWS**, and fill in the EKS name, region, role and preview domain. Keep the token that appears; it is shown once and lasts 24 hours.
3. **Install.** The **Installation** tab makes the files: a Kustomize folder for ArgoCD with the token in Doppler, or a Helm command. Replace everything still in capitals.
4. **Verify.** Click it once the status is Connected. Two namespaces must be free.
5. **Add the projects** that may use the cluster.

If the token has expired or the agent lost its identity, make another with **New token**.

### What verification checks

| Check | Makes sure that |
|---|---|
| Agent connection | Heartbeats arrive |
| Registry connection | The ECR role works |
| Agent permissions | The agent can only act within the pool |
| Image pull and start | Nodes can pull images, and Pods run under the `restricted` Pod Security level |
| Outgoing isolation | Previews cannot reach the Kubernetes API, cloud metadata or the staging services you list |
| Route, TLS | A preview's address arrives through the Gateway, with a certificate |
| Isolation between previews | Previews cannot reach each other |
| Incoming isolation | Pods outside the pool cannot reach a preview directly |
| Cleanup | The namespaces are empty again afterwards |

Changing the chart's values or version calls for a new verification. Veyra runs it by itself as soon as two namespaces are free. Until then, environments that have a place can still be deployed, and new ones wait.

### Important chart settings

| Value | Default | Notes |
|---|---|---|
| `veyra.url`, `veyra.clusterId` | required | Filled in by the Installation tab |
| `image.repository`, `image.digest` | required | The agent's image |
| `preview.domain` | required | Must be the one you registered |
| `gateway.name`, `gateway.namespace` | required | An existing Gateway |
| `pool.namespaces` | three names | One name is one environment |
| `pool.quota` | 1 CPU, 2 GiB requested; 3 CPU, 4 GiB limit | Quota of each namespace in the chart |
| `provisioner.maxQuota` | 4 CPU, 8 GiB requested; 8 CPU, 16 GiB limit | The highest quota that can be set from Veyra |
| `workloads.allowedImages` | none | `registry/repository` that may run, without a tag |
| `workloads.nodeSelector` | none | Set `kubernetes.io/arch` if nodes mix amd64 and arm64 |
| `workloads.placements` | none | Other nodes that blueprints may ask for, see [Placements](#placements) |
| `workloads.maxReplicas`, `maxCpu`, `maxMemory` | 2, 1, 1Gi | Limits per container |
| `databases.storageClasses` | none | Also for the volumes of containers. None means no databases and no volumes |
| `databases.runAsUser` | 999 | The user of PostgreSQL: 70 for Alpine images. Redis is always 999 |
| `network.egressCidrs` | none | Destinations previews may reach. Everything else is blocked, the internet included |
| `network.ingressPeers` | the Gateway's Pods | Who may reach previews. By default Pods labelled `gateway.networking.k8s.io/gateway-name: <gateway.name>` in the Gateway's namespace. Set it if your proxy's Pods lack that label, or if a load balancer outside the cluster connects to previews directly |
| `verification.stagingEndpoints` | none | `host:port` that previews must not reach |
| `verification.profile` | `standard` | `strict` accepts no warnings, see below |
| `verification.gatewayAddress` | none | Set it if Pods cannot use the Gateway's public address |
| `offlineCleanup` | `true` | The agent ends environments whose time is up even when Veyra is out of reach |

`deploy/helm/veyra-agent/values.yaml` has the full list, with explanations.

### Placements

A placement gives a group of nodes a name. A service in a blueprint chooses one with `placement: spot`, and cannot set labels or tolerations itself:

```yaml
workloads:
  placements:
    spot:
      nodeSelector: {karpenter.sh/capacity-type: spot}
      tolerations: [{key: spot, operator: Exists, effect: NoSchedule}]
```

- `nodeSelector` is added to `workloads.nodeSelector`, and wins where both name the same label.
- Every toleration needs a `key`. The admission policy lets the agent use exactly the listed ones and no others.
- After a change of the placements the cluster is verified again by itself, as after every change of the agent's settings.
- A database's volume often belongs to one availability zone. A placement without nodes there leaves the database waiting.

**The `strict` profile** is for clusters where staging or anything else of value is within reach. The cluster only takes deployments if every check passes without a warning. It needs HTTPS for Veyra and for previews, and at least one staging endpoint, which the agent must be able to reach itself: a service that is down would otherwise look isolated. `network.ingressPeers` must name Pods, so it does not fit a load balancer that connects from outside the cluster.

If the nodes' security group only opens ports from 1025 between nodes, applications must listen above 1024.

### Adding places

One namespace holds one environment. There are two ways to add some:

- **Through GitOps:** add names to `pool.namespaces`.
- **From Veyra:** with `provisioner.enabled: true`, open the cluster → **Namespaces for previews → Add namespace**. This needs the permission `cluster.namespaces.manage`, which Owners, Admins and Platform Engineers have.

#### CPU and memory quota

Every namespace limits the CPU and memory that all services in it use together. Its size is shown below its name.

For a namespace added from Veyra, click **Limits** to change it, also while an environment is in it. **Add namespace** offers the same fields. Whoever runs the cluster sets the upper bound in the chart:

```yaml
provisioner:
  maxQuota: {requests.cpu: "4", requests.memory: 8Gi, limits.cpu: "8", limits.memory: 16Gi}
```

- **Requested** is what nodes set aside. **Limit** is the most that may be used.
- Namespaces from the chart follow `pool.quota`, and are only changed there.
- If a quota is lowered below current use, what runs keeps running, but new Pods cannot start until there is room.
- `workloads.maxCpu` and `workloads.maxMemory` still limit each container.

Veyra adds up the `resources` of all containers and databases of an environment, then picks the **smallest free namespace that is large enough**. If one that fits is in use, the environment waits. If none is large enough, the deployment fails at once and says what is missing. Jobs are not counted, so leave room for heavy migrations.

This needs agent 0.3.2 or newer.

A program apart from the agent makes the namespaces. An admission policy limits it to the prefix `provisioner.prefix`, to `provisioner.maxNamespaces` namespaces (10 unless changed), and to those it made itself. Namespaces from the chart are only changed through the chart.

### Upgrading the agent

Upgrade Veyra first, then the agent. Older agents are still served. After an agent is upgraded, its cluster is verified again by itself.

### When the connection is lost

Veyra considers an agent disconnected after 90 seconds without news. Running environments are not affected; new deployments wait. The agent itself ends environments whose time is up in the meantime.

### Disconnecting a cluster

1. Remove the namespaces added from Veyra first. Afterwards they can only be removed by hand.
2. Click **Disconnect**. Its previews are deleted and the agent loses its access.
3. If previews are still being deleted, wait, then click **Finish disconnecting**.
4. Remove the Helm release or the GitOps folder.

The EKS cluster and everything Veyra did not make stay.

### Emergency credential revocation

If an agent credential may have been exposed, call `POST /api/v1/clusters/{id}/revoke` with cluster-admin permission and MFA. This immediately invalidates the credential, closes its active connection, and cancels unused pairing tokens; it does not drain or delete previews. Pair the agent again with **New token** after the incident is contained. Normal **Disconnect** remains the separate drain-and-remove workflow.

Agent credentials rotate automatically every 30 days. The cluster's health page shows when its credential was last rotated and its current age.

## Direct clusters

For a cluster whose API Veyra can reach, such as k3s:

```sh
kubectl apply -f deploy/kubernetes/cluster-access.yaml
kubectl -n veyra-access get secret veyra-access-token -o jsonpath='{.data.token}' | base64 -d
kubectl -n veyra-access get secret veyra-access-token -o jsonpath='{.data.ca\.crt}' | base64 -d
```

First make sure that your `kubectl` context points at the right cluster. Fill in the token and certificate under **Clusters → Add cluster**, with the API server's address and a preview domain whose wildcard DNS points at the ingress controller. For HTTPS, name a cert-manager ClusterIssuer.

Use a dedicated preview cluster with `ValidatingAdmissionPolicy` v1 enabled. Direct mode still needs cluster-wide Pod and node listings and Pod logs. Reserve `veyra-builds` for Veyra. Apply the complete manifest **before upgrading the worker**: it creates that namespace and limits build Jobs and credential cleanup to it. The worker no longer creates it.

Both `veyra-direct-*` policies and their `Deny` bindings must be active before you register the token. Check that a server-side dry run to create a ConfigMap named `app` outside the pool as `system:serviceaccount:veyra-access:veyra-access` is denied by `veyra-direct-writes`. If the cluster does not enforce admission, do not use direct mode. RBAC alone cannot restrict writes to dynamically created namespaces.

Applications in such a cluster are built and run by their own settings:

```json
{"type": "image", "image": "ghcr.io/acme/shop:{commit_sha}"}
{"type": "dockerfile", "dockerfile": "Dockerfile", "context": "", "image_repository": "ghcr.io/acme/shop"}
```

```json
{"port": 8080, "replicas": 1, "health_path": "/healthz", "run_as_user": 1000, "command": []}
```

Containers may not run as root. Set `run_as_user` if the image does not give its user as a number. Applications should listen on `PORT`.

## Choosing a preview domain

Do not use a domain that is a parent or sibling of Veyra's own address. Previews run code nobody has reviewed, and a separate domain keeps it away from Veyra's cookies.
