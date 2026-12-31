# Getting started

There are three ways to run Veyra on your own computer:

| | Starts | Needs | Suits |
|---|---|---|---|
| [Installer](#installer) | Empty | Docker | Using Veyra |
| [Demo](#demo) | Filled, with an emulated EKS cluster | Linux and [a few tools](#demo) | Clicking around |
| [From source](#from-source) | Empty | Rust, Node and Docker | Working on Veyra itself |

## Installer

For macOS and Linux with Docker:

```sh
curl -fsSL https://raw.githubusercontent.com/ihyamarsdev/veyra/main/install.sh | sh -s -- web
```

1. Open the link it prints and create the first account. Whoever has that link can take over, so do not share it.
2. Create an organization. You become its Owner.
3. The Overview walks you through the next steps: add a [cluster](clusters.md), create a project, and add an application.

If port 8080 is taken, choose another with `| VEYRA_PORT=8090 sh -s -- web`. How to upgrade, stop or remove it is in [Installation and settings](configuration.md#on-one-computer-with-docker).

The `veyra` command is installed separately:

```sh
curl -fsSL https://raw.githubusercontent.com/ihyamarsdev/veyra/main/install.sh | sh
veyra --api-url http://localhost:8080 auth login
```

## Demo

```sh
scripts/demo.sh           # makes everything from nothing, a few minutes
scripts/demo.sh restart   # brings in code changes, keeps the data
scripts/demo.sh stop      # removes everything
```

Open http://localhost:18090 and sign in as `demo@example.com` with `demo-password-local`.

You need Linux with Docker, Rust, Node, `kubectl`, Helm, Terraform and the AWS CLI. The demo uses [Floci](https://floci.io/aws/), an AWS emulator, inside a Docker of its own. Your AWS profile and `kubectl` context are not used.

The demo keeps its data in memory. After a reboot, run `scripts/demo.sh` again; it starts over.

### Things to try

1. Open the environment `payment-test`, then **Show connections**. Each card is a service; the icon in its corner opens the log.
2. Click **Open preview** to open the application.
3. Click **New environment**, choose the blueprint **Full shop** under **Contents**, give it a name, then **Create and deploy**.
4. Open **Blueprints → Full shop → Stages**, and drag a stage or a service to change the order.
5. Delete your environment with the trash icon.

## From source

You need Rust, Node and Docker, and a cluster if you want to deploy.

```sh
docker compose -f deploy/dev/compose.yaml up -d
(cd frontend && npm ci && npm run build)
cargo build
set -a; . deploy/dev/env; set +a
target/debug/veyra-api & target/debug/veyra-worker & target/debug/veyra-scheduler &
```

1. Find the line `create the first account at …` in the API's log and open its link. The code in it makes sure that only someone who can read the log creates the first account. `target/debug/veyra-api setup-code` prints it too.
2. Create your account, then an organization. You become its Owner.
3. The Overview walks you through the next three steps: add a [cluster](clusters.md), create a project, and add an application.

The key in `deploy/dev/env` is for your own computer only. Never use it anywhere else.

## Next

- [User guide](usage.md) for everyday use
- [Blueprints](blueprints.md) for applications with a database and migrations
- [Installation and settings](configuration.md) to install Veyra on a server
