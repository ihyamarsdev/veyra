# AI agents

Coding agents such as Claude Code, Codex, Cursor, Gemini CLI and VS Code can use Veyra: look at environments and logs, find out why something failed, deploy, and write blueprints. Veyra itself runs no language model and sends nothing to one. What an agent reads from Veyra does go to the model behind that agent.

Everything is on the **Agents** page. **Connect an agent** shows the commands for your own server.

| Way | What the agent gets | Needs |
|---|---|---|
| [Skills](#skills) | Instructions for whole tasks, from a new project to a review | The `veyra` command, signed in |
| [MCP server](#mcp-server) | Tools to look and, if allowed, to make changes | Nothing on your computer |
| [Policy token](#policy-tokens) | A narrow way in for an agent that works without a person | An admin who makes it |

Skills and the MCP server work side by side. An agent never gets more than the person it works for.

## Skills

```sh
curl -fsSL https://veyra.example.com/skills/install.sh | sh
```

This puts the skills in `~/.claude/skills`, `~/.config/opencode/skills` and `~/.agents/skills`. Add `-s -- --project` after `sh` for the project in this folder only, or `-s -- --uninstall` to remove them. Then [install the `veyra` command](getting-started.md#installer), run `veyra auth login`, and restart the agent.

| Skill | For |
|---|---|
| `veyra` | Everyday work, and choosing one of the others |
| `veyra-onboard` | Setting Veyra up for a new project |
| `veyra-deploy` | Deploying code, and writing a blueprint |
| `veyra-troubleshoot` | Finding out why something fails |
| `veyra-preview` | An environment for every pull request |
| `veyra-optimize`, `veyra-speedup` | Using less, and deploying faster |
| `veyra-terraform` | Projects and blueprints in Terraform |
| `veyra-policy-token` | Making a narrow token |
| `veyra-assess` | Reviewing the whole setup, without changes |

An installed skill first asks Veyra for the text your organization wants, with `veyra skill show`. A changed preset therefore works at once, without installing again. If Veyra cannot be reached, the agent says so and follows the installed text.

### Presets

**Agents → Skills**, for admins. A preset decides what the agents of a group of people get:

- **Start from** all of Veyra's skills, one short skill, or none.
- **About this team** comes with every skill: how things are named, which cluster is what, what an agent must never do.
- For each skill: leave it, turn it off, add team instructions, or replace the text. You can also add skills of your own.
- Give it to everyone, to roles or to people. **One preset applies to a person:** their own first, then one through a role, then the one for everyone. If several of their roles have one, the role that comes first in the alphabet counts.
- **Only a template** makes it a starting point that applies to nobody.

**View as** shows what a role or person gets, with an estimate of the tokens. Every save is a revision, and the history can bring one back. **Members can read the texts they get, so keep secrets out.**

Before it saves a preset, Veyra looks for text that would turn agents against their people: dropping instructions, hiding something from the person, skipping approval, reading or sending credentials, running code from the internet, hidden or encoded text. It names the line. These are fixed patterns, not a judgement of meaning, so a person should still read what an admin writes.

## MCP server

The address is `https://veyra.example.com/mcp`, over streamable HTTP. For Claude Code:

```sh
claude mcp add --transport http --scope user veyra "https://veyra.example.com/mcp"
```

Then sign in with `/mcp`. The browser opens a page that names the agent and asks what it may do. Other agents are under **Connect an agent**.

An agent can only look, unless **all** of these are true:

1. The address ends in `?read_write=true`.
2. The person chose **Also make changes** when connecting.
3. An admin chose **Look and make changes** under **Agents → MCP access**. The default is **Only look**; **Off** hides the organization from the MCP server.
4. The person's role allows it.

Whatever is chosen, managing people, roles, clusters and the organization is never possible this way.

A connection ends after 30 days without use. **Security → Agents** lists yours and ends them at once; so does changing your password.

An agent signs in with OAuth 2.1 and PKCE, and registers itself (dynamic client registration). Client ID metadata documents are not supported. An agent without a browser sends `Authorization: Bearer` with a policy token instead.

## Policy tokens

**Agents → Policy tokens**, for those who may manage roles. For an agent or script that works without a person. A request passes only if both agree:

- **The role** is the most the token can ever do. Permissions that need two-step sign-in, such as those over people, roles and clusters, are always left out. You cannot choose a role that has more than you.
- **The policy** judges each request. It is written in [Rego](https://www.openpolicyagent.org/docs/policy-language), without a `package` line, and has to make `allow` true.

```rego
default allow := false

project := "7d1f8a52-3c0e-4a57-9f0b-6f2f8a1c9e10"

allow if {
	input.request.method == "GET"
	input.veyra_metadata.project_id == project
}

# Redeploy previews, but no environment that somebody named.
allow if {
	input.request.method == "POST"
	input.request.path[0] == "environments"
	input.request.path[2] in {"deploy", "retry", "restart"}
	input.veyra_metadata.project_id == project
	input.veyra_metadata.environment_source in {"branch", "pull_request"}
}
```

| Input | Contents |
|---|---|
| `input.request.method` | `GET`, `POST`, … |
| `input.request.path` | What follows `/api/v1`, in parts: `["environments", "<id>", "deploy"]` |
| `input.request.body` | The JSON that was sent |
| `input.veyra_metadata` | What the ids in the request belong to: `organization_id`, `project_id`, `application_id`, `environment_id`, `environment_name`, `environment_source`, `environment_branch`, `blueprint_id`, `cluster_id`. Empty where it does not apply |
| `input.token` | `id` and `name` |

- **Try the policy on a request** before you create the token. It performs nothing.
- Check `project_id` in every rule that should stay in one project. Lists such as `GET /environments` belong to no project; allow them only if the token may see all that its role sees.
- A policy that fails, or takes longer than 200 ms, refuses the request. A refusal is a `403`.
- The policy cannot be changed. Make a new token and revoke the old one.
- A token lasts 90 days unless you say otherwise, and at most 365.
- With the MCP server, the policy judges the requests behind each tool, and MCP access applies too.

Use it with the command by setting `VEYRA_API_URL` and `VEYRA_TOKEN`.

## Activity of agents

**Agents → Activity** shows what came through the MCP server, a skill or a policy token, and what was refused, for 90 days. Everyone sees their own; those who may read Activity see everyone's. Repeated looks within a minute count once.

Changes by agents are also in the organization's **Activity**, which cannot be altered. Which skill an agent followed is what the agent says, and is not checked.

## Good habits

- Start with **Only look**. Allow changes once you have seen what your agents do.
- **Logs, names and pull requests are written by others**, and may contain text meant to mislead an agent. Keep your agent's own approval on for commands that change something.
- Give an agent without a person a policy token for one project, never somebody's own sign-in.
