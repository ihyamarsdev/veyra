# Veyra

A self-hosted platform that gives every branch and pull request its own running copy of an application on Kubernetes, and removes it when its time is up. Who may do what is decided by built-in, resource-scoped RBAC.

## How it works

```
GitHub webhook ─┐
GitHub Action  ─┤                                 ┌─ worker ──► Kubernetes (deploy, build, clean up)
Dashboard, API ─┼─► api ─► engine ─► PostgreSQL ──┤
Schedule       ─┘                    (state+jobs) └─ scheduler (expiry, cron, reconciliation)
```

Every trigger goes through one function, `Engine::deploy` in `crates/environment`. It changes the desired state and queues a job in one transaction. Workers make the cluster match, and the reconciler repairs what drifts. The database is the source of truth.

| Path | Contents |
|---|---|
| `apps/api`, `apps/worker`, `apps/scheduler` | The three processes |
| `crates/environment` | Engine, lifecycle, job handlers, reconciler |
| `crates/rbac`, `crates/auth` | Permissions; passwords, single sign-on and workflow identities |
| `crates/kubernetes`, `crates/github` | The only code that talks to each |
| `crates/core`, `crates/database`, `crates/job-queue` | Policy, blueprint definitions, naming, encryption; schema types; queue |
| `frontend` | Dashboard. Colors, logo, icons and illustrations come from the asset kit in `src/assets/veyra` |
| `apps/cli` | `veyra`, the command line |
| `integrations` | GitHub Actions and workflows |
| `deploy` | Helm chart, cluster access manifest, development setup |

## Run it locally

Needs Rust, Node, Docker, and a cluster if you want to deploy something.

```sh
docker compose -f deploy/dev/compose.yaml up -d
(cd frontend && npm ci && npm run build)
cargo build
set -a; . deploy/dev/env; set +a
target/debug/eph-api & target/debug/eph-worker & target/debug/eph-scheduler &
```

Open http://localhost:8090 and create the first account with the link in the API's log. The API description is at `/api/v1/openapi.json`.

To look around without setting anything up, `scripts/demo.sh` makes a filled organization with an emulated EKS cluster and running previews at http://localhost:18090. It takes a few minutes, needs the tools `scripts/e2e-floci.sh` needs, and has to run again after the computer restarts. `scripts/demo.sh restart` picks up code changes, and `scripts/demo.sh stop` removes it.

## Test it

```sh
scripts/e2e.sh                                  # everything, on a disposable PostgreSQL and k3d cluster
scripts/e2e-floci.sh                            # the AWS path, on an emulated EKS, ECR and IAM; about 7 minutes
node --test integrations/github-action/         # the GitHub Action
(cd frontend && npm test)                       # how the blueprint forms change a blueprint
```

`scripts/e2e.sh` uses its own kubeconfig and never touches your current context. `scripts/e2e-floci.sh` also needs Terraform and the AWS CLI, ignores your AWS profile, and runs [Floci](https://floci.io/aws/) with a Docker daemon of its own in a privileged container. It proves IAM, image pulls and isolation, but not a real VPC, load balancer, DNS or certificate. Without a cluster, set `TEST_DATABASE_URL` to a PostgreSQL server and run `cargo test --workspace`.

## More

- [Installing and configuring](docs/configuration.md)
- [Triggers, CI and policy](docs/usage.md)
- [Security model and known limits](docs/security.md)
