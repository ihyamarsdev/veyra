# Installing and configuring

## Install

1. Create a PostgreSQL database (15 or newer).
2. Build and push the image from `Dockerfile`.
3. Create a Secret with the secret settings below, then install the chart:
   ```sh
   helm install platform deploy/helm/ephemeral-platform --set ingress.host=platform.example.com
   ```
4. Create the first account with the link in the API's log, `create the first account at …`. It carries a setup code, so nobody else can take over a new installation. `eph-api setup-code` prints the code again. Then create an organization, of which you become the owner.

## Accounts

Adding a person under Access shows an invitation link. It works once, for three days, and lets them choose a password. The platform sends no email, so pass the link on yourself. "New password link" does the same for someone who forgot theirs. If the only owner is locked out, run this in an API container, or locally with the same settings:

```sh
eph-api password-link owner@example.com
```

Each person can turn on two-step sign-in under Security: after the password, a code from an authenticator app. Someone who lost both the phone and the recovery codes asks an administrator, who turns it off under Access. For an only owner: `eph-api second-factor-off owner@example.com`. It guards passwords only; with single sign-on the second factor is up to the provider.

Security also lists the browsers and terminals a person is signed in with, and ends them. Sign-ins, refused ones, and requests refused for lack of a permission are under Activity. Set `TRUST_PROXY=true` behind a proxy, or every address shown there is the proxy's.

### Single sign-on

Create an OIDC client with the redirect URI `https://<host>/api/v1/auth/callback` and set the `OIDC_*` variables. The provider must send a verified `email`. This turns passwords off unless you also set `PASSWORD_LOGIN=true`. Someone who signs in this way for the first time keeps their roles, and loses any password set earlier. Anyone the provider lets in can create an organization, so restrict access there.

Processes migrate the database when they start.

## Register a cluster

```sh
kubectl apply -f deploy/kubernetes/cluster-access.yaml
kubectl -n ephemeral-platform get secret ephemeral-platform-token -o jsonpath='{.data.token}' | base64 -d
kubectl -n ephemeral-platform get secret ephemeral-platform-token -o jsonpath='{.data.ca\.crt}' | base64 -d
```

Enter both under Clusters, with the API server address and a preview domain whose wildcard DNS record points at the ingress controller. Name a cert-manager ClusterIssuer to get HTTPS. The cluster needs a network plugin that enforces NetworkPolicy; without one, environments are not isolated from each other.

Use a preview domain that is **not** a parent or sibling of the platform's own host. Previews run untrusted code.

## Connect GitHub

Create a GitHub App with:

- Repository permissions: Contents read, Commit statuses write, Pull requests write
- Events: Push, Pull request, Delete
- Webhook URL `https://<host>/api/v1/webhooks/github`, with a secret
- Callback URL `https://<host>/api/v1/integrations/github/callback`, and "Request user authorization (OAuth) during installation" enabled

Set the `GITHUB_*` variables, then use Settings, Connect a GitHub account. Without the App, only workflows, the API and public repositories work.

## Settings

| Variable | Process | |
|---|---|---|
| `DATABASE_URL` | all | secret |
| `MASTER_KEY` | all | secret. `openssl rand -base64 32`. Encrypts cluster tokens, variables and registry credentials. **Losing it loses them; it cannot be rotated yet.** |
| `PUBLIC_URL` | api, worker | Address people use. Changes from any other origin are refused. The worker puts it into links in notifications |
| `PRIVATE_WEBHOOKS` | api, worker | `true` lets notifications go to internal addresses and plain HTTP. Off by default: whoever may change an organization's settings could otherwise reach services inside your network |
| `OIDC_ISSUER`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET` | api | Single sign-on. All or none |
| `PASSWORD_LOGIN` | api | Default `true` without single sign-on, `false` with it |
| `GITHUB_APP_ID`, `GITHUB_APP_SLUG`, `GITHUB_APP_PRIVATE_KEY`, `GITHUB_APP_CLIENT_ID`, `GITHUB_APP_CLIENT_SECRET` | all | All or none |
| `GITHUB_WEBHOOK_SECRET` | api | Webhooks answer 404 without it |
| `GITHUB_URL`, `GITHUB_API_URL`, `GITHUB_OIDC_ISSUER` | all | For GitHub Enterprise Server |
| `CI_OIDC_AUDIENCE` | api | Default `PUBLIC_URL` |
| `DOPPLER_API_URL` | all | Only to go through a proxy; default `https://api.doppler.com`. Processes need outbound access to it if projects connect Doppler |
| `CLUSTER_ADMIN_MFA` | api | `true` lets only sessions with a second factor manage clusters: two-step sign-in, or a provider that reports one |
| `TRUST_PROXY` | api | `true` behind exactly one proxy that sets `X-Forwarded-For` |
| `REQUESTS_PER_MINUTE` | api | Per client address and replica, default 600 |
| `WORKER_CONCURRENCY` | worker | Default 8 |
| `LISTEN_ADDR`, `METRICS_ADDR`, `STATIC_DIR` | api | Prometheus metrics are at `METRICS_ADDR/metrics`; keep that port private |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | all | Turns on traces over OTLP/HTTP |
| `RUST_LOG` | all | Default `info` |

## Back up

Back up PostgreSQL and `MASTER_KEY`, separately. After a restore, the reconciler redeploys what is missing and **deletes managed namespaces the restored database does not know**, including environments created after the backup.
