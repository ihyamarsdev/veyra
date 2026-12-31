# Changelog

## Unreleased

- Cluster administration now requires two-step sign-in by default. For direct clusters, apply the new access manifest on a dedicated cluster with admission policies before upgrading.
- The platform chart takes separate integration Secrets and requires `image.digest`. The CLI and Docker installer verify signed releases with Cosign. See [upgrade steps](docs/operations.md#upgrading).
- Cluster verification no longer accepts a partial report as proof of network isolation.

- Parameters in blueprints: values such as a log level or a test account that are asked whenever an environment is made, with a default, a list of choices, or kept secret. Set under **Blueprints → Parameters**, given in **New environment**, with `veyra … --param`, or as `parameters` in the API
- Replicas, CPU and memory for one environment, without a new blueprint version: under **Size** in **New environment**, with `veyra … --replicas web=2 --cpu web=250m/1 --memory web=256Mi/1Gi`, or as `sizes` in the API
- Redis 7 and 8 in blueprints, next to PostgreSQL, and up to four databases in one environment. Copy the official image to a repository called `redis`, and update the agent's chart: it now allows a namespace four volumes and 20Gi of storage, unless your values say otherwise
- Test data for new environments: a job with `once` runs until it has succeeded, and later deployments skip it

## 0.3.0

- A new token of an organization comes with everything Terraform needs, the ID of the organization included
- The `veyra` command for macOS and Linux, on amd64 and arm64, with every release
- `install.sh`, which installs the command, or the server and its dashboard with Docker Compose

The image is for amd64: `ghcr.io/ihyamarsdev/veyra:0.3.0`. The agent stays at 0.3.2.

## 0.2.0

- Tokens of an organization, under **Access → Tokens**, for tools that manage projects, applications and blueprints
- A [Terraform provider](https://github.com/ihyamarsdev/terraform-provider-veyra) that uses them

The image is for amd64: `ghcr.io/ihyamarsdev/veyra:0.2.0`. The agent stays at 0.3.2.

## 0.1.0

The first release, for trying out. It has been tested on k3d and an emulated AWS, not yet on a real EKS cluster, under heavy load or by an outside security audit.

- Environments for branches, pull requests, schedules and by hand, each with its own address, time limit and namespace
- Blueprints with services, a PostgreSQL database, jobs, stages and variables, edited with forms or as JSON, and compared between versions
- An agent (0.3.2) that connects existing clusters by calling out, with a pool of namespaces and a quota for each
- Direct clusters, which can also build images from a Dockerfile
- GitHub Actions without stored tokens, the `veyra` command line and a REST API
- Roles down to one environment, single sign-on, two-step sign-in and a record of every change
- Notifications to Slack and signed webhooks
- Replacing the encryption key, and catching up with clusters after restoring a backup

The images are for amd64: `ghcr.io/ihyamarsdev/veyra:0.1.0` and `ghcr.io/ihyamarsdev/veyra-agent:0.3.2`.
