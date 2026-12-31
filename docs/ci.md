# CI, CLI and API

Three automated ways to the same thing: GitHub Actions, the `veyra` command line and the REST API.

## GitHub Actions

A workflow stores no token. The OIDC identity of the GitHub job is exchanged for a session of 30 minutes, which renews itself while the job waits.

1. On a project's **CI access** tab, click **Trust a workflow**. Fill in the repository, workflow file and branch, and what it may do.
2. Copy a workflow from `integrations/workflows` to `.github/workflows/` in your repository, and replace every value in capitals.
3. Pin `ihyamarsdev/veyra/integrations/setup-veyra` to a commit SHA in place of `main`. This action fetches the CLI from your own Veyra server.

| File | What it does |
|---|---|
| `preview.yml` | Pull requests with the label `preview`: builds, deploys, comments the address, and cleans up when the request is closed or loses the label |
| `environment.yml` | Started by hand from the Actions tab: create, deploy, redeploy, start, stop, delete |
| `branch-cleanup.yml` | Deletes an environment when its branch is deleted |

The core of a workflow:

```yaml
permissions:
  contents: read
  id-token: write        # without this, GitHub gives no identity
steps:
  - uses: ihyamarsdev/veyra/integrations/setup-veyra@main
  - run: |
      veyra auth login --github-oidc
      veyra environment deploy --pr "$PR" --branch "$BRANCH" --commit "$SHA" --image "web=$SHA" --wait
```

Good to know:

- A run started by a push or pull request can only touch its own branch or pull request. Pull requests from forks and `pull_request_target` are refused.
- If the job's identity does not prove the commit, which is always so for pull requests, Veyra asks GitHub. For a private repository this needs the [GitHub App](configuration.md#github-app).
- Repeating the same request within a job counts as one operation.
- Veyra does not comment on pull requests that a workflow deploys, because the workflow already does.

## CLI

For macOS and Linux, on Intel, AMD and ARM, follow the [verified installer steps](getting-started.md#installer). The installer verifies the signed `SHA256SUMS` manifest before installing. The manifest is bound to the exact release tag by a Sigstore keyless signature from this repository's release workflow, and checksums the CLI assets and installer. Install [cosign v3.1.5](https://docs.sigstore.dev/cosign/system_config/installation/) first. `VEYRA_BIN_DIR` chooses the install folder and `VEYRA_VERSION` chooses a release; run the installer again to upgrade. On Windows, use WSL.

For the verified web image digest used by Helm, run:

```sh
digest=$(sh install.sh digest)
helm upgrade --install veyra deploy/helm/veyra --set image.digest="$digest"
```

The CLI and installer are also on the [releases page](https://github.com/ihyamarsdev/veyra/releases), from 0.3.0 on. A server offers the command for Linux that fits it, at `/cli/veyra-linux-amd64`.

### Checking a release locally

Every release first tries the CLI installer with a real local signing key and no Sigstore network calls. To reproduce it, install cosign v3.1.5, put the release assets (including `install.sh`, `VERSION`, and `WEB_IMAGE`) in a versioned directory, then run:

```sh
RUNNER_TEMP=$(mktemp -d)
export RUNNER_TEMP COSIGN_PASSWORD=
sh scripts/sign-local.sh "$PWD/releases/v0.0.0"
VEYRA_RELEASES="file://$PWD/releases" VEYRA_VERSION=0.0.0 \
  VEYRA_COSIGN_PUBLIC_KEY="$RUNNER_TEMP/cosign.pub" sh install.sh
```

This local key is only accepted for `file://` release sources. Remote installs always require the pinned GitHub Actions identity and Sigstore issuer; there is no unsigned or checksum-only fallback. The web image in `WEB_IMAGE` must be the exact registry digest, not a version tag. Releases also sign `AGENT_IMAGE` for operators; neither CLI nor web install depends on it. `scripts/sign-local.sh` keeps its test-only private key in `RUNNER_TEMP`.

### Image supply chain

The release workflow builds both images from the tagged commit, and Grype scans them **before** they are pushed. A high or critical finding that has a fix stops the release. Each published digest then gets a GitHub build-provenance attestation, a Cosign signature and an SPDX JSON SBOM. The SBOMs are release assets listed in the signed `SHA256SUMS`.

An image that is already published is never replaced. It is used again only if its attestation proves that this workflow built it: from the same commit for the platform, from any release for the agent, which has a version of its own. **Agent images up to 0.3.2 have no attestation**, so the next release needs a new agent version.

Verify image provenance (after authenticating to GHCR) with:

```sh
gh attestation verify oci://ghcr.io/OWNER/veyra@sha256:DIGEST -R OWNER/veyra
gh attestation verify oci://ghcr.io/OWNER/veyra-agent@sha256:DIGEST -R OWNER/veyra
```

Use the exact digest in the release's `WEB_IMAGE` or `AGENT_IMAGE`, not a tag.

### Signing in

```sh
export VEYRA_API_URL=https://veyra.example.com VEYRA_PROJECT=shop
veyra auth login          # opens a page to approve a code; lasts 30 days
veyra environment list
```

The command and Terraform both read `VEYRA_TOKEN`, but **an organization's token (`veyo_`) does not work for the command**, which then says `this operation needs a signed-in user`. Run `unset VEYRA_TOKEN` first, or use another terminal.

### Environments

```sh
veyra environment deploy --branch feature/pay --image web=v2 --wait
veyra environment deploy --name staging --redeploy --var LOG_LEVEL=debug --wait
veyra environment clone --name qa-checkout --blueprint shop --ttl 8h --deploy --wait
veyra environment status --pr 101
veyra environment wait --name staging --timeout 25m
veyra environment extend-ttl --name staging --ttl 24h
veyra environment stop --name staging          # keeps the data
veyra environment start --name staging --wait
veyra environment cancel --name staging        # cancels the running deployment
veyra environment retry --name staging --wait  # goes on from what failed
veyra environment delete --pr 101 --yes
```

Choose an environment with one of `--id`, `--name`, `--pr` or `--branch`. `deploy` updates the environment of that source, or makes it from the project's default blueprint.

### Services, jobs and blueprints

```sh
veyra service list --name staging
veyra service logs web --name staging --follow
veyra service update-image web=v3 --name staging --wait
veyra job run migrate --name staging --wait
veyra blueprint list
veyra blueprint validate shop --file blueprint.yaml
veyra blueprint publish shop --file blueprint.yaml --note "add a cache"
veyra cluster list
```

### Skills and the rest of the API

```sh
veyra skill list                              # what your organization gives AI agents
veyra skill show veyra-deploy
veyra api /environments/ID/events             # anything the API has
veyra api /environments/ID/deploy --data '{}' # POST with --data; -X for another method
```

`veyra api` takes what follows `/api/v1`. `--data` also takes `@FILE`, or `-` for standard input. More about skills is under [AI agents](agents.md#skills).

### Changing images and variables

| Option | Example | Notes |
|---|---|---|
| `--image` | `web=v2`, `web@sha256:…` | Can be repeated |
| `--var` | `LOG_LEVEL=debug`, `web:LOG_LEVEL=debug` | With a prefix, for that service only |
| `--alias` | `DB_HOST=services.db.host` | Points at another service |
| `--secret-from-env` | `API_TOKEN` | Reads the value from the environment variable and stores it as a secret |
| `--param` | `LOG_LEVEL=debug` | A value for one of the blueprint's [parameters](blueprints.md#parameters). Can be repeated |
| `--param-from-env` | `STRIPE_KEY` | Reads a parameter's value from the environment variable of that name, for secret ones |
| `--replicas` | `web=2` | Replicas of a container, within what the cluster allows |
| `--cpu` | `web=250m/1` | CPU request and limit of a service. One value is both |
| `--memory` | `web=256Mi/1Gi` | Memory request and limit of a service. One value is both |

These changes stay for later deployments.

### In scripts

With `--output json`, stdout holds only the result; progress goes to stderr.

| Exit code | Meaning |
|---|---|
| 0 | Success |
| 1 | Unexpected error |
| 2 | Wrong arguments |
| 3 | Not signed in |
| 4 | Not allowed or not found |
| 5 | Conflict, or replaced by a newer deployment |
| 6 | The deployment failed |
| 7 | Waiting took too long. The work goes on |
| 8 | No place in the cluster |
| 9 | The server does not answer |

| Variable | Stands for |
|---|---|
| `VEYRA_API_URL` | `--api-url` |
| `VEYRA_PROJECT` | `--project` |
| `VEYRA_APPLICATION` | `--application`; the default blueprint's application if empty |
| `VEYRA_ORGANIZATION` | `--organization`, only if several organizations have that project |
| `VEYRA_OUTPUT` | `--output` |
| `VEYRA_TOKEN` | A token to use as it is, without `auth login` |
| `VEYRA_SKILL` | The skill an AI agent follows, for [its activity](agents.md#activity-of-agents) |
| `VEYRA_AUDIENCE` | The OIDC audience, if the server's `CI_OIDC_AUDIENCE` was changed |

Signing in is remembered in `~/.config/veyra/config.json`, readable by its owner only.

## CI other than GitHub

On a project's **CI access** tab, click **Create token**. A token is shown once, lasts 365 days at most, and works for one project. Use it as `VEYRA_TOKEN` with the CLI, or as a Bearer token with the API.

## API

The base address is `https://<veyra>/api/v1`. Every endpoint, field and answer is in `/api/v1/openapi.json`, which is made from the code and so always fits the running server.

```sh
curl -sS https://veyra.example.com/api/v1/ci/environments/deploy \
  -H "Authorization: Bearer $VEYRA_TOKEN" -H 'Content-Type: application/json' \
  -H "Idempotency-Key: build-4711" \
  -d '{"project": "shop", "source": {"type": "manual", "name": "staging", "branch": "main"}, "images": {"web": {"tag": "v2"}}}'
```

`source.type` is `manual` (with a `name`), `branch` or `pull_request` (with a `pull_request_number`).

| Group | Contents |
|---|---|
| `/ci/environments/…` | For pipelines: `deploy`, `status`, `cleanup`, `extend`, `redeploy`, `stop`, `start`, `run-job`, `cancel` |
| `/environments`, `/deployments` | Environments, logs, events, deployment steps |
| `/projects`, `/applications`, `/blueprints` | What an organization holds |
| `/clusters`, `/registries` | Clusters, agents, namespaces, ECR roles |
| `/organizations`, `/teams`, `/roles`, `/role-assignments`, `/organization-tokens`, `/audit-logs` | People, permissions, tokens and records |
| `/policy-tokens`, `/skill-presets`, `/skills`, and `agent-activity` of an organization | [AI agents](agents.md) |
| `/auth`, `/me` | Signing in, sessions, 2FA, terminals, connected agents |

**Authentication.** A Bearer token from a terminal (`veyp_`), a workflow's session, a CI token, or an organization's token (`veyo_`), made under **Access → Tokens** for tools that manage projects, applications and blueprints, or a [policy token](agents.md#policy-tokens) (`veyg_`). Browsers use a cookie, and may only make changes from `PUBLIC_URL`.

**Errors** always look like `{"error": {"code": "…", "message": "…"}}`:

| HTTP | `code` | Meaning |
|---|---|---|
| 401 | `unauthorized` | Not signed in, or the session has ended |
| 403 | `forbidden` | Not enough permission |
| 404 | `not_found` | Does not exist, or you have no access to it at all |
| 409 | `conflict` | Does not fit the current state |
| 422 | `invalid` | A field is wrong |
| 429 | `rate_limited` | Too often. Wait as `Retry-After` says |
| 500 | `internal` | An error in the server. Mention `X-Request-Id` when you report it |

**Repeating safely.** Send an `Idempotency-Key` with a POST for environments, blueprints and the CI endpoints. A second request with the same key gets the first one's answer. Keys are remembered for a day.

## Terraform

The [Veyra provider](https://github.com/ihyamarsdev/terraform-provider-veyra) describes projects, applications, variables and blueprints with Terraform or OpenTofu. Environments stay with branches and pull requests.

1. Make a token under **Access → Tokens**. It needs Veyra 0.2.0 or newer.
2. Copy the three lines that appear into a terminal. They set `VEYRA_API_URL`, `VEYRA_ORGANIZATION_ID` and `VEYRA_TOKEN`. Veyra 0.2.0 only shows the token; there, `/api/v1/organizations` in your browser shows the ID.
3. Name the provider as `ihyamarsdev/veyra`. [Its page in the Terraform Registry](https://registry.terraform.io/providers/ihyamarsdev/veyra) lists what each resource takes.

Terraform keeps the values of variables in its state, secret or not. Set secrets that may not be there in Veyra, or read them from Doppler.
