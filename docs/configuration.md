# Installation and settings

## What you need

- Kubernetes to run Veyra itself, with an ingress controller and a TLS certificate
- PostgreSQL 15 or newer
- A registry for Veyra's image

## Installing

1. Create a PostgreSQL database.
2. Build and push the image. There is no published one yet:
   ```sh
   docker build -t REGISTRY/veyra:0.1.0 .
   docker push REGISTRY/veyra:0.1.0
   ```
3. Create a Secret with the confidential settings. Keep `MASTER_KEY` outside the cluster too:
   ```sh
   kubectl create secret generic veyra \
     --from-literal=DATABASE_URL='postgres://USER:PASSWORD@HOST:5432/DATABASE' \
     --from-literal=MASTER_KEY="$(openssl rand -base64 32)"
   ```
4. Install the chart:
   ```sh
   helm install veyra deploy/helm/veyra \
     --set image.repository=REGISTRY/veyra --set image.tag=0.1.0 \
     --set ingress.host=veyra.example.com
   ```
5. Take the link for the first account from the log, and open it:
   ```sh
   kubectl logs deploy/veyra-api | grep 'create the first account'
   ```
   The link carries a setup code, so that nobody who finds the address first can take over. `veyra-api setup-code` in the API's container prints the code again.
6. Create an organization. You become its Owner.

Every process runs the database migrations by itself when it starts.

## Settings

Confidential settings go into the Secret, the others into `config` in the chart's values. The chart already sets `PUBLIC_URL` and `TRUST_PROXY`.

### Required

| Variable | Used by | Notes |
|---|---|---|
| `DATABASE_URL` | all | Confidential |
| `MASTER_KEY` | all | Confidential. Encrypts every stored secret. **If it is lost, so are all those secrets.** [Operations](operations.md#replacing-master_key) says how to replace it |
| `PUBLIC_URL` | api, worker | The address people open. Changes from any other address are refused, and links in notifications use it |

### Signing in

| Variable | Used by | Notes |
|---|---|---|
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | api | Single sign-on. Set all or none |
| `PASSWORD_LOGIN` | api | `true` without SSO, `false` with it, unless set |
| `CLUSTER_ADMIN_MFA` | api | `true`: managing clusters needs a session with a second factor |
| `CI_OIDC_AUDIENCE` | api | `PUBLIC_URL` unless set |

### GitHub

| Variable | Used by | Notes |
|---|---|---|
| `GITHUB_APP_ID`, `GITHUB_APP_SLUG`, `GITHUB_APP_PRIVATE_KEY`, `GITHUB_APP_CLIENT_ID`, `GITHUB_APP_CLIENT_SECRET` | all | Set all or none |
| `GITHUB_WEBHOOK_SECRET` | api | Without it, webhooks get a 404 |
| `GITHUB_URL`, `GITHUB_API_URL`, `GITHUB_OIDC_ISSUER` | all | For GitHub Enterprise Server |

### Others

| Variable | Used by | Notes |
|---|---|---|
| `MASTER_KEY_PREVIOUS` | all | Confidential. Only while replacing `MASTER_KEY` |
| `TRUST_PROXY` | api | `true` behind exactly one proxy that sets `X-Forwarded-For`. Without it, recorded IP addresses are the proxy's |
| `REQUESTS_PER_MINUTE` | api | Per address and per replica, 600 unless set |
| `PRIVATE_WEBHOOKS` | api, worker | `true`: notifications may go to internal addresses and plain HTTP. Anyone who can manage an organization can then reach services in your network |
| `DOPPLER_API_URL` | all | `https://api.doppler.com` unless set. Only change it to go through a proxy |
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

If Veyra runs outside AWS, give it credentials through `AWS_*` variables in the Secret.

## Accounts and permissions

### Adding people

Under **Access → Add person**, fill in an email address. Veyra shows an invitation link that works once, for three days. Veyra sends no email, so pass the link on privately. New people see nothing until you give them a role with **Give access**.

A role can be given for a whole organization, a project, an application or one environment, and covers everything below it. A role given to a **team** covers all its members.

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
- The SSO provider handles the second factor, not Veyra.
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
