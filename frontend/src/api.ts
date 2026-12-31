import type { Spec } from './spec'
import { useMutation, useQueries, useQuery, useQueryClient } from '@tanstack/react-query'

export type Grant = { organization_id: string; scope_type: string; scope_id: string; permissions: string[] }
export type Me = { id: string; name: string; has_password: boolean; second_factor: boolean; grants: Grant[] }
export type Org = { id: string; slug: string; name: string; policy: object; agent_access: 'off' | 'read' | 'write' }
export type Project = { id: string; organization_id: string; cluster_id: string | null; slug: string; name: string; policy: object; default_blueprint_id: string | null }
export type Application = {
  id: string; organization_id: string; project_id: string; slug: string; name: string; repository: string
  default_branch: string; build: object; deploy: object; preview_domain: string | null; policy: object
}
export type Environment = {
  id: string; organization_id: string; project_id: string; application_id: string; name: string; source_type: string
  source_branch: string; source_commit_sha: string | null; pull_request_number: number | null; github_repository: string
  namespace: string; preview_url: string; status: string; status_message: string | null; created_by: string
  created_at: string; expires_at: string; spec: Spec | null; images: Record<string, string> | null
}
/** Live state of a service: a word, or why it failed. */
export type Rollout = 'missing' | 'progressing' | 'ready' | 'scheduled' | 'running' | 'succeeded' | { failed: string }
export type Step = { stage: string; service: string; status: 'pending' | 'running' | 'succeeded' | 'failed' | 'skipped' | 'cancelled'; message: string; started_at: string | null; finished_at: string | null }
/** A job run on its own, outside a deployment. */
export type JobRun = { job: string; status: 'running' | 'succeeded' | 'failed'; message: string; started_at: string; finished_at: string | null }
export type Device = { id: string; name: string; expires_at: string; last_used_at: string | null }
/** Where notifications go. `problem` says why the newest did not arrive. */
export type Channel = { id: string; name: string; kind: 'slack' | 'webhook'; host: string; events: string[]; delivered_at: string | null; problem: string | null }
/** A browser the person is signed in with. */
export type Session = { id: string; address: string; user_agent: string; created_at: string; last_used_at: string; current: boolean }
export type SecretConnection = { name: string; created_at: string }
export type Deployment = {
  id: string; number: number; commit_sha: string | null; image: string | null; status: string; trigger: string
  created_by: string; error: string | null; created_at: string; finished_at: string | null; build_started_at: string | null
}
export type Event = { id: number; kind: string; from_status: string | null; to_status: string | null; message: string; created_at: string }
export type Variable = { key: string; value: string | null; secret: boolean }
export type Cluster = {
  id: string; organization_id: string; ingress_class: string; tls_cluster_issuer: string | null; name: string; api_server: string; preview_domain: string; status: string; status_message: string | null
  kubernetes_version: string | null; last_checked_at: string | null; capacity: { nodes: unknown[] } | null
  mode: 'direct' | 'agent'; region: string | null; registry_id: string | null; agent_version: string | null; last_heartbeat_at: string | null
  draining_at: string | null; verified_at: string | null; checks: Check[]
}
export type Check = { name: string; verdict: 'PASS' | 'WARN' | 'FAIL' | 'UNKNOWN'; message: string; remedy: string }
/** An AWS role through which Veyra reads image metadata in ECR. */
export type Registry = { id: string; role_arn: string; account_id: string; region: string; external_id: string; repositories: string[]; status: 'pending' | 'verified' | 'failed'; checks: Check[]; verified_at: string | null }
/** What a namespace allows, as Kubernetes names it. */
export type Quota = Record<'requests.cpu' | 'requests.memory' | 'limits.cpu' | 'limits.memory', string>
export type ClusterHealth = {
  online: boolean; enrolled: boolean; renewing: boolean; token_expires_at: string | null; cluster: Cluster
  /** Set if namespaces can be added from here. */
  provision: { prefix: string; max: number; quota?: { normal: Quota; max: Quota } | null } | null
  slots: { namespace: string; usable: boolean; problem: string | null; quarantined_at: string | null; stranger: boolean; environment_id: string | null; environment_name: string | null; managed: boolean; adding: boolean; removing: boolean; quota: { requests_cpu: number | null; requests_memory: number | null; limits_cpu: number | null; limits_memory: number | null } | null; own_quota: boolean; changing: boolean }[]
}
export type ClusterProject = { project_id: string; project_name: string }
export type Blueprint = {
  id: string; organization_id: string; project_id: string; application_id: string; slug: string; name: string
  draft: Spec; draft_revision: number; latest_version: number; updated_at: string
}
export type BlueprintVersion = { version: number; spec: Spec; note: string; created_by: string; created_at: string }
export type Finding = { severity: 'error' | 'warning'; path: string; message: string }
export type Member = { user_id: string; email: string; name: string; active: boolean; second_factor: boolean }
export type Team = { id: string; name: string }
export type Role = { id: string; name: string; description: string; builtin: boolean; parent_role_id: string | null; permissions: string[] }
export type Assignment = { id: string; role_id: string; user_id: string | null; team_id: string | null; scope_type: string; scope_id: string }
export type AuditLog = { id: number; actor: string; action: string; resource_type: string; resource_id: string; metadata: object; created_at: string }
export type TrustPolicy = { id: string; application_id: string | null; repository: string; branches: string[]; workflows: string[]; permissions: string[]; max_ttl: string | null }
export type Credential = { id: string; name: string; permissions: string[]; expires_at: string; revoked_at: string | null; last_used_at: string | null }
/** An agent the person let in through the MCP server. */
export type Connection = { id: string; name: string; write: boolean; created_at: string; expires_at: string; last_used_at: string | null }
export type PolicyToken = { id: string; role_id: string; name: string; description: string; policy: string; created_by: string; expires_at: string; last_used_at: string | null }
export type Base = 'full' | 'lean' | 'none'
export type SkillMode = 'disable' | 'overlay' | 'replace' | 'add'
export type SkillEntry = { skill_name: string; mode: SkillMode; description?: string | null; content?: string | null }
export type PresetText = { name: string; description: string; base: Base; is_template: boolean; team_context: string; skills: SkillEntry[] }
export type Assigned = { everyone: boolean; roles: string[]; members: string[] }
export type SkillPreset = PresetText & { id: string; assigned: Assigned; revision: number; updated_at: string }
export type PresetRevision = { id: number; revision: number; action: 'create' | 'update' | 'delete'; state: { preset: PresetText; assigned: Assigned }; actor: string; created_at: string }
export type PublishedSkill = { name: string; description: string; content: string }
export type Manifest = { preset: { id: string; name: string; revision: number } | null; base: Base; skills: { name: string; description: string; mode: SkillMode | null; tokens: number }[] }
/** Something an agent did, or was refused. */
export type AgentAction = { id: number; actor: string; source: 'mcp' | 'skill' | 'policy'; skill: string | null; action: string; denied: boolean; status: number; message: string; environment_id: string | null; target: string; created_at: string }
/** Where a text of a preset has to change before it can be saved. */
export type TextFinding = { rule: string; location: string; line: number; reason: string }
export type Integration = { id: string; account: string; created_at: string }

export class ApiError extends Error {
  constructor(public status: number, message: string, public findings: TextFinding[] = []) { super(message.charAt(0).toUpperCase() + message.slice(1)) }
}

export async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  const r = await fetch(`/api/v1${path}`, {
    method,
    headers: body === undefined ? {} : { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  const text = await r.text()
  let data: any = text
  try { data = JSON.parse(text) } catch { /* plain text, such as a build log */ }
  if (!r.ok) throw new ApiError(r.status, data?.error?.message ?? (text || `The server answered ${r.status}`), data?.error?.findings)
  return data
}

/** `refresh` polls every so many seconds. A null path waits. */
export const useGet = <T,>(path: string | null, refresh?: number) =>
  useQuery<T, ApiError>({ queryKey: [path], queryFn: () => call<T>('GET', path!), enabled: path !== null, refetchInterval: refresh && refresh * 1000 })

/** Runs a change, then refreshes what is on screen. */
export function useAct<R = unknown>() {
  const client = useQueryClient()
  return useMutation<R, ApiError, [method: string, path: string, body?: unknown]>({
    mutationFn: ([method, path, body]) => call<R>(method, path, body),
    // Not awaited: the refresh may remove the very button that is still waiting to report success.
    onSuccess: () => { void client.invalidateQueries() },
  })
}

export type Target = { organization_id: string; project_id?: string; application_id?: string; id?: string }

/** Mirrors the server's rule only to hide what would be refused; the server decides. */
export function can(me: Me, permission: string, t: Target) {
  const at: Record<string, string | undefined> = {
    organization: t.organization_id, project: t.project_id, application: t.application_id, environment: t.id,
  }
  return me.grants.some((g) => g.organization_id === t.organization_id && at[g.scope_type] === g.scope_id && g.permissions.includes(permission))
}

/** Blueprints of every project the person can see. */
export function useBlueprints(projects: Project[]) {
  return useQueries({
    queries: projects.map((p) => ({ queryKey: [`/projects/${p.id}/blueprints`], queryFn: () => call<Blueprint[]>('GET', `/projects/${p.id}/blueprints`) })),
    combine: (all) => ({ data: all.flatMap((q) => q.data ?? []), loading: all.some((q) => q.isPending), error: (all.find((q) => q.error)?.error ?? null) as ApiError | null }),
  })
}

/** Every project and application the person can see, for showing names instead of ids. */
export function useCatalog(org: string) {
  const projects = useGet<Project[]>(`/projects?organization_id=${org}`)
  const apps = useQueries({
    queries: (projects.data ?? []).map((p) => ({ queryKey: [`/projects/${p.id}/applications`], queryFn: () => call<Application[]>('GET', `/projects/${p.id}/applications`) })),
    combine: (all) => ({ data: all.flatMap((q) => q.data ?? []), loading: all.some((q) => q.isPending) }),
  })
  return { projects: projects.data ?? [], apps: apps.data, loading: projects.isPending || apps.loading, error: projects.error }
}
