---
name: veyra-speedup
description: Measures where the time of a Veyra deployment goes and shortens it. Use when deployments, builds, migrations or start-ups take too long.
---

# Deploy sooner

## 1. Measure

```sh
veyra api /environments/ENVIRONMENT_ID/deployments
veyra api /deployments/DEPLOYMENT_ID/steps
veyra api /environments/ENVIRONMENT_ID/events
```

Take the last five that succeeded. For each step, note when it began and ended. Work on the longest one first. Measure the CI job separately: often most of the time passes before Veyra begins.

## 2. Shorten

| Where the time goes | What helps |
|---|---|
| Building the image in CI | Copy the lock file and install packages before copying the source; keep the cache of the builder between runs; build for one processor type |
| Pulling the image | A smaller base image, several stages, a `.dockerignore` |
| Waiting for one another | Remove `depends_on` that is not needed. Services in one stage start together |
| Migrations | Load a small set of test data, once. Do not install packages in the job |
| Starting up | A `startup` probe with a short `interval`, in place of a long `initial_delay` |
| Being ready although nothing is wrong | `interval` of 2 or 3 seconds for `readiness` |
| `waiting_capacity` | The cluster is full: see **veyra-optimize** |

## 3. Prove it

Change one thing, deploy it to an environment of its own, and compare with the numbers from before. Show both. Undo what did not help.
