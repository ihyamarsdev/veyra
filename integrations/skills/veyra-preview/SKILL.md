---
name: veyra-preview
description: Gives every pull request its own Veyra environment, with GitHub Actions or other CI. Use to set up, change or repair preview environments for pull requests and branches.
---

# An environment for every pull request

## 1. What must be there

- A published blueprint that is the default of its project: `veyra blueprint list`. Otherwise begin with **veyra-deploy**.
- Every parameter of that blueprint has a default, because a pull request gives no values.
- CI that builds and pushes an image for each commit.

## 2. Trust the workflow

The workflow signs in with the identity that GitHub gives its job, so there is no token to store. Someone with the right to manage access does this once: in the project, **CI access → Trust a workflow**, with the repository, the workflow file, the branches and what it may do.

## 3. Add the workflow

Copy `preview.yml` from https://github.com/ihyamarsdev/veyra/tree/main/integrations/workflows to `.github/workflows/`, and replace every value in capitals. Its core is this:

```yaml
permissions:
  contents: read
  id-token: write
steps:
  - uses: ihyamarsdev/veyra/integrations/setup-veyra@main
  - run: |
      veyra auth login --github-oidc
      veyra environment deploy --pr "$PR" --branch "$BRANCH" --commit "$SHA" --image "web=$SHA" --wait
```

- Pin the action to a commit SHA in place of `main`.
- Pass values from the pull request through the `env:` of the step, never straight into the script: a branch can be named like a command.
- Pull requests from forks are refused. Do not switch to `pull_request_target`, which is refused as well.
- `branch-cleanup.yml`, in the same folder, deletes an environment when its branch goes.

For other CI, someone makes a token on the same tab, and CI passes it as `VEYRA_TOKEN`.

## 4. Keep it cheap

Set `lifecycle.default_ttl` in the blueprint to what a review takes, such as `24h`. An environment ends by itself, and each new commit starts the time again.

## 5. Try it

Open a pull request with a small change, wait for the address, open it, then close the request and check that the environment goes. If a step fails, use **veyra-troubleshoot**.
