# Triggers, CI and policy

## One environment per source

| Source | Identity | Created by |
|---|---|---|
| Pull request | its number | Webhook or workflow |
| Branch | its name | Webhook or workflow |
| Manual | the name you give | Dashboard or API |
| Scheduled | the branch | Cron |

A webhook and a workflow for the same source share an environment. A pull request takes over the environment its branch already has, keeping its address, and closing it cleans up.

Events that arrive late never put an older commit back. To return to an old commit, use Redeploy with that commit, or push it.

## Policy

Set on the organization, project or application as JSON. Each level can only tighten the one above.

```json
{
  "triggers": {
    "pull_request": {"enabled": false},
    "branch": {"enabled": true, "include": ["feature/**", "develop"], "exclude": ["main"]},
    "workflow": {"enabled": true},
    "manual": {"enabled": true},
    "scheduled": {"enabled": true, "cron": "0 2 * * *", "branch": "main"}
  },
  "lifecycle": {
    "default_ttl": "24h", "max_ttl": "168h",
    "cleanup_on_expiration": true, "cleanup_on_pr_close": true, "cleanup_on_branch_delete": true
  },
  "resources": {
    "defaults": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"cpu": "500m", "memory": "512Mi"}},
    "quota": {"requests.cpu": "4", "requests.memory": "8Gi", "limits.cpu": "8", "limits.memory": "16Gi", "pods": 20}
  }
}
```

Everything is optional; the values above are the defaults, except that **no branch is included until you list one** and schedules are off. Cron uses UTC. A TTL counts from now: each new deployment and each extension sets the time left, up to `max_ttl`.

## Blueprints

A blueprint describes a whole environment: containers, a database, jobs, their order and their variables. Add services under Blueprints with **Add service**, or select one in the picture and choose **Edit**. Every save goes into the draft; what still has to be fixed is listed above the picture. Then publish it. Every publication is a new version that never changes. Under Versions, **Use as draft** goes back to one. The Definition tab holds the same as JSON, with settings the forms leave out.

**Create environment** on a published blueprint makes one, on a cluster connected through an agent. Each has its own address, namespace, empty database, passwords and generated values. Image tags, variables, the address and the time can differ from the blueprint, and stay for later deployments. With **Deploy now** off, it takes no place in the cluster until its first deployment.

Images are named as in the cluster's ECR. A database uses the repository `postgres` with its version as the tag, such as `postgres:17`, so mirror the official image there and add the repository under Clusters → Registries.

Variables can take secrets from two places with `secret_ref`:

- `application`: variables kept encrypted in Veyra. They can belong to the environment, the application, its project or the organization; the first of these that has the name wins.
- a Doppler config connected under the project's Secrets tab, with a read-only service token. Values are read for each deployment and not stored.

`connection_url` has no options. For a driver that insists on TLS, write `${{ services.db.connection_url }}?sslmode=disable`.

Every deployment runs the `before_deploy` jobs again, so a migration must cope with being run twice. **Retry**, after a deployment that failed or was cancelled, leaves out jobs that had succeeded, unless their image or definition changed. A changed secret does not count as a change; use **Redeploy** then. **Run** next to a job runs just that one while the environment stays up.

`POST /api/v1/blueprints/{id}/validate` lists what is wrong with a definition. The types are in `crates/core/src/spec.rs` and in the OpenAPI description.

## Clusters on AWS

Clusters → Add cluster → AWS connects an EKS cluster your team already runs. Veyra does not create EKS clusters, and never changes nodes, networks or IAM.

1. **ECR role.** Under Clusters → Registries, add the ARN of a role that can read ECR. It may not exist yet: Veyra shows the Terraform with its External ID. Apply it, then choose Test. The worker needs an AWS identity of its own that the role trusts.
2. **Register.** Give the EKS name, region, role and a preview domain used by nothing else. Save the token; it is shown once.
3. **Install.** The cluster's Installation tab makes the files, either a Kustomize folder for ArgoCD with the token in Doppler, or Helm commands.
4. **Verify**, then add the projects that may run there.

For previews with a database, set `databases.storageClasses` in the chart to a class whose reclaim policy is Delete, and add your mirror of the official `postgres` image to `workloads.allowedImages`. The default user fits the Debian image; the Alpine one needs `databases.runAsUser: 70`.

If the cluster has both amd64 and arm64 nodes, as Karpenter often allows, set `workloads.nodeSelector` to the architecture your images are built for. If pods cannot use the gateway's public address, set `verification.gatewayAddress` to its Service, such as `http.kgateway-system.svc.cluster.local:443`.

Upgrade Veyra before the agent. Veyra then verifies the cluster again by itself, as soon as two places of the pool are free. Until then environments that have a place can still be deployed, and new ones wait. An agent of chart 0.1.0 keeps working for single applications. Changing the chart's values or version asks for a new verification.

**More places.** With `provisioner.enabled` in the chart, people with the permission `cluster.namespaces.manage` (Owner, Admin and Platform Engineer have it; Access gives it to others) add namespaces under Clusters → the cluster → Namespaces for previews, and remove the ones they added. A second program makes them, with the same quota and isolation as the installed ones. It may create namespaces, and admission policies hold it to `provisioner.prefix`, to `provisioner.maxNamespaces` and to what it made itself. Remove such namespaces before you disconnect a cluster; afterwards it is up to you to delete them.

The agent calls out to Veyra, so Veyra's address must be `https://` and reachable from the cluster. The agent image and chart have to be in your own registry first. If the nodes' security group only allows ports from 1025 up between nodes, applications must listen above 1024.

## Build and deploy

```json
{"type": "image", "image": "ghcr.io/acme/shop:{commit_sha}"}
{"type": "dockerfile", "dockerfile": "Dockerfile", "context": "", "image_repository": "ghcr.io/acme/shop"}
```

```json
{"port": 8080, "replicas": 1, "health_path": "/healthz", "run_as_user": 1000, "command": []}
```

Containers must not run as root. If the image does not declare a numeric user, set `run_as_user`. The application should listen on `PORT`.

**Cancel** gives up a deployment in progress. The environment shows Cancelled, and what ran before keeps running. A migration that has begun is left to finish, as half of one can ruin a database; you can choose to end that too.

An hour before its time is up, an environment gets a note in its history and a notice with a button to extend it, and the person who made it sees one on every page. Environments meant to live two hours or less are not announced.

If Veyra cannot be reached when an environment's time is up, the agent ends it alone after 90 seconds, jobs for `before_delete` included. Environments last deployed by an older agent end without those jobs.

## Notifications

Under Settings, Notifications, an organization can send messages to Slack or to a program of its own when an environment is ready, fails or has less than an hour left, and when a cluster stops answering for three minutes or is back. "Send test" says at once whether a message arrives. If one does not, the reason stands beside the entry; trouble on the other side is retried for a few minutes, a refusal is not.

A webhook gets a POST with JSON:

```json
{"event": "environment.failed", "at": "2026-01-31T08:00:00Z", "message": "image not found",
 "environment": {"id": "…", "name": "pr-12", "application": "Shop", "branch": "feature/pay", "commit": null,
                 "pull_request": 12, "preview_url": "https://…", "expires_at": "…", "url": "https://<veyra>/environments/…"}}
```

Events are `environment.ready`, `environment.failed`, `environment.expiring`, `cluster.disconnected` and `cluster.connected`, the last two with `cluster` instead of `environment`, and `test`. `X-Veyra-Signature-256` is `sha256=` and the HMAC-SHA256 of the body with the signing secret, as on GitHub. `X-Veyra-Delivery` stays the same when a message is sent again.

## Command line

`veyra` does from a terminal or a pipeline what the dashboard does. The server offers it for Linux at `/cli/veyra-linux-amd64`; elsewhere, build it with `cargo build --release -p veyra`.

```sh
export VEYRA_API_URL=https://veyra.example.com VEYRA_PROJECT=shop
veyra auth login                                    # opens a page to approve; lasts 30 days
veyra environment deploy --branch feature/pay --image web=v2 --wait
veyra environment deploy --name staging --redeploy --var LOG_LEVEL=debug --wait
veyra environment cancel --name staging             # gives up a deployment in progress
veyra environment retry --name staging --wait       # goes on where it failed
veyra job run migrate --name staging --wait         # one job on its own
veyra environment stop --name staging               # the data stays
veyra service logs web --name staging --follow
veyra environment delete --pr 101 --yes
```

`deploy` updates the environment of that pull request, branch or name, or makes it from the project's default blueprint. Images and variables given here stay for later deployments. `--alias KEY=services.db.host` refers to another service, `--secret-from-env KEY` passes a secret without showing it.

With `--output json`, stdout holds only the result. Exit codes: 1 unexpected, 2 wrong arguments, 3 not signed in, 4 not allowed or not found, 5 conflict or replaced by a newer deployment, 6 the deployment failed, 7 timed out, 8 no place in the cluster, 9 the server is unavailable.

## GitHub Actions

1. Publish `integrations/setup-veyra` as its own repository, for example `YOUR_ORG/setup-veyra`, tagged `v1`.
2. On the project page, choose "Trust a workflow" and name the repository, workflow file and branches.
3. Copy what you need from `integrations/workflows`: `preview.yml` for pull requests with the label `pentest`, `environment.yml` for environments started by hand, `branch-cleanup.yml` for deleted branches.

`integrations/github-action` and its reusable workflow keep working, and use the default blueprint too.

No token is stored: the job's OIDC identity is exchanged for a 30-minute session, renewed while a job waits. A run started by a push or pull request can only touch its own branch or pull request. Repeating a request within a job is one operation.

Pull requests are deployed by such a workflow. Letting webhooks do it as well is off for new organizations; turn on "Pull requests, by webhook" in the organization's rules to have both. Veyra writes no comment on a pull request that a workflow deployed, as the workflow does.

A project whose default blueprint is published uses it for every **new** environment of that application. Environments that exist stay as they were made.

When a run names a commit its identity does not prove, which is always the case for pull requests, the platform checks with GitHub that the commit is on the branch. For private repositories that needs the GitHub App.

Other CI systems can use an API credential from the project page with the endpoints under `/api/v1/ci/environments`. Send an `Idempotency-Key` header to make a retry safe.
