---
name: veyra-optimize
description: Finds Veyra environments and services that ask for more than they need, and suggests smaller sizes and shorter lives. Use for cost, CPU, memory, quota or a full cluster.
---

# Use less

Only read until the person agrees to a change.

## 1. See what is there

```sh
veyra environment list --output json
veyra api /environments/ENVIRONMENT_ID/usage
veyra cluster list
```

`usage` shows what an environment asks for, against its quota. It is what is reserved, not what is really used: Veyra does not measure that. If the person has metrics, ask for the real use of a normal day.

## 2. Look for

| Waste | Suggest |
|---|---|
| Environments of branches that are merged or gone | Delete them, after asking |
| Environments that nobody opens at night | Stop them, or give them a shorter `ttl` |
| `default_ttl` of several days for pull requests | `24h` or less |
| Requests far above what the service uses | Real use plus a third |
| `replicas` above 1 | 1, unless the test is about several copies |
| A large `storage.size` for an empty database | `1Gi` |
| A mock or helper with the default size | `50m` CPU and `64Mi` |

A service without `resources` gets the default of the cluster. Several of them together can need a larger namespace than all of them do.

## 3. Report

Make a table: environment or service, now, suggested, saved. Add up the CPU and memory. Do not name an amount of money unless the person gave you prices.

## 4. Change

After a yes, change the blueprint, validate and publish it, and try the new version in one new environment. Watch the log for `OOMKilled` before you suggest it for the rest.
