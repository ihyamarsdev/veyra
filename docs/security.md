# Security model and known limits

## Rules the code enforces

- **Deny by default.** A role applies at one organization, project, application or environment, and below it. Someone with no grant on a resource gets 404.
- **No escalation.** Nobody can create, change, assign or remove a role with permissions they lack at that scope, nor add someone to a team that has such a role. An organization always keeps one directly assigned owner.
- **CI identities are separate principals.** They can only ever hold environment permissions, within one project. `pull_request_target` and forked pull requests are refused.
- **A terminal** gets a token only after its person approves a code in the browser. The token lasts 30 days, can be ended under Security, ends with a password change, and cannot approve another one. Where clusters need a second factor, it cannot manage them.
- **Repositories belong to an organization only after proof.** Connecting a GitHub installation requires the user's own GitHub authorization. Repository ids are pinned, so a re-registered name inherits nothing.
- **Environments are isolated.** Own namespace, restricted Pod Security, no Kubernetes token, quota, and traffic only from the ingress controller and to DNS and the public internet.
- **Secrets** are encrypted with AES-256-GCM bound to where they are stored, and never returned, logged or audited. Session and API tokens are stored as hashes.
- **Passwords** are at least 12 characters, hashed with Argon2id, and limited to 20 attempts a minute per address and 10 wrong ones in 15 minutes per account, whether or not the account exists. The first account takes a setup code from the server's log.
- **Two-step sign-in** (TOTP) is up to each person. A code works once, recovery codes are stored as hashes, and a password link does not go around it. Turning it on or off takes the password.
- **Records.** Sign-ins, refused sign-ins, ended sessions and requests refused for lack of a permission are in the audit log, the last at most once an hour for the same request. A refused sign-in for an address without an account is only in the server's log.
- **An administrator's reach.** An administrator can make a password link only for someone who belongs to no other organization and has no permission the administrator lacks.
- **Notifications** go only to HTTPS addresses on the public internet, checked again at the moment of sending, and follow no redirects. Their addresses are encrypted and not shown again, and webhooks are signed.
- **The cluster account** cannot read secrets, exec into pods or change RBAC.

## Limits to know about

- Anyone who can edit an application can point it at any repository its organization connected, and so read that code through a build.
- A Dockerfile runs with network access and could read the credentials of its own build: a one-hour, read-only token for its own repository, and the application's registry login. Use a registry login limited to that image.
- Build pods run unprivileged but need seccomp and AppArmor unconfined for user namespaces. For untrusted code, register a separate cluster.
- Password accounts do not prove that someone owns their email address, and nobody can be made to turn on two-step sign-in. If organizations that do not trust each other share one installation, use single sign-on.
- Someone who knows an email address can keep its password sign-in locked by guessing. Sessions already open, terminals and single sign-on go on.
- `MASTER_KEY` cannot be rotated in place.
- Rate limits count per API replica.
- If a cluster is gone for good, its environments stay in `deleting`, and it cannot be removed.
