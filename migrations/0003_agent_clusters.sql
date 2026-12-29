-- Clusters reached through an agent that dials out (PRD 2.2, chapter 15).
create table registry_connections (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null references organizations on delete cascade,
    role_arn text not null,
    account_id text not null,
    region text not null,
    external_id text not null,
    -- Repositories images may come from.
    repositories text[] not null,
    status text not null default 'pending' check (status in ('pending', 'verified', 'failed')),
    checks jsonb not null default '[]',
    verified_at timestamptz,
    created_at timestamptz not null default now(),
    unique (organization_id, id),
    unique (organization_id, role_arn, region)
);

alter table clusters
    add column mode text not null default 'direct' check (mode in ('direct', 'agent')),
    add column region text,
    add column registry_id uuid,
    add column registration_key text,
    add column preview_scheme text not null default 'https' check (preview_scheme in ('http', 'https')),
    add column agent_version text,
    add column last_heartbeat_at timestamptz,
    add column draining_at timestamptz,
    -- What the agent says about itself, and the result of the last verification.
    add column report jsonb,
    add column checks jsonb not null default '[]',
    add column verified_at timestamptz,
    add column verified_fingerprint text,
    add foreign key (organization_id, registry_id) references registry_connections (organization_id, id),
    drop constraint clusters_status_check,
    add check (status in ('unknown', 'connected', 'unreachable', 'registered', 'deployed', 'disconnected'));
create unique index on clusters (organization_id, registration_key);
-- Two agents answering for one domain would fight over its routes.
create unique index on clusters (preview_domain) where mode = 'agent' and deleted_at is null;

create table cluster_assignments (
    organization_id uuid not null,
    cluster_id uuid not null,
    project_id uuid not null,
    created_at timestamptz not null default now(),
    primary key (cluster_id, project_id),
    foreign key (organization_id, cluster_id) references clusters (organization_id, id) on delete cascade,
    foreign key (organization_id, project_id) references projects (organization_id, id) on delete cascade
);

create table enrollment_tokens (
    token_hash text primary key,
    cluster_id uuid not null references clusters on delete cascade,
    expires_at timestamptz not null,
    used_at timestamptz,
    -- Lets the same agent repeat an enrollment whose answer got lost, and nobody else.
    used_by_hash text,
    created_at timestamptz not null default now()
);
create table agent_identities (
    credential_hash text primary key,
    cluster_id uuid not null unique references clusters on delete cascade,
    created_at timestamptz not null default now(),
    -- The one live connection; a newer one takes over.
    connection_id uuid
);

create table namespace_slots (
    cluster_id uuid not null references clusters on delete cascade,
    namespace text not null,
    uid text not null,
    usable boolean not null,
    problem text,
    -- Set when cleaning failed; an administrator decides when it may be used again.
    quarantined_at timestamptz,
    primary key (cluster_id, namespace)
);
create table namespace_leases (
    id uuid primary key default gen_random_uuid(),
    cluster_id uuid not null,
    namespace text not null,
    uid text not null,
    -- The environment, or a one-off id for a verification run.
    environment_id uuid not null,
    created_at timestamptz not null default now(),
    released_at timestamptz,
    foreign key (cluster_id, namespace) references namespace_slots on delete cascade
);
create unique index on namespace_leases (cluster_id, namespace) where released_at is null;
create index on namespace_leases (environment_id) where released_at is null;

create table agent_operations (
    id uuid primary key default gen_random_uuid(),
    cluster_id uuid not null references clusters on delete cascade,
    environment_id uuid not null,
    generation bigint not null,
    action text not null,
    -- Never contains variable values; they are added when the operation is sent.
    payload jsonb not null,
    status text not null default 'pending' check (status in ('pending', 'sent', 'acknowledged', 'done', 'cancelled')),
    sent_to uuid,
    outcome jsonb,
    correlation_id uuid not null,
    created_at timestamptz not null default now(),
    deadline timestamptz not null,
    finished_at timestamptz
);
create index on agent_operations (cluster_id, created_at) where status in ('pending', 'sent', 'acknowledged');
create index on agent_operations (environment_id);

alter table environments
    add column generation bigint not null default 0,
    drop constraint environments_cluster_id_namespace_key,
    drop constraint environments_status_check,
    add check (status in (
        'pending', 'waiting_capacity', 'provisioning', 'building', 'deploying', 'ready', 'updating', 'expired', 'deleting',
        'deleted', 'provision_failed', 'build_failed', 'deploy_failed', 'health_check_failed'));
-- Slots are used again later, so history may repeat a namespace; the living may not.
create unique index on environments (cluster_id, namespace) where deleted_at is null and namespace <> '';

-- An image digest named by CI, checked against the registry before use.
alter table deployments add column requested_digest text;
alter table user_sessions add column mfa boolean not null default false;

-- Existing organizations keep their copies of the default roles; give those the new permissions.
insert into role_permissions (role_id, permission)
select r.id, p from roles r
cross join unnest(array['cluster.use', 'cluster.register', 'cluster.pair', 'cluster.connect', 'cluster.assign',
    'cluster.disconnect', 'registry.verify']) p
where r.builtin and (r.name in ('Owner', 'Admin', 'Platform Engineer') or (r.name = 'Developer' and p = 'cluster.use'))
on conflict do nothing;
