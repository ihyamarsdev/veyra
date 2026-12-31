---
name: veyra-troubleshoot
description: Finds out why a Veyra environment or deployment fails, and fixes it. Use when a deployment failed, an environment is unhealthy, waits, crashes, or cannot be opened.
---

# Find out what is wrong

Look first, change later. Work from the outside in, and stop as soon as you know the cause.

## 1. Collect

```sh
veyra environment status --name NAME --output json
veyra api /deployments/DEPLOYMENT_ID/steps       # its id is in the status, under deployment
veyra service list --name NAME
veyra service logs SERVICE --name NAME
veyra api /environments/ENVIRONMENT_ID/events
```

With the MCP server, use `get_environment`, `get_deployment_steps`, `list_services`, `get_logs` and `list_events`.

## 2. Read the status

| Status | Where to look |
|---|---|
| `waiting_capacity` | The cluster has no free place. It goes on by itself. Stop or delete an environment that nobody uses, after asking whose it is |
| `provision_failed` | Namespace, quota, database or address. Read the step that failed |
| `build_failed` | `veyra api /deployments/ID/logs` |
| `deploy_failed` | The step that failed, then the log of its service |
| `health_check_failed` | It was ready before. The log, then what changed since |
| `cancelled` | Someone ended it. The version before still runs. Look at the events |

## 3. Known causes

| You see | Cause | Fix |
|---|---|---|
| Image or tag not found | CI has not pushed that commit, or uses another tag | Wait for CI, or deploy with `--image SERVICE=TAG` |
| Image or registry not allowed | The repository is missing from the registry in Veyra, or from the agent's allowed images | An admin adds it |
| A container ends at once, with nothing in its log | Wrong `command`, or the image is for another processor | Compare with the Dockerfile |
| `permission denied`, or a refusal to run as root | The container must not be root | Set `run_as_user`, and use a port above 1024 |
| `OOMKilled`, exit code 137 | Too little memory | Raise `resources.limits.memory` |
| `connection refused` to the database | The service does not wait for it | Add the database to `depends_on` |
| `SSL is not enabled on the server` | The driver insists on TLS | Add `?sslmode=disable` after `connection_url` |
| Ready is never reached although the log looks well | Wrong `port` or path, or the program only listens on 127.0.0.1 | Listen on 0.0.0.0, and correct `health` |
| A migration fails the second time | It is not safe to run twice | Correct the migration |
| Calls to the outside time out | The cluster blocks outgoing traffic, except what an admin lists | An admin adds the address |
| A changed secret has no effect | Retry keeps the old one | Use `--redeploy` |
| Quota exceeded | The requests of all services are more than the namespace has | Lower `resources`, or see **veyra-optimize** |

## 4. Fix

1. Say in one or two sentences what is wrong and how you know: quote the line that proves it.
2. Say what you will change, and wait for a yes if it touches a blueprint, a shared environment or data.
3. Change one thing at a time.
4. Go on with `veyra environment retry --name NAME --wait`, which skips jobs that succeeded, or with `veyra environment deploy --name NAME --redeploy --wait` after a change of variables or secrets.
5. Check that it is `ready` and that the address answers. If it still fails, go back to step 1 rather than guess.

After three attempts without progress, stop. Tell the person what you ruled out.
