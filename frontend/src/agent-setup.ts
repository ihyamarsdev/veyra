import type { PresetText } from './api'

/* What people copy into their agents, and what presets and policies can start from. */

export type Step = [note: string, code: string]
/** How each agent learns about the MCP server. `url` already says whether it may make changes. */
export const clients: Record<string, (url: string) => Step[]> = {
  'Claude Code': (url) => [['Run in a terminal', `claude mcp add --transport http --scope user veyra "${url}"`], ['Then, in Claude Code, choose veyra and sign in', '/mcp']],
  Codex: (url) => [['Run in a terminal. The second one opens the browser', `codex mcp add veyra --url "${url}"\ncodex mcp login veyra`]],
  Cursor: (url) => [['Add to ~/.cursor/mcp.json, then sign in under Settings, MCP', JSON.stringify({ mcpServers: { veyra: { type: 'http', url } } }, null, 2)]],
  'Gemini CLI': (url) => [['Run in a terminal', `gemini mcp add --transport http veyra "${url}"`], ['Then, in Gemini CLI', '/mcp auth veyra']],
  'VS Code': (url) => [['Save as .vscode/mcp.json, then click Start above the server', JSON.stringify({ servers: { veyra: { type: 'http', url } } }, null, 2)]],
  Other: (url) => [['Any agent that takes a remote MCP server with streamable HTTP. It signs in with OAuth', url], ['An agent without a person sends a policy token instead', 'Authorization: Bearer <policy token>']],
}

export const mcpUrl = (origin: string, write: boolean) => `${origin}/mcp${write ? '?read_write=true' : ''}`

const blank = { is_template: false, base: 'full' as const, description: '', team_context: '', skills: [] }
/** A preset for a kind of work, to change before it is used. */
export const templates: PresetText[] = [
  { ...blank, name: 'Empty' },
  { ...blank, name: 'Developer', description: 'Deploys and repairs own previews.', team_context: '- Work in the environment of your own branch. Leave named environments to the people who made them.\n- Give a new environment 24 hours unless the person says otherwise.',
    skills: [{ skill_name: 'veyra-terraform', mode: 'disable' }, { skill_name: 'veyra-policy-token', mode: 'disable' }] },
  { ...blank, name: 'Platform engineer', description: 'Everything, with care for what is shared.', team_context: '- Show the change to a blueprint, and wait for a yes, before you publish it.\n- Try a new version in an environment of its own first.' },
  { ...blank, name: 'QA', description: 'Named environments to test in, and good bug reports.', team_context: '- Name an environment qa- followed by what is tested.\n- A bug report has the address, the commit, the steps and the lines of the log that matter.',
    skills: [...['veyra-terraform', 'veyra-policy-token', 'veyra-onboard', 'veyra-speedup'].map((skill_name) => ({ skill_name, mode: 'disable' as const })),
      { skill_name: 'bug-report', mode: 'add', description: 'Writes a bug report for something found in a preview. Use when a tester reports a problem.', content: '# Bug report\n\n1. Note the environment, its address and the commit it runs.\n2. Write down the steps, what was expected and what happened.\n3. Add the lines of the log from that moment, without personal data.\n4. Look for an earlier report of the same problem before you make a new one.' }] },
  { ...blank, name: 'Product manager', base: 'lean', description: 'Looks at previews and asks for one.', team_context: '- Explain in plain words, without Kubernetes terms.\n- Always give the address of the preview and say when it ends.\n- Do not change a blueprint. Say which developer to ask.' },
  { ...blank, name: 'Reviewer', description: 'Reads, and changes nothing.', team_context: '- Only read. Do not deploy, change, stop or delete anything, even when it looks harmless.',
    skills: ['veyra-deploy', 'veyra-onboard', 'veyra-preview', 'veyra-terraform', 'veyra-policy-token'].map((skill_name) => ({ skill_name, mode: 'disable' })) },
]

/** Policies to start from, for a project if there is one. */
export const policies = (project: string): Record<string, string> => ({
  'Only look at one project': `default allow := false

project := "${project}"

allow if {
	input.request.method == "GET"
	input.veyra_metadata.project_id == project
}
`,
  'Look, and redeploy previews of one project': `default allow := false

project := "${project}"

allow if {
	input.request.method == "GET"
	input.veyra_metadata.project_id == project
}

# Environments of branches and pull requests, never one that somebody named.
allow if {
	input.request.method == "POST"
	input.request.path[0] == "environments"
	input.request.path[2] in {"deploy", "retry", "restart"}
	input.veyra_metadata.project_id == project
	input.veyra_metadata.environment_source in {"branch", "pull_request"}
}
`,
  'Everything in one project, except deleting': `default allow := false

project := "${project}"

allow if {
	input.request.method != "DELETE"
	input.request.path != ["ci", "environments", "cleanup"]
	input.veyra_metadata.project_id == project
}

# Finding the project and its environments. This shows what the role can see.
allow if {
	input.request.method == "GET"
	input.request.path[0] in {"organizations", "projects", "environments"}
}
`,
})

/** A rough count: four characters to a token. */
export const tokens = (n: number) => (n >= 1000 ? `${(n / 1000).toFixed(1)}k` : `${n}`)
