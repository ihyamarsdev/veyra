# Security

How to report a vulnerability is in [SECURITY.md](../SECURITY.md).

## What is enforced

**Permissions**
- Everything is refused unless allowed. Someone without access gets a 404, and so does not learn that something exists.
- Nobody can give, create or change a role with permissions they do not have, or add people to a team with such a role.
- Admins can only make a password link, or turn off 2FA, for someone who has no permission they lack and belongs to no other organization.

**Signing in**
- Passwords have at least 12 characters and are stored as Argon2id hashes.
- At most 20 attempts a minute per address, and 10 per account in 15 minutes. The answer is the same whether the account exists or not.
- Two-step sign-in (TOTP) is available to everyone, and required for administration. Each code works once, and a password link does not get around it. Turning it on or off takes the password.
- The first account needs a setup code from the server's log.
- A terminal only gets a token after its owner approves a code in the browser. That token cannot approve others.

**Pipelines**
- The identity of a workflow is separate from people, works for one project, and can only handle environments.
- `pull_request_target` and pull requests from forks are refused.
- A repository belongs to an organization once the GitHub App's installation is proven. Its ID is recorded, so that someone who registers the name again inherits nothing.

**Tokens of an organization**
- For tools such as Terraform. They can hold permissions for projects, applications and blueprints, and never for people, roles, tokens or environments.
- Nobody can put a permission in one that they do not have. It lasts at most a year, and keeps working when the person who made it leaves, until it is revoked.

**AI agents**
- An agent that [connects through the MCP server](agents.md#mcp-server) acts as its person, only looks unless the address, the person and an admin all chose otherwise, and never has a permission that needs two-step sign-in. Its token works for `/mcp` alone, lasts an hour and is renewed; using an old renewal again ends the connection.
- Only someone signed in to the dashboard can let an agent in, on a page that shows where the answer goes.
- A [policy token](agents.md#policy-tokens) is judged on every request by its role and its policy. Whatever the policy cannot decide is refused.
- Texts of skill presets are checked for known harmful instructions before they are saved.
- What agents do and are refused is recorded.

**Secrets**
- Encrypted with AES-256-GCM and bound to where they are stored. Never shown, logged or put in Activity.
- Tokens of sessions, terminals, CI and organizations, and recovery codes, are only stored as hashes.
- `MASTER_KEY` [can be replaced](operations.md#replacing-master_key) without losing data.
- The scheduler never has `MASTER_KEY`. Each process has a [database login](operations.md#database-logins) that reaches no further than its job.
- A Doppler token is only accepted for projects and configs listed in `DOPPLER_PREVIEW_CONFIGS`, checked against Doppler on every read.

**Environments**
- Each has its own namespace, the `restricted` Pod Security level and a quota, and gets no Kubernetes token.
- Traffic only comes in from the gateway. In agent clusters, outgoing traffic is blocked except DNS and what an admin lists. In direct clusters, DNS and the public internet are allowed.
- Verifying a cluster tests this isolation rather than only setting it up.

**The agent**
- Only opens outgoing connections. Its orders come from a fixed list with typed fields; free-form manifests cannot be sent.
- Every order is checked again against settings in the cluster: allowed images, CPU and memory limits, and the pool. Veyra cannot change those settings.
- An admission policy is the second layer.
- Its credential is replaced every 30 days, and [can be revoked at once](clusters.md#emergency-credential-revocation).

**Browsers and notifications**
- Changes are only accepted from `PUBLIC_URL`. The dashboard uses a Content-Security-Policy, and HSTS over HTTPS.
- Notifications only go to HTTPS on the public internet, are checked again when sent, and follow no redirects. Webhooks are signed.

**Records**
- Activity records every change, signing in and its refusals, and requests refused for lack of permission (at most once an hour for the same one).
- No process can change or delete it. It [can be sent](operations.md#sending-activity-elsewhere) to a system of your own as it happens.

## Limits to know about

- **What an AI agent reads goes to the model behind it**, logs and blueprints included. Veyra has no say in where that is. Turn **MCP access** off if this may not happen; the command line then still works for whoever is signed in.
- **An AI agent can be misled** by text in logs, names or pull requests, and then uses what it was given. Let it only look, or bound it with a policy token. The checks on skill presets know patterns, not meaning.
- **Whoever can change a blueprint or environment can run any allowed image with that environment's secrets.** Use secrets made for previews, not those of staging or production.
- **Whoever can change an application** can point it at any repository connected to the organization, and read its code through a build.
- **Cluster admins** can read the secrets of running environments.
- **Dockerfile builds** in direct clusters have network access and can read the build's own credentials: a read-only GitHub token for its repository that lasts an hour, and the application's registry login. Use a login limited to that image. Build Pods need seccomp and AppArmor `unconfined`; for code you do not trust, use a separate cluster.
- **2FA is required for administration**, not for every account. Someone without it can still deploy and read logs. Use SSO to require it for everyone. The local demo explicitly opts out.
- **Direct clusters need broad read access**, including Pod logs. Use an isolated preview cluster and verify both admission policies before registering the access token.
- **An account with a password does not prove who owns the email address.** If organizations that do not trust each other share an installation, use SSO.
- **Anyone who knows someone's email address** can block their password sign-in by guessing over and over. Open sessions, terminals and SSO are not affected.
- **The request limit per address** is counted per API replica. The limit per account covers them all.
- **The metrics port** asks for no login. The chart closes it with a NetworkPolicy, which only helps if the cluster's network plugin enforces it.
- **No outsider has ever audited it.**

## Checklist before a team relies on it

- [ ] Its address uses HTTPS, and the preview domain is separate from Veyra's
- [ ] `MASTER_KEY` is kept outside the cluster, apart from the database backups
- [ ] SSO is on, or every Owner and Admin uses two-step sign-in
- [ ] There is more than one Owner
- [ ] Not just any Pod can open the metrics port
- [ ] `node scripts/check-dependencies.mjs` finds no vulnerabilities
- [ ] Preview secrets differ from those of staging and production
- [ ] The cluster passes **Verify** with `verification.profile: strict` and staging services listed in `verification.stagingEndpoints`
- [ ] Activity is sent to a system that Veyra's administrators cannot change
- [ ] Notifications for **Cluster** and **Failed** are set up
- [ ] Restoring a backup has been tried in your own installation
