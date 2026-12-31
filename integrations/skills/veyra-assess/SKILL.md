---
name: veyra-assess
description: Reviews a whole Veyra organization without changing anything, and writes down what to improve. Use for an audit, a health check, or to ask whether a setup is good enough.
---

# Review a setup

Read only. Do not deploy, change or delete anything, not even to try something out.

## 1. Collect

```sh
veyra api /organizations
veyra project list
veyra cluster list
veyra blueprint list
veyra environment list --output json
veyra api /projects/PROJECT_ID/applications
veyra api /blueprints/BLUEPRINT_ID/versions
veyra api '/audit-logs?organization_id=ORGANIZATION_ID'
```

If something is refused, note that you could not see it. Do not guess what is there.

## 2. Check

**Reliability**
- Every cluster answers, and its agent is up to date.
- Every public service has a `readiness` probe that asks the application, not only its port.
- Migrations are jobs with `exclusive`, and are safe to run twice.
- `depends_on` names what a service really needs.
- Few deployments of the last weeks failed, and not for the same reason again and again.

**Security**
- No variable that looks like a secret is stored as plain text.
- Secrets are made for previews, not those of production.
- Images have a fixed tag or a digest, not `latest`.
- There is more than one Owner, and few people are.
- Workflows are trusted for certain branches and files, not for everything.
- Tokens have a purpose, are used, and end soon.

**Cost**
- Environments end within days, and none belongs to a branch that is gone.
- Services have `resources` that fit them.
- Quotas leave room, but not double.

**Everyday use**
- Pull requests get an environment by themselves, and it goes when they close.
- Notifications are on for failures and clusters.
- Each blueprint has a clear name, and its parameters have a description.

## 3. Write it down

One page: a sentence on the overall state, then a table with **what**, **where**, **why it matters**, **what to do**, sorted by how much harm it can do. Name what is good as well. End with what you could not see. Leave out secret values and personal data.
