# Blueprints

A blueprint is the recipe of an environment: containers, databases, jobs such as migrations, their order and their variables. One blueprint can make many separate environments.

![Blueprint](images/blueprint.png)

## How it goes

1. **Create** a blueprint under Blueprints. The first one in a project becomes the **Default**, used when a workflow names none.
2. **Add service** for every container, database or job. Click its card to change it. Every save goes into the draft.
3. **Set the order** on the Stages tab.
4. **Publish.** Each time makes a new version that never changes. Mistakes are listed above the diagram, and the publish form shows what changed since the last version.
5. **Create environment** from that version.

Changing a blueprint does not touch environments that exist. On the **Versions** tab, **Compare** puts a version next to another one or the draft, setting by setting. The order in which services and variables are written does not count as a change. **Use as draft** brings an old version back.

**Duplicate** makes a new draft from the current one, for the same application or for another one of the organization, also in another project. The two go separate ways afterwards. What differs between applications, such as a repository or a hostname, is best a [parameter](#parameters) or changed in the copy. The token of an [agent](agents.md) copies only for the same application. Secrets stay behind: a `secret_ref` needs a connection or variable of the same name in the new project.

The **Definition** tab has the same contents as JSON, including settings the forms do not offer.

Blueprints only run in clusters connected through the [agent](clusters.md).

## A complete example

A shop with PostgreSQL, a mock service, a migration and an application that can be opened:

```json
{
  "services": [
    {"type": "database", "name": "postgres", "engine": "postgresql", "version": "17", "storage": {"size": "1Gi"}},
    {"type": "container", "name": "mock-api", "image": {"repository": "mock-api", "tag": "v1"}, "port": 8080},
    {
      "type": "job", "name": "migrate", "image": {"from": "web"},
      "command": ["/app/migrate", "up"], "hooks": ["before_deploy"],
      "exclusive": "postgres", "timeout": "5m", "depends_on": ["postgres"],
      "variables": [{"key": "DATABASE_URL", "alias": "services.postgres.connection_url"}]
    },
    {
      "type": "container", "name": "web", "image": {"repository": "shop"}, "port": 8080, "exposure": "public",
      "health": {"readiness": {"type": "http", "path": "/healthz"}},
      "depends_on": ["postgres", "migrate", "mock-api"],
      "variables": [
        {"key": "DATABASE_URL", "alias": "services.postgres.connection_url"},
        {"key": "PAYMENT_URL", "value": "${{ services.mock-api.internal_url }}/v1"},
        {"key": "APP_URL", "alias": "environment.public_url"},
        {"key": "SESSION_KEY", "generated": 32},
        {"key": "LOG_LEVEL", "alias": "parameters.LOG_LEVEL"},
        {"key": "SMTP_PASSWORD", "secret_ref": {"connection": "application", "name": "SMTP_PASSWORD"}}
      ]
    }
  ],
  "parameters": [
    {"name": "LOG_LEVEL", "description": "How much web writes", "default": "info", "choices": ["debug", "info", "warn"]}
  ],
  "stages": [
    {"name": "Infrastructure", "services": ["postgres", "mock-api"]},
    {"name": "Initialization", "services": ["migrate"]},
    {"name": "Application", "services": ["web"]}
  ],
  "lifecycle": {"default_ttl": "24h"}
}
```

`web` names no tag, so it uses the commit being deployed. `migrate` uses the same image as `web`. Each new environment may choose another `LOG_LEVEL`.

One environment can run with other replicas, CPU or memory than its blueprint says, chosen under **Size** when it is made or with `--replicas`, `--cpu` and `--memory` later. The same checks and the cluster's limits apply.

## Services

For all of them: a name of 1 to 30 lowercase letters, digits and hyphens, starting with a letter. At most 20 services, with up to four databases and volumes together.

Each may also have a `placement`: the name of a group of nodes, such as `spot` or `arm`, that whoever installed the agent set up under [`workloads.placements`](clusters.md#placements). Without one it runs on the usual nodes. A deployment that asks for a name the cluster does not know is refused, with the names it does know. It needs an agent that speaks protocol 4.

### Container

| Field | Default | Notes |
|---|---|---|
| `image` | required | See [Images](#images) |
| `port` | required | The port the application listens on |
| `ports` | none | Up to 10 others, open to the services of the environment |
| `exposure` | `internal` | `public` makes it open at the environment's address |
| `routes` | none | Paths of that address that lead elsewhere, see [Paths](#paths) |
| `replicas` | `1` | 1 to 50, and no more than the cluster allows (2 unless changed) |
| `command`, `args` | from the image | A list of words, not one sentence |
| `run_as_user` | from the image | A number other than 0. Required if the image names its user |
| `health` | a TCP connection | `startup`, `readiness`, `liveness` and `verify` |
| `resources` | from the cluster | `requests` and `limits` for `cpu` and `memory`. Their sum decides [which namespace is large enough](clusters.md#cpu-and-memory-quota) |
| `variables` | none | See [Variables](#variables) |
| `files`, `volumes` | none | See [Files and volumes](#files-and-volumes) |
| `depends_on` | none | Services that must be ready first |
| `required` | `true` | `false`: its failure is only a warning |

Probes take `type` (`http`, `https` or `tcp`), `path`, `port`, `initial_delay`, `interval`, `timeout`, `failure_threshold` and `success_threshold`. `verify` checks a public service once after the rollout, with a `path` and a list of statuses in `expected_status`.

### Database

| `engine` | `version` | Image in your registry | Port |
|---|---|---|---|
| `postgresql` | `14`, `15`, `16` or `17` | `postgres` | 5432 |
| `redis` | `7` or `8` | `redis` | 6379 |

Both take `storage.size` and optionally `storage.class`. Every environment gets empty databases, each with a random password. Engine, version and size cannot be changed for an environment that exists. Redis writes every change to its disk.

An environment can have up to four databases, such as PostgreSQL and Redis, less one for each [volume](#files-and-volumes). Their storage together must fit the `requests.storage` of the [namespace's quota](clusters.md#cpu-and-memory-quota). Redis, or more than one database, needs an agent that speaks protocol 4; an older one refuses the deployment and says so.

Its data survives redeploying, restarting and stopping, and goes when the environment does.

The image is tagged with the version, for example `postgres:17` or `redis:8`. Copy the official images there first.

### Job

| Field | Default | Notes |
|---|---|---|
| `hooks` | required, or `schedule` | When it runs, see below |
| `schedule` | none | Runs again and again instead, see [Schedules](#schedules) |
| `once` | `false` | `true`: not run again in an environment where it succeeded, see [Test data](#test-data) |
| `files` | none | See [Files and volumes](#files-and-volumes) |
| `timeout` | `10m` | 1 second to 30 minutes |
| `retries` | `0` | At most 10 |
| `on_failure` | `stop` | `continue`: the deployment goes on even if the job fails |
| `exclusive` | none | The database this job changes. Two such jobs never run together, and are not cut off halfway |

| Hook | When |
|---|---|
| `before_deploy` | In its stage, on every deployment. For migrations |
| `after_deploy` | After all stages and checks have passed |
| `before_start` | When a stopped environment is started again |
| `before_delete` | Before the environment is deleted, also when its time is up |

**A migration must be safe to run twice.** Every deployment runs `before_deploy` again. Only **Retry** skips jobs that succeeded, as long as their image and definition are the same.

### Test data

A job with `"once": true` fills a new environment's database and leaves it alone afterwards. Give it `before_deploy` or `after_deploy` as its only hook, and let it wait for the migration:

```json
{
  "type": "job", "name": "seed", "image": {"from": "web"}, "command": ["/app/seed"],
  "hooks": ["before_deploy"], "once": true, "exclusive": "postgres", "depends_on": ["migrate"],
  "variables": [{"key": "DATABASE_URL", "alias": "services.postgres.connection_url"}]
}
```

- Until it has succeeded, every deployment tries it again. It should therefore clean up, or do its work in one transaction.
- Afterwards it is skipped, also when its command or image has changed. Run it by hand from the environment to have it again.
- If the environment's data was lost in the cluster, the next deployment runs it again.

### Schedules

A job with a `schedule` instead of `hooks` runs again and again while the environment is up:

```json
{"type": "job", "name": "tidy", "image": {"from": "web"}, "command": ["/app/tidy"], "schedule": "0 3 * * *", "timeout": "5m"}
```

The five fields are minute, hour, day, month and weekday (0 to 6, from Sunday), **in UTC**. Each takes `*`, a number, a range such as `1-5`, a list such as `0,30`, and steps such as `*/15`. Names and `@daily` are not accepted.

- It starts after a deployment has passed its checks, pauses while the environment is stopped, and goes when a new version leaves it out or the environment is deleted. A run missed in between is not made up for.
- A run does not start while the one before it is still going.
- Every run first waits until the services that its variables refer to can be reached. Name others it talks to, such as those only mentioned in a file, in `depends_on`.
- It can run during a later deployment, also beside a migration, so it cannot be `exclusive`.
- A failed run does not change the state of the environment. The environment's page shows how the last one went.
- It counts towards [the size of the namespace](clusters.md#cpu-and-memory-quota), as it runs beside everything else.

Schedules need an agent that speaks protocol 4 and the chart that came with it.

### Files and volumes

A container or job can be given text files, and a container also folders that keep their contents:

```json
{
  "files": [{"path": "/etc/app/config.yaml", "content": "database: ${{ services.postgres.host }}\nlevel: ${{ parameters.LOG_LEVEL }}\n"}],
  "volumes": [{"name": "uploads", "path": "/app/uploads", "size": "1Gi"}]
}
```

**Files** may hold the same [references](#references) as a variable. The container can read them but not change them, and the rest of their folder stays as the image has it. A changed file restarts the container on the next deployment. At most 10 files per service with 32 KiB each, and 256 KiB in the whole blueprint. Anyone who can see the blueprint can read `content`, so put a secret in a variable and refer to it with `${{ variables.NAME }}`; Veyra then also hides it in the logs.

**Volumes** start empty, and hide what the image has in that folder. They survive redeploying, restarting and stopping, and go when the environment does.

- A container with a volume has one replica. A redeployment stops the old one before it starts the new one, so it is out of reach for a moment.
- Size and `class` cannot be changed for an environment that exists. The cluster's `databases.storageClasses` and `databases.maxStorage` apply, and the size counts towards the namespace's `requests.storage`.
- A volume that a new version leaves out stays until the environment is deleted.
- The folder belongs to the group of `run_as_user`, or 1000 without one. Some storage, such as `local-path`, ignores this and lets everyone write.

Both need an agent that speaks protocol 4 and the chart that came with it, as the agent needs permission to make volumes.

### Images

Choose one:

- `{"repository": "shop", "tag": "v2"}`. Write the repository as it is called in the cluster's registry, without an address. Without a `tag`, it uses the commit being deployed.
- `{"repository": "shop", "digest": "sha256:…"}` for one exact image.
- `{"from": "web"}` for the image of another service.

The registry is the ECR connected to the cluster. The repository must be listed under **Clusters → Registries** and among the agent's allowed images.

## Stages

![Stages](images/blueprint-stages.png)

Stages run one after the other. Services within a stage start together, unless `depends_on` says otherwise. Drag a stage to change the order, or a service to another stage; the arrow buttons do the same. A service cannot be placed before something it needs.

A **Verification** stage is always added at the end. It checks HTTP, routing and TLS.

If a step fails, later stages are skipped. On a redeployment the old version keeps running.

## Variables

Every variable uses exactly one of four sources:

| Source | Example | Used for |
|---|---|---|
| `value` | `"debug"` or `"${{ services.mock-api.internal_url }}/v1"` | Plain text, which may hold references |
| `alias` | `"services.postgres.connection_url"` | A single reference |
| `generated` | `32` | A random secret of 16 to 128 characters, made once per environment |
| `secret_ref` | `{"connection": "application", "name": "SMTP_PASSWORD"}` | A secret kept in Veyra or Doppler |

### References

| About | Available |
|---|---|
| A container | `host`, `port`, `internal_url`, and `public_url` if it is public |
| A PostgreSQL database | `host`, `port`, `database`, `username`, `password`, `connection_url` |
| A Redis database | `host`, `port`, `password`, `connection_url` |
| The environment | `environment.id`, `environment.name`, `environment.public_url`, `environment.expires_at` |
| The deployment | `deployment.commit_sha`, `deployment.branch`, `deployment.number` |
| A parameter | `parameters.NAME` |
| Another variable of the same service | `variables.NAME` |

Write `$${{` for a literal `${{`. `connection_url` carries no options; for a driver that insists on TLS, write `${{ services.postgres.connection_url }}?sslmode=disable`.

### Secrets

- `"connection": "application"` takes a variable kept in Veyra, from the environment, application, project or organization. The first that has the name is used.
- Any other name is a Doppler connection, set up on a project's **Secrets** tab with a read-only service token. Its values are read on every deployment and not kept in Veyra.

Retry does not notice a changed secret. Use **Redeploy**.

## Parameters

A parameter is a value that is chosen for every new environment, instead of written into the blueprint: a log level, a feature switch, a test account. Add them on the **Parameters** tab, or under `parameters` in the definition. A variable uses one as `${{ parameters.NAME }}`.

| Field | Default | Notes |
|---|---|---|
| `name` | required | Letters, digits and underscores, not starting with a digit |
| `description` | none | Shown next to the field, at most 300 characters |
| `default` | none | Without one, a value must be given for every new environment. May be empty |
| `choices` | any text | The only values allowed. The default must be one of them |
| `secret` | `false` | Stored encrypted and never shown. Has no default and no choices, and makes every variable that uses it secret |

At most 30 parameters. Values are given when an environment is made: in **New environment**, with `veyra environment clone --param LOG_LEVEL=debug`, `--param-from-env STRIPE_KEY` for a secret, or as `"parameters": {"LOG_LEVEL": "debug"}` in the API. The environment keeps them for every later deployment. A redeploy with `--param` changes one.

Environments that a pull request or branch makes on their own get no values, so give every parameter of a project's default blueprint a default, unless its workflow passes `--param`.

## Addresses

The templates in `domain` make the name in front of the cluster's preview domain:

| Key | Default |
|---|---|
| `pull_request` | `pr-{{pr_number}}-{{project_name}}` |
| `branch` | `{{branch_slug}}-{{project_name}}` |
| `named` | `{{environment_name}}-{{project_name}}` |

`{{service_name}}` and `{{blueprint_name}}` are available too. With more than one public service, `{{service_name}}` is required. Dots are not allowed, because a wildcard certificate does not cover them.

### Paths

One address can serve several containers, so that a frontend and its API share an origin and need no CORS. Put `routes` on the public one:

```json
{
  "type": "container", "name": "web", "image": {"repository": "shop"}, "port": 8080, "ports": [9090], "exposure": "public",
  "routes": [{"path": "/api", "service": "api"}, {"path": "/ws", "service": "web", "port": 9090}]
}
```

- `/api` takes `/api` and everything under it, but not `/apiary`. The longest path that fits wins, and everything else goes to `port` of the public container.
- The service sees the path unchanged: `/api/orders` arrives as `/api/orders`.
- `port` is the service's main one unless given, or one of its `ports`.
- **The service it leads to can be reached from outside under that path**, even though its own `exposure` is `internal`.
- At most 15. The checks at the end of a deployment ask `web` itself, not each path.

`ports` and `routes` need an agent that speaks protocol 4.

## Checking a definition

`veyra blueprint validate shop --file blueprint.yaml` or `POST /api/v1/blueprints/{id}/validate` lists the mistakes without saving anything. The CLI takes both YAML and JSON. The exact form is in `crates/core/src/spec.rs` and in the OpenAPI document.
