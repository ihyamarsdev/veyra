# Architecture and development

## Overview

```mermaid
flowchart LR
  D[Dashboard and CLI] --> A[veyra-api]
  G[GitHub Actions and webhooks] --> A
  A --> P[(PostgreSQL<br>state and queue)]
  S[veyra-scheduler] --> P
  P --> W[veyra-worker]
  W -->|direct clusters| K[Kubernetes API]
  W -->|orders through the database| A
  E[veyra-agent in a cluster] -->|outgoing WebSocket| A
  E --> N[Preview namespaces]
  W --> R[ECR, GitHub, Doppler, Slack]
```

The principles:

- **PostgreSQL is the source of truth.** A change of state and the work that follows from it are saved in one transaction, so no work is lost or done without cause.
- **One door.** The dashboard, CLI, webhooks and schedules all go through `Engine::deploy` in `crates/environment`.
- **Any work can be repeated** from any point after a process died.
- **A reconciler** compares clusters with the database and settles the differences.

## What happens in a deployment

1. The API checks permissions and rules, saves the environment and deployment, and puts a `deploy` job in the queue.
2. A worker takes the job, leases a free namespace, looks up the digest of each image in ECR, and works out the variables.
3. The worker saves an `apply` order. The API sends it to the agent over the WebSocket the agent opened.
4. The agent checks the order against its own settings, writes it in its ledger, then goes through the stages while reporting each step.
5. Once verification passes, the status becomes `ready`. Separate jobs send the GitHub status and notifications, so they hold nothing up.

## What is where

| Path | Contents |
|---|---|
| `apps/api` | REST API, dashboard, agent connections, webhooks, MCP server (`mcp.rs`), policies and activity of AI agents (`guard.rs`) |
| `apps/worker`, `apps/scheduler` | Works through the queue; does what recurs |
| `apps/agent` | The agent, and `veyra-agent provision` which makes namespaces |
| `apps/cli` | `veyra` |
| `crates/environment` | Engine, statuses, jobs, reconciler, notifications, key replacement |
| `crates/core` | Blueprint spec, rules, naming, encryption. Depends on neither database nor Kubernetes |
| `crates/rbac`, `crates/auth` | Permissions; passwords, 2FA, SSO, workflow identities |
| `crates/database`, `crates/job-queue` | Table types; the queue in PostgreSQL |
| `crates/kubernetes`, `crates/github`, `crates/registry` | The only code that talks to each of them |
| `crates/agent-protocol` | Messages between Veyra and the agent, now at version 3 |
| `frontend` | Dashboard: React, TypeScript, Vite, Tailwind |
| `migrations` | SQL migrations, run by `veyra-api migrate`, or by the processes when they start |
| `integrations` | GitHub action and workflows, and the [skills](agents.md#skills) that are built into `veyra-api` |
| `deploy` | Helm charts, a GitOps example, Terraform for the ECR role, local development |
| `scripts` | The demo and end-to-end tests |

## Running the tests

| Command | Tests | Takes about |
|---|---|---|
| `cargo test --workspace` | API and engine against a real PostgreSQL. Set `TEST_DATABASE_URL` to a server where databases may be created | 1 minute once compiled |
| `cd frontend && npm test` | How the forms change a blueprint | seconds |
| `node --test "scripts/*.test.mjs"` | Reading the lists of libraries | seconds |
| `scripts/e2e.sh` | Everything, on a throwaway PostgreSQL and k3d | 20 minutes |
| `scripts/e2e-floci.sh` | The AWS path, on an emulated EKS, ECR and IAM | 7 minutes or more |

Tests that need a cluster are skipped unless run through the scripts. `scripts/e2e.sh` uses a kubeconfig of its own and does not touch your context. `ONLY=<test name>` runs one test, and `KEEP=1` keeps the cluster.

The emulated EKS proves IAM, pulling images and isolation. It does not prove a real VPC, load balancer, DNS or certificate.

CI runs the first three, clippy and both charts. The image and the `veyra` command for each system are only built for a release, which installs both before publishing, and upgrades and restores the image with `scripts/test-install.sh`. **After changing the `Dockerfile`, `install.sh`, `apps/cli` or what the build copies**, try them earlier with `gh workflow run CI --ref <branch>`.

Before a commit:

```sh
cargo clippy --workspace --all-targets -- -D warnings
(cd frontend && npm run build && npm test)
```

## Releasing

1. Raise the version in `Cargo.toml`, and `version` and `appVersion` in `deploy/helm/veyra/Chart.yaml`. If the agent or its chart changed, raise theirs in `deploy/helm/veyra-agent/Chart.yaml` and `apps/agent/Cargo.toml`.
2. Describe the release in `CHANGELOG.md` under a heading with the bare version.
3. Once CI has passed on `main`, tag that commit, for example `git tag v0.1.0 && git push origin v0.1.0`. The workflow publishes the images and the release. Images that are already published are never replaced.
4. The release workflow resolves the web and agent images to immutable registry digests, writes them with the exact version and CLI assets into `SHA256SUMS`, signs that manifest with Sigstore keyless signing, and publishes `SHA256SUMS.bundle` with the release. The signature identity is the release workflow at the pushed version tag, issued by GitHub Actions OIDC. No unsigned release is supported.
5. CLI and web installs verify the signature, exact version and their manifest checksums before installing/upgrading. Web installs store the signed immutable `VEYRA_IMAGE` in `.env` and use it for Compose, so later tags cannot change the image. To pin the same release in Helm, use `install.sh digest` for the verified `sha256:...` value of `image.digest`, with the chart's repository. `AGENT_IMAGE` is also a signed, immutable image reference for operators.
6. For offline CI, `scripts/sign-local.sh` creates a test-only key in `RUNNER_TEMP` and signs local release assets without contacting Sigstore. The installer accepts that key only when `VEYRA_RELEASES` is `file://`; remote sources always use the pinned keyless identity.

## Habits in this code

- **A new table or column:** add a file to `migrations`; never change one that exists. Give the processes that need it access in `deploy/postgresql/grants.sql`; the tests use the same restricted logins. Processes of the old version keep running for a moment during an upgrade.
- **A new encrypted column:** also list it in `crates/environment/src/keys.rs`, so that it takes part when `MASTER_KEY` is replaced. The test `the_master_key_is_replaced` fails if you forget.
- **A new permission:** add it to `crates/rbac`, and give it to existing roles in a migration.
- **A new endpoint:** a policy token only reaches it if `about` in `apps/api/src/guard.rs` can tell what its ids belong to. An MCP tool in `mcp.rs` calls the endpoint through the same router, so permissions are checked in one place.
- **A changed skill** in `integrations/skills` has to pass the same checks as a preset. A test sees to it.
- **A new agent message:** older agents must still be served. Raise the protocol version if a meaning changes.
- **Agents report their ledger** (`Report.held`) with every heartbeat, and `recall` in `apps/api/src/routes/agents.rs` compares it. The database must always know before the agent does: save a change before sending it, and release a namespace after the agent is done.
- **Events of environments** always go through `transition` or `event` in `status.rs`. Notifications hang on them.
- A `shortcut:` comment marks a deliberate shortcut, and says when to replace it.
