# Veyra

Veyra gives every branch and pull request a running copy of your application on Kubernetes, with its own database and address, and removes it when its time is up. Such a copy is called an **environment**. Roles inside Veyra decide who may do what.

![Overview](docs/images/overview.png)

- **Whole environments, not single containers.** A blueprint describes services, a PostgreSQL database, migrations and their order.
- **Your own cluster.** An agent in the cluster calls out to Veyra; nothing connects in. It obeys limits that Veyra cannot change.
- **Nothing is left behind.** Every environment has an end, also when Veyra itself is out of reach.
- **No keys in your pipelines.** GitHub Actions signs in with its own OIDC identity.
- **Ready for AI agents.** Coding agents use Veyra through an MCP server or skills, within limits that an admin sets.
- **Permissions down to one environment**, single sign-on, two-step sign-in and a record of every change.

## Status

Veyra is young. Its tests run on k3d and on an emulated AWS. It has not yet been proven on a real EKS cluster, under heavy load, or by an outside security audit. Read [the known limits](docs/security.md#limits-to-know-about) before a team relies on it.

## Try it

```sh
scripts/demo.sh
```

A few minutes later, open http://localhost:18090 and sign in as `demo@example.com` with `demo-password-local`. You get a filled organization with an emulated EKS cluster and two running environments. It does not touch AWS or your `kubectl` configuration. [What you need installed](docs/getting-started.md#demo).

## Install

[Verify the release with Cosign](docs/getting-started.md#installer) before running its installer. Use `sh install.sh web` for the server with Docker, or `sh install.sh` for the CLI on macOS and Linux.

[For a team, install Veyra on Kubernetes](docs/configuration.md#installing).

## Where to go

| You want to | Read |
|---|---|
| Try Veyra on your own computer | [Getting started](docs/getting-started.md) |
| Create, open and extend environments | [User guide](docs/usage.md) |
| Put together services, databases and migrations | [Blueprints](docs/blueprints.md) |
| Connect GitHub Actions, the command line or the API | [CI, CLI and API](docs/ci.md) |
| Let Claude Code, Codex, Cursor and others use Veyra | [AI agents](docs/agents.md) |
| Describe projects and blueprints with Terraform | [Terraform](docs/ci.md#terraform) |
| Install Veyra and manage accounts | [Installation and settings](docs/configuration.md) |
| Connect a Kubernetes or EKS cluster | [Clusters](docs/clusters.md) |
| Monitor, back up, upgrade and fix problems | [Operations](docs/operations.md) |
| Judge how secure it is | [Security](docs/security.md) |
| Change the code | [Architecture and development](docs/architecture.md) |

## Words used here

| Word | Meaning |
|---|---|
| **Organization** | Holds everything: people, projects and clusters |
| **Project** | Applications that share rules and people |
| **Application** | One GitHub repository and how to run it |
| **Blueprint** | The recipe of an environment: services, database, jobs, order, variables |
| **Environment** | One running copy, with its own address, data and end |
| **Cluster** | The Kubernetes that environments run in |
| **Namespace** | A place in a cluster. Each holds one environment |
| **Agent** | A small program in the cluster that calls Veyra and carries out its orders. [AI agents](docs/agents.md) are something else: they use Veyra for a person |

## Contributing and license

See [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities privately, as [SECURITY.md](SECURITY.md) says.

Licensed under the [Apache License 2.0](LICENSE). The DM Mono font has [its own license](frontend/src/assets/veyra/fonts/dm-mono-OFL.txt).
