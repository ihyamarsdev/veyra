# User guide

For developers, QA and everyone else who uses environments. Buttons are named as they appear on the screen.

## Creating an environment

Click **New environment** on the Overview or under Environments.

| Field | What it does |
|---|---|
| **Contents** | The blueprint to use, or **The application alone** |
| **Name** | Becomes part of the address, for example `qa-checkout` |
| **Version** | The version of the blueprint. Shown if there is more than one |
| **Parameters** | One field for each of the blueprint's [parameters](blueprints.md#parameters). Empty means its default |
| **Image tag of …** | Another tag for one service. Empty means what the blueprint says |
| **Branch**, **Commit** | Empty means the newest commit on the main branch |
| **Address** | Another name in front of the preview domain |
| **Keep it for** | How long it lives, for example `4h`, `24h` or `7d` |
| **Variables that differ** | Variables with another value than in the blueprint, for this environment only |
| **Size** | Replicas, CPU and memory of a service, for this environment only. Empty means what the blueprint says |
| **Deploy now** | When off, the environment takes no place in the cluster until you deploy it |

You seldom create one for a pull request or branch by hand, because the [GitHub workflow](ci.md) does that.

## One source, one environment

| Source | Known by | Made by |
|---|---|---|
| Pull request | Its number | Workflow or webhook |
| Branch | Its name | Workflow or webhook |
| Manual | The name you gave it | Dashboard, CLI or API |
| Scheduled | Its branch | Schedule |

A new commit updates the same environment, and the address stays. A pull request takes over the environment of its branch, and closing it cleans up. Events that arrive late never bring back an older commit.

## The page of an environment

![Environment](images/environment.png)

| Button | What happens |
|---|---|
| **Open preview** | Opens the application |
| **Redeploy** | Deploys again, migrations included. Use it after changing a variable |
| **Retry** | After a failure or cancellation: goes on, and skips jobs that already succeeded |
| **End deployment** | Cancels the running deployment. The previous version keeps running. A migration that has started may finish, unless you choose to stop it |
| **Restart** | Restarts the containers without a new deployment |
| **Stop** / **Start** | Turns the containers off, and keeps data and address. Time keeps running |
| **Extend** | Sets the time left, counted from now |
| Trash icon | Deletes the environment and its data |

A button that is missing does not apply to the current status, or your role does not allow it.

| Tab | Contents |
|---|---|
| **Services** | The status and log of each service, and the diagram. **Run** next to a job runs only that job |
| **Deployments** | Past deployments and their steps |
| **History** | Everything that ever happened |
| **Variables** | Variables of this environment alone. Click **Redeploy** to apply them |
| **Resources** | CPU and memory requested, against the quota |

An environment without a blueprint has a **Logs** tab in place of Services.

### Logs

Click the log icon of a service, in the list or in the diagram. It shows the last 1,000 lines of every Pod.

### Diagram

![Diagram of the connections](images/environment-diagram.png)

**Show connections** draws the services and what they need from each other. A flowing line means both ends are healthy. A service that is down turns red, and the lines that depend on it break. The diagram shows the health of services, not actual traffic.

## Several environments at once

Under **Environments**, tick the ones you want, then **Extend** or **Delete**. **Select all** takes everything currently shown, so filter first, for example by branch. What the filter hides is never included.

Extend counts from now for all of them, also for those with more time left. If one is refused, the others still go ahead, and the reason appears next to its name. The buttons only appear if you may act on everything you ticked.

## Statuses

| Status | Meaning |
|---|---|
| `created` | Made, never deployed |
| `pending` | Waiting for its turn |
| `waiting_capacity` | Every place in the cluster is taken. Goes on by itself once one is free |
| `provisioning`, `building`, `deploying`, `updating` | Work in progress |
| `ready` | Can be opened |
| `provision_failed`, `build_failed`, `deploy_failed` | Failed at that point. The page shows why |
| `health_check_failed` | Was ready, and is now unhealthy. Returns to `ready` by itself when it recovers |
| `cancelled` | The last deployment was cancelled. The previous version still runs |
| `stopping`, `stopped` | Turned off. The data is still there |
| `expired`, `deleting`, `deleted` | Its time is up, or it was deleted |

## Time limits

Every environment ends by itself, after 24 hours unless told otherwise. Each deployment and each **Extend** starts counting again from now, up to the longest time the rules allow (7 days unless changed).

An hour before the end its page shows a warning, and whoever made it sees that on every page. Environments that live two hours or less get no warning.

**When its time is up, an environment is deleted together with its data. There is no backup.**

## Variables

Variables can be kept at four levels. The narrower one wins: environment, then application, project and organization.

- An application without a blueprint gets all variables of all four levels.
- A service in a blueprint only gets what the blueprint names, so that secrets do not reach containers that have no use for them. See [Blueprints](blueprints.md#variables).
- Variables marked **Secret** are stored encrypted and never shown again.
- Changes apply from the next deployment. Click **Redeploy**, not Retry.

## Notifications

**Settings → Notifications** sends news to Slack or to a program of your own. Owners, Admins and other roles with `organization.update` can set it up.

![Notifications](images/notifications.png)

| Choice | Sent when |
|---|---|
| **Ready** | An environment can be opened, or has recovered |
| **Failed** | A deployment failed, or an environment became unhealthy |
| **Ending** | Less than an hour is left |
| **Cluster** | A cluster has not answered for three minutes, and when it is back |

For Slack: create an app in Slack, turn on **Incoming Webhooks**, add one to a channel, and paste its address. **Send test** tells you at once whether the message arrives. If the receiver is having trouble, Veyra tries a few more times; if it refuses, the list shows why. Notifications cover a whole organization, not yet a single project.

### Receiving a webhook

Veyra sends a POST with JSON:

```json
{
  "event": "environment.failed",
  "at": "2026-12-30T08:00:00Z",
  "message": "image not found",
  "environment": {
    "id": "0b6f…", "name": "pr-12", "application": "Shop", "branch": "feature/pay",
    "commit": null, "pull_request": 12, "preview_url": "https://pr-12-shop.example.com",
    "expires_at": "2026-12-31T08:00:00Z", "url": "https://veyra.example.com/environments/0b6f…"
  }
}
```

`event` is `environment.ready`, `environment.failed`, `environment.expiring`, `cluster.disconnected`, `cluster.connected` or `test`. The two about clusters carry `cluster` in place of `environment`.

| Header | Contents |
|---|---|
| `X-Veyra-Signature-256` | `sha256=` and the HMAC-SHA256 of the raw body, keyed with the signing secret. The same as GitHub's |
| `X-Veyra-Delivery` | Stays the same when a message is sent again. Use it to drop duplicates |

Check the signature before reading the body:

```js
import { createHmac, timingSafeEqual } from 'node:crypto'

export function fromVeyra(rawBody, header, secret) {
  const expected = Buffer.from('sha256=' + createHmac('sha256', secret).update(rawBody).digest('hex'))
  const given = Buffer.from(header ?? '')
  return given.length === expected.length && timingSafeEqual(given, expected)
}
```

## Rules

Rules are set on an organization (**Settings → Rules**), a project or an application. A lower level can only be stricter. This is their full form in the API, with the defaults except under `branch` and `scheduled`:

```json
{
  "triggers": {
    "pull_request": {"enabled": false},
    "branch": {"enabled": true, "include": ["feature/**", "develop"], "exclude": ["main"]},
    "workflow": {"enabled": true},
    "manual": {"enabled": true},
    "scheduled": {"enabled": true, "cron": "0 2 * * *", "branch": "main"}
  },
  "lifecycle": {
    "default_ttl": "24h", "max_ttl": "168h",
    "cleanup_on_expiration": true, "cleanup_on_pr_close": true, "cleanup_on_branch_delete": true
  },
  "resources": {
    "defaults": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"cpu": "500m", "memory": "512Mi"}},
    "quota": {"requests.cpu": "4", "requests.memory": "8Gi", "limits.cpu": "8", "limits.memory": "16Gi", "pods": 20}
  }
}
```

- **Branch:** no branch takes part until `include` names it.
- **Pull requests through the webhook** are off unless turned on, because the GitHub workflow already deploys them. Turn this on only if you want both.
- **Schedule** is off unless turned on. Cron times are in UTC.

## Searching and moving around

**Ctrl K** (or ⌘ K) searches environments, blueprints, projects, applications and pages. The names at the top of the screen switch between them too. The light and dark themes are in the avatar menu.

## Your account

Avatar menu → **Security**:

![Security](images/security.png)

- **Password:** changing it signs out every other browser and terminal.
- **Two-step sign-in:** after the password, Veyra asks for a code from an app such as Google Authenticator or 1Password. Keep the eight recovery codes, which are shown once. If both phone and codes are lost, an admin can turn it off under **Access**.
- **Agents:** the [AI agents](agents.md) you connected. **Disconnect** ends one at once.
- **Browsers** and **Terminals:** where you are signed in. Sign out any you do not know, then change your password.
