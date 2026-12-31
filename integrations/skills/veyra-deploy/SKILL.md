---
name: veyra-deploy
description: Deploys an application to a Veyra environment, from source code to an address that opens. Use to deploy a branch, commit or image, or to write, change or publish a blueprint.
---

# Deploy with Veyra

## 1. Is there a blueprint?

```sh
veyra blueprint list
```

If one fits, go to step 3.

## 2. Write a blueprint

Save it as `blueprint.yaml`. YAML and JSON both work.

```yaml
services:
  - {type: database, name: postgres, engine: postgresql, version: "17", storage: {size: 1Gi}}
  - type: job
    name: migrate
    image: {from: web}
    command: ["/app/migrate", "up"]
    hooks: [before_deploy]
    exclusive: postgres
    timeout: 5m
    depends_on: [postgres]
    variables:
      - {key: DATABASE_URL, alias: services.postgres.connection_url}
  - type: container
    name: web
    image: {repository: shop}
    port: 8080
    exposure: public
    health: {readiness: {type: http, path: /healthz}}
    depends_on: [postgres, migrate]
    variables:
      - {key: DATABASE_URL, alias: services.postgres.connection_url}
      - {key: APP_URL, alias: environment.public_url}
      - {key: SESSION_KEY, generated: 32}
      - {key: SMTP_PASSWORD, secret_ref: {connection: application, name: SMTP_PASSWORD}}
stages:
  - {name: Infrastructure, services: [postgres]}
  - {name: Initialization, services: [migrate]}
  - {name: Application, services: [web]}
lifecycle: {default_ttl: 24h}
```

What matters:

- Names have 1 to 30 lowercase letters, digits and hyphens. At most 20 services, with up to four databases (`postgresql` or `redis`) and volumes together.
- An image without a `tag` uses the commit being deployed. `{from: web}` uses the image of another service. Write `repository` as it is called in the cluster's registry, without an address.
- A variable has exactly one of `value`, `alias`, `generated` and `secret_ref`. Never write a secret as a `value`.
- **A migration must be safe to run twice.** Every deployment runs `before_deploy` again.
- A container may not run as root. Give `run_as_user` a number if the image names its user.
- A job with `once: true` fills a new database with test data. One with `schedule: "0 3 * * *"` (UTC) instead of `hooks` runs again and again.
- A container can have `files` (`path`, `content`), `volumes` (`name`, `path`, `size`; one replica only), more `ports`, and `routes` such as `{path: /api, service: api}` that share its public address.
- A value that differs between environments is a parameter: list it under `parameters`, and use it as `${{ parameters.NAME }}`.

Check it, show the person what will be published, and publish it after a yes. `create` is only for a new blueprint.

```sh
veyra blueprint create --name Shop --slug shop --file blueprint.yaml
veyra blueprint validate shop --file blueprint.yaml
veyra blueprint publish shop --file blueprint.yaml --note "what changed"
```

Publishing does not touch environments that exist.

## 3. Get the image there

Veyra runs an image that is already in the registry. Usually the CI of the repository pushes one for each commit, tagged with the full commit SHA. Check that before you deploy a commit: a tag that is not there is the most common failure. Do not push images yourself without a yes.

## 4. Deploy

```sh
veyra environment deploy --branch feature/pay --wait
veyra environment deploy --name qa-checkout --branch main --image web=v2 --wait
veyra environment deploy --name qa-checkout --redeploy --var LOG_LEVEL=debug --wait
```

`deploy` updates the environment of that branch, pull request or name, or makes it. Changes given with `--image`, `--var` and `--param` stay for later deployments.

Exit code 6 means that it failed, 7 that it still runs after the time you gave it, and 8 that the cluster is full. After 6, go on with **veyra-troubleshoot**.

## 5. Finish

Open the address and check that it answers. Then tell the person the address, the commit, and when the environment ends.
