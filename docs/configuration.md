# Installation and settings

## What you need

- Kubernetes to run Veyra itself, with an ingress controller and a TLS certificate
- PostgreSQL 15 or newer
- `git`, `kubectl` and Helm, and a copy of this repository at the release you want

## On one computer, with Docker

For trying Veyra, or for yourself, [verify the installer](getting-started.md#installer) and run `sh install.sh web`.

It starts PostgreSQL and Veyra with Docker Compose, makes the keys, and prints the link for the first account. Run it again to upgrade; settings and data stay.

| | |
|---|---|
| Settings | `~/.veyra/.env`. Add any of the [settings](#settings) below, then run the command again |
| Another port | `VEYRA_PORT=8090 sh install.sh web` |
| Another address | `VEYRA_PUBLIC_URL=https://veyra.example.com sh install.sh web`, behind a proxy with HTTPS |
| Stop | `docker compose -f ~/.veyra/compose.yaml down`. The data stays |
| Remove everything, **data included** | `docker compose -f ~/.veyra/compose.yaml down --volumes`, then delete `~/.veyra` |

**Keep a copy of `~/.veyra/.env`.** It holds `MASTER_KEY`, without which the stored secrets are lost.

Only this computer can reach it. The image is for amd64; Docker Desktop on a Mac with Apple silicon runs it through emulation, which is slower.

## Installing

1. Create a PostgreSQL database, and the three [logins](operations.md#database-logins) of Veyra's processes.
2. Create a Secret for each process, and one with the key. Keep `MASTER_KEY` outside the cluster too:
   ```sh
   for process in api worker scheduler; do
     read -rsp "Password of veyra_$process: " password; echo
     kubectl create secret generic "veyra-$process" \
       --from-literal=DATABASE_URL="postgres://veyra_$process:$password@HOST:5432/DATABASE"
   done
   kubectl create secret generic veyra --from-literal=MASTER_KEY="$(openssl rand -base64 32)"
   ```
3. From the trusted checkout of the release, get the signed image digest with Cosign 3:
   ```sh
   digest=$(VEYRA_VERSION="$(awk '/^appVersion:/ {gsub(/"/,"",$2); print $2}' deploy/helm/veyra/Chart.yaml)" sh install.sh digest)
   ```
   [Migrate the database](operations.md#migrating) with it, then install the chart:
   ```sh
   helm install veyra deploy/helm/veyra --set ingress.host=veyra.example.com --set-string image.digest="$digest"
   ```
   The published image is for amd64. For your own build, supply `image.repository` and its registry `image.digest` (`sha256:` and 64 lowercase hex digits). Tags alone are not accepted.
4. Take the link for the first account from the log, and open it:
   ```sh
   kubectl logs deploy/veyra-api | grep 'create the first account'
   ```
   The link carries a setup code, so that nobody who finds the address first can take over. `veyra-api setup-code` in the API's container prints the code again.
5. Create an organization. You become its Owner. Enable two-step sign-in under **Security**, then sign in again before managing clusters. With SSO, require MFA at your identity provider and check that the session reports it.

## Settings

Put non-confidential settings in `config` in the chart's values. The chart sets `PUBLIC_URL`, `TRUST_PROXY`, `CLUSTER_ADMIN_MFA` and `AUTO_MIGRATE`. Only the following Secret keys are passed to each component:

| Default Secret | Chart setting | Keys | Used by |
|---|---|---|---|
| `veyra` | `existingSecret` | `MASTER_KEY`, optionally `MASTER_KEY_PREVIOUS` | API and worker |
| `veyra-api` | `api.existingSecret` | `DATABASE_URL`, optionally `OIDC_CLIENT_SECRET`, `GITHUB_APP_CLIENT_SECRET`, `GITHUB_WEBHOOK_SECRET` | API only |
| `veyra-worker` | `worker.existingSecret` | `DATABASE_URL`, optionally `AUDIT_EXPORT_SECRET`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN` | Worker only |
| `veyra-scheduler` | `scheduler.existingSecret` | `DATABASE_URL` | Scheduler only |
| `veyra-github` | `githubSecret` | `GITHUB_APP_PRIVATE_KEY` | API and worker, when `GITHUB_APP_ID` is set |

To keep `MASTER_KEY` in a vault or KMS instead of a Secret, name a `SecretProviderClass` of the [Secrets Store CSI driver](https://secrets-store-csi-driver.sigs.k8s.io) in `keySecretProviderClass`. It must provide a file called `MASTER_KEY`. Give the identities of the ServiceAccounts `<release>-api` and `<release>-worker` access to it, with `api.serviceAccountAnnotations` and `worker.serviceAccountAnnotations` where your provider needs that.

**Before upgrading from the single Secret**, make the Secrets above and move non-secret settings such as `GITHUB_APP_ID` to `config`. After all Pods have rolled out, remove the redundant keys from the old Secret, above all the owner's `DATABASE_URL`. Restart affected Deployments after rotating values. The Docker installer keeps a single `.env` on disk but passes only selected keys to each service.

### Required

| Variable | Used by | Notes |
|---|---|---|
| `DATABASE_URL` | all | Confidential. A [login of its own](operations.md#database-logins) for each |
| `MASTER_KEY` | api, worker | Confidential. Encrypts every stored secret. **If it is lost, so are all those secrets.** [Operations](operations.md#replacing-master_key) says how to replace it |
| `PUBLIC_URL` | api, worker | The address people open. Changes from any other address are refused, and links in notifications use it |

### Signing in

| Variable | Used by | Notes |
|---|---|---|
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | api | Single sign-on. Set all or none |
| `PASSWORD_LOGIN` | api | `true` without SSO, `false` with it, unless set |
| `CLUSTER_ADMIN_MFA` | api | Defaults to `true` for privileged human permissions, including cluster administration. Helm requires it. `false` is for a local demo only |
| `CI_OIDC_AUDIENCE` | api | `PUBLIC_URL` unless set |

### GitHub

| Variable | Used by | Notes |
|---|---|---|
| `GITHUB_APP_ID`, `GITHUB_APP_SLUG`, `GITHUB_APP_PRIVATE_KEY`, `GITHUB_APP_CLIENT_ID` | api, worker | Set together with the API's client secret |
| `GITHUB_APP_CLIENT_SECRET` | api | Needed for GitHub App installation |
| `GITHUB_WEBHOOK_SECRET` | api | Without it, webhooks get a 404 |
| `GITHUB_URL`, `GITHUB_API_URL`, `GITHUB_OIDC_ISSUER` | all | For GitHub Enterprise Server |

### Others

| Variable | Used by | Notes |
|---|---|---|
| `MASTER_KEY_PREVIOUS` | api, worker | Confidential. Only while replacing `MASTER_KEY` |
| `MASTER_KEY_DIR` | api, worker | A folder with the files `MASTER_KEY` and `MASTER_KEY_PREVIOUS`, instead of the variables |
| `AUTO_MIGRATE` | all | `true` unless set. `false`: the process stops if the database was not [migrated](operations.md#migrating) |
| `AUDIT_EXPORT_URL`, `AUDIT_EXPORT_SECRET` | worker | Sends [Activity elsewhere](operations.md#sending-activity-elsewhere). The secret is confidential |
| `TRUST_PROXY` | api | `true` behind exactly one proxy that sets `X-Forwarded-For`. Without it, recorded IP addresses are the proxy's |
| `REQUESTS_PER_MINUTE` | api | Per address and per replica, 600 unless set |
| `PRIVATE_WEBHOOKS` | api, worker | `true`: notifications may go to internal addresses and plain HTTP. Anyone who can manage an organization can then reach services in your network |
| `DOPPLER_API_URL` | all | `https://api.doppler.com` unless set. Only change it to go through a proxy |
| `DOPPLER_PREVIEW_CONFIGS` | api, worker | `project/config` pairs that previews may read, separated by commas, such as `shop/preview`. Without it, no Doppler token is accepted |
| `WORKER_CONCURRENCY` | worker | 8 unless set |
| `LISTEN_ADDR` | api | `0.0.0.0:8080` unless set |
| `METRICS_ADDR` | api | `0.0.0.0:9090` unless set. Closed by the chart, see [giving Prometheus access](operations.md#giving-prometheus-access) |
| `STATIC_DIR` | api | Folder of the dashboard. Set in the image |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | all | Turns on traces over OTLP/HTTP |
| `RUST_LOG` | all | `info` unless set |

## An AWS identity for the worker

Needed with an EKS cluster, so that the worker can use the [ECR role](clusters.md#steps). No access key is stored. The chart makes a ServiceAccount `<release>-worker`, for example `veyra-worker`.

1. Create an IAM role for the worker. All it needs is `sts:AssumeRole` on the ECR roles registered in Veyra.
2. Connect that role to the worker's ServiceAccount:
   - **IRSA:** add an annotation in the chart's values, and allow that ServiceAccount in the role's trust policy:
     ```yaml
     worker:
       serviceAccountAnnotations:
         eks.amazonaws.com/role-arn: arn:aws:iam::ACCOUNT:role/veyra-worker
     ```
   - **EKS Pod Identity:** create an association for that ServiceAccount. It needs no annotation.
3. Click **Test** under **Clusters → Registries**. The result names the identity the worker uses; put it in `trusted_principal_arn` in the Terraform of the ECR role.

If Veyra runs outside AWS and needs static credentials, put them in `veyra-worker` only.

## Accounts and permissions

### Adding people

Under **Access → Add person**, fill in an email address. Veyra shows an invitation link that works once, for three days. Veyra sends no email, so pass the link on privately. New people see nothing until you give them a role with **Give access**.

A role can be given for a whole organization, a project, an application or one environment, and covers everything below it. A role given to a **team** covers all its members.

**Administration needs two-step sign-in**, whichever role or team it comes through: the organization's settings, people, teams, roles, clusters, registries, and deleting projects. Work on projects, applications, blueprints and environments does not. Someone without it can still sign in and turn it on under **Security**. A terminal counts as signed in with a second factor if the browser that approved it was; sign in again with `veyra auth login` for older ones. Tokens of pipelines and organizations are not affected.

### Built-in roles

| Can | Owner | Admin | Platform Engineer | Developer | QA Engineer | Viewer |
|---|:-:|:-:|:-:|:-:|:-:|:-:|
| See projects, blueprints, environments | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| Read logs | ✓ | ✓ | ✓ | ✓ | ✓ | |
| Create, deploy, delete environments | ✓ | ✓ | ✓ | ✓ | | |
| Change applications and blueprints | ✓ | ✓ | ✓ | ✓ | | |
| Delete blueprints, create projects | ✓ | ✓ | ✓ | | | |
| Manage clusters and namespaces | ✓ | ✓ | ✓ | | | |
| See Activity | ✓ | ✓ | ✓ | | | |
| Manage people, roles and organization settings | ✓ | ✓ | | | | |
| Delete the organization | ✓ | | | | | |

Under **Access → Roles** you can change these or make your own. Nobody can give a permission they do not have, and an organization always keeps at least one Owner.

### A lost password or second factor

| Situation | Way out |
|---|---|
| Forgotten password | An admin makes a **New password link** under Access |
| Lost phone, recovery codes at hand | Sign in with one of the recovery codes |
| Lost phone and codes | An admin clicks **Turn off two-step** under Access, after making sure it really is that person |
| The only Owner is locked out | Run one of the commands below in the API's container |

```sh
veyra-api password-link owner@example.com
veyra-api second-factor-off owner@example.com
```

### Single sign-on

Create an OIDC client with the redirect URI `https://<host>/api/v1/auth/callback`, then set the `OIDC_*` variables. The provider must send a verified `email`.

- Signing in with a password is off, unless `PASSWORD_LOGIN=true`.
- Someone who signs in through SSO for the first time keeps their roles, and their old password is removed.
- The SSO provider handles the second factor. For cluster administration the ID token's `amr` must contain `mfa`, or `pwd` together with `otp`, `hwk`, `swk`, `fido` or `sc`. A key or one-time code alone is not proof of two factors.
- Anyone the provider lets through can create an organization of their own. Limit access there.

## GitHub App

Needed for webhooks, private repositories, and statuses and comments on pull requests. Workflows, the API and public repositories work without it.

Create a GitHub App with:

- Repository permissions: Contents (read), Commit statuses (write), Pull requests (write)
- Events: Push, Pull request, Delete
- Webhook `https://<host>/api/v1/webhooks/github`, with a secret
- Callback `https://<host>/api/v1/integrations/github/callback`, with "Request user authorization (OAuth) during installation" turned on

Set the `GITHUB_*` variables, then open **Settings → GitHub → Connect GitHub**.

## Next

- [Connecting a cluster](clusters.md)
- [Backups, monitoring and upgrades](operations.md)
- [Limits to its security](security.md)
