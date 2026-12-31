---
name: veyra-policy-token
description: Makes a narrow Veyra token for an AI agent or a script, limited by a Rego policy. Use when someone wants an agent that may only reach certain environments, projects or actions.
---

# A token with a policy

Such a token belongs to the organization, not to a person. A role bounds what it can ever do, and its policy judges every request. Both must say yes. Making one takes the right to manage roles.

## 1. Ask what it is for

Which project or environments, which actions, and for how long. Suggest the narrowest answer. When in doubt, only let it look.

## 2. Write the policy

It is Rego, without a `package` line. Only `allow` being `true` lets a request pass.

```rego
default allow := false

project := "00000000-0000-0000-0000-000000000000"

# Look at everything in the project.
allow if {
	input.request.method == "GET"
	input.veyra_metadata.project_id == project
}

# Redeploy and retry previews, never a named environment.
allow if {
	input.request.method == "POST"
	input.veyra_metadata.project_id == project
	input.veyra_metadata.environment_source in {"branch", "pull_request"}
	input.request.path[0] == "environments"
	input.request.path[2] in {"deploy", "retry"}
}
```

| Input | Contents |
|---|---|
| `input.request.method` | Such as `GET` |
| `input.request.path` | What follows `/api/v1`, as a list: `["environments", "ID", "deploy"]` |
| `input.request.body` | The JSON that was sent, or `null` |
| `input.veyra_metadata` | `organization_id`, `project_id`, `application_id`, `environment_id`, `environment_name`, `environment_source`, `environment_branch`, `blueprint_id`, `cluster_id`. What does not apply is `null` |
| `input.token` | `id` and `name` of the token |

- `environment_source` is `pull_request`, `branch`, `workflow`, `manual` or `scheduled`. Trust it rather than a name, which anyone may choose.
- To let it list projects or environments, allow `["projects"]` or `["environments"]` with `GET`: such a request has no project yet, so it shows everything that the role can see.
- The command uses `/ci/environments/...`. There the environment is looked up for the policy. One that does not exist yet has no `environment_id`.

## 3. Try it

Try both what it must do and what it must not, before there is a token:

```sh
veyra api /organizations/ORGANIZATION_ID/policy-tokens/check --data '{"role_id": "ROLE_ID", "policy": "...", "method": "DELETE", "path": "/environments/ENVIRONMENT_ID"}'
```

`allowed` is the answer of the policy, and `veyra_metadata` is what it was told. Try at least another project, another method, and an environment that does not exist.

## 4. Make it

Show the person the policy, the role and the results. Let them make the token on the **Agents** page, under **Policy tokens**, so that it does not pass through this conversation. It is shown once, lasts 90 days unless told otherwise, and cannot be changed: for another policy, make a new one and revoke the old.

The agent uses it as `VEYRA_TOKEN`, or as a Bearer token for the MCP server. What it does and what is refused appears under **Agents → Activity**.
