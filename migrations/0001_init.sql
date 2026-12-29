-- One row: labels every namespace this installation owns, so two platforms can share a cluster.
create table platform (
    only_row boolean primary key default true check (only_row),
    id uuid not null default gen_random_uuid()
);
insert into platform default values;

-- Identity -------------------------------------------------------------------
create table users (
    id uuid primary key default gen_random_uuid(),
    email text not null unique check (email = lower(email)),
    name text not null default '',
    created_at timestamptz not null default now()
);
create table user_identities (
    issuer text not null,
    subject text not null,
    user_id uuid not null references users on delete cascade,
    primary key (issuer, subject)
);
create index on user_identities (user_id);
create table user_sessions (
    token_hash text primary key,
    user_id uuid not null references users on delete cascade,
    created_at timestamptz not null default now(),
    expires_at timestamptz not null
);

-- Organization ---------------------------------------------------------------
create table organizations (
    id uuid primary key default gen_random_uuid(),
    slug text not null unique,
    name text not null,
    policy jsonb not null default '{}',
    created_at timestamptz not null default now()
);
create table organization_members (
    organization_id uuid not null references organizations on delete cascade,
    user_id uuid not null references users on delete cascade,
    created_at timestamptz not null default now(),
    primary key (organization_id, user_id)
);
create index on organization_members (user_id);
create table teams (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null references organizations on delete cascade,
    name text not null,
    created_at timestamptz not null default now(),
    unique (organization_id, name),
    unique (organization_id, id)
);
-- The composite keys make a team member an organization member by construction.
create table team_members (
    organization_id uuid not null,
    team_id uuid not null,
    user_id uuid not null,
    primary key (team_id, user_id),
    foreign key (organization_id, team_id) references teams (organization_id, id) on delete cascade,
    foreign key (organization_id, user_id) references organization_members on delete cascade
);
create index on team_members (organization_id, user_id);

-- Infrastructure -------------------------------------------------------------
create table clusters (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null references organizations on delete cascade,
    name text not null,
    api_server text not null,
    ca_certificate text not null,
    token_encrypted text not null,
    ingress_class text not null,
    ingress_namespace text not null,
    preview_domain text not null,
    tls_cluster_issuer text,
    build_allowed_cidrs text[] not null default '{}',
    status text not null default 'unknown' check (status in ('unknown', 'connected', 'unreachable')),
    status_message text,
    kubernetes_version text,
    capacity jsonb,
    last_checked_at timestamptz,
    -- Kept after removal because old environments still refer to it.
    deleted_at timestamptz,
    created_at timestamptz not null default now(),
    unique (organization_id, id)
);
create unique index on clusters (organization_id, name) where deleted_at is null;

-- Projects and applications ---------------------------------------------------
create table projects (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null references organizations on delete cascade,
    cluster_id uuid,
    slug text not null,
    name text not null,
    policy jsonb not null default '{}',
    archived_at timestamptz,
    created_at timestamptz not null default now(),
    unique (organization_id, id),
    foreign key (organization_id, cluster_id) references clusters (organization_id, id)
);
create unique index on projects (organization_id, slug) where archived_at is null;
create table applications (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null,
    project_id uuid not null,
    cluster_id uuid,
    slug text not null,
    name text not null,
    git_provider text not null default 'github' check (git_provider in ('github')),
    repository text not null,
    repository_id bigint,
    default_branch text not null default 'main',
    build jsonb not null,
    deploy jsonb not null,
    registry_encrypted text,
    preview_domain text,
    policy jsonb not null default '{}',
    scheduled_at timestamptz,
    deleted_at timestamptz,
    created_at timestamptz not null default now(),
    unique (organization_id, project_id, id),
    foreign key (organization_id, project_id) references projects (organization_id, id) on delete cascade,
    foreign key (organization_id, cluster_id) references clusters (organization_id, id)
);
create unique index on applications (project_id, slug) where deleted_at is null;
create unique index on applications (organization_id, preview_domain) where deleted_at is null;
create index on applications (organization_id, lower(repository)) where deleted_at is null;

-- Environments ----------------------------------------------------------------
create table environments (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null,
    project_id uuid not null,
    application_id uuid not null,
    cluster_id uuid not null,
    name text not null,
    source_type text not null check (source_type in ('pull_request', 'branch', 'workflow', 'manual', 'scheduled')),
    source_ref text not null,
    source_branch text not null,
    source_commit_sha text,
    pull_request_number bigint,
    github_repository text not null,
    github_run_id bigint,
    github_run_attempt int,
    github_comment_id bigint,
    source_updated_at timestamptz,
    namespace text not null,
    hostname text not null,
    preview_url text not null,
    policy jsonb not null default '{}',
    status text not null default 'pending' check (status in (
        'pending', 'provisioning', 'building', 'deploying', 'ready', 'updating', 'expired', 'deleting', 'deleted',
        'provision_failed', 'build_failed', 'deploy_failed', 'health_check_failed')),
    status_message text,
    created_by text not null,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    expires_at timestamptz not null,
    deleted_at timestamptz,
    unique (cluster_id, namespace),
    foreign key (organization_id, project_id, application_id)
        references applications (organization_id, project_id, id) on delete cascade,
    foreign key (organization_id, cluster_id) references clusters (organization_id, id)
);
-- One live environment per source; an environment being torn down no longer holds its identity.
create unique index environments_source on environments (application_id, source_ref)
    where status not in ('expired', 'deleting', 'deleted');
create unique index environments_name on environments (application_id, name)
    where status not in ('expired', 'deleting', 'deleted');
create index on environments (application_id, source_branch) where deleted_at is null;
create index on environments (expires_at) where deleted_at is null;
create index on environments (status) where deleted_at is null;
create index on environments (organization_id, created_at);
create index on environments (cluster_id) where deleted_at is null;

create table environment_events (
    id bigint generated always as identity primary key,
    environment_id uuid not null references environments on delete cascade,
    kind text not null,
    from_status text,
    to_status text,
    message text not null default '',
    correlation_id uuid,
    created_at timestamptz not null default now()
);
create index on environment_events (environment_id, id);

create table variables (
    id uuid primary key default gen_random_uuid(),
    application_id uuid not null references applications on delete cascade,
    environment_id uuid references environments on delete cascade,
    key text not null,
    value_encrypted text not null,
    secret boolean not null,
    unique nulls not distinct (application_id, environment_id, key)
);

create table deployments (
    id uuid primary key default gen_random_uuid(),
    environment_id uuid not null references environments on delete cascade,
    number int not null,
    commit_sha text,
    image text,
    status text not null default 'pending' check (status in ('pending', 'running', 'succeeded', 'failed', 'superseded')),
    trigger text not null,
    -- The commit was named by the caller and must be checked against the branch.
    verify_commit boolean not null default false,
    created_by text not null,
    correlation_id uuid not null,
    error text,
    created_at timestamptz not null default now(),
    started_at timestamptz,
    build_started_at timestamptz,
    build_finished_at timestamptz,
    finished_at timestamptz,
    unique (environment_id, number)
);
create table deployment_logs (
    deployment_id uuid primary key references deployments on delete cascade,
    content text not null
);

-- Git provider and CI/CD --------------------------------------------------------
create table integrations (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null references organizations on delete cascade,
    provider text not null check (provider in ('github')),
    installation_id bigint not null,
    account text not null,
    created_at timestamptz not null default now(),
    unique (provider, installation_id)
);
create index on integrations (organization_id);
create table webhook_deliveries (
    provider text not null,
    delivery_id text not null,
    received_at timestamptz not null default now(),
    primary key (provider, delivery_id)
);
create table ci_trust_policies (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null,
    project_id uuid not null,
    application_id uuid,
    repository text not null,
    repository_id bigint,
    branches text[] not null,
    workflows text[] not null,
    events text[] not null,
    permissions text[] not null,
    max_ttl text,
    created_at timestamptz not null default now(),
    foreign key (organization_id, project_id) references projects (organization_id, id) on delete cascade,
    foreign key (organization_id, project_id, application_id)
        references applications (organization_id, project_id, id) on delete cascade
);
create index on ci_trust_policies (project_id);
create table ci_sessions (
    token_hash text primary key,
    trust_policy_id uuid not null references ci_trust_policies on delete cascade,
    claims jsonb not null,
    created_at timestamptz not null default now(),
    expires_at timestamptz not null
);
-- For CI systems without OIDC.
create table api_credentials (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null,
    project_id uuid not null,
    application_id uuid,
    name text not null,
    token_hash text not null unique,
    permissions text[] not null,
    expires_at timestamptz not null,
    revoked_at timestamptz,
    last_used_at timestamptz,
    created_at timestamptz not null default now(),
    foreign key (organization_id, project_id) references projects (organization_id, id) on delete cascade,
    foreign key (organization_id, project_id, application_id)
        references applications (organization_id, project_id, id) on delete cascade
);
create table idempotency_keys (
    principal text not null,
    key text not null,
    request_hash text not null,
    status int,
    response jsonb,
    created_at timestamptz not null default now(),
    primary key (principal, key)
);

-- RBAC ----------------------------------------------------------------------------
-- Every organization owns a copy of the default roles, so administrators can customize them.
create table roles (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null references organizations on delete cascade,
    name text not null,
    description text not null default '',
    builtin boolean not null default false,
    parent_role_id uuid,
    unique (organization_id, name),
    unique (organization_id, id),
    foreign key (organization_id, parent_role_id) references roles (organization_id, id)
);
create table role_permissions (
    role_id uuid not null references roles on delete cascade,
    permission text not null,
    primary key (role_id, permission)
);
create table role_assignments (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null references organizations on delete cascade,
    role_id uuid not null,
    user_id uuid,
    team_id uuid,
    scope_type text not null check (scope_type in ('organization', 'project', 'application', 'environment')),
    scope_id uuid not null,
    created_at timestamptz not null default now(),
    check (num_nonnulls(user_id, team_id) = 1),
    unique nulls not distinct (role_id, user_id, team_id, scope_type, scope_id),
    foreign key (organization_id, role_id) references roles (organization_id, id) on delete cascade,
    foreign key (organization_id, user_id) references organization_members on delete cascade,
    foreign key (organization_id, team_id) references teams (organization_id, id) on delete cascade
);
create index on role_assignments (organization_id, user_id);
create index on role_assignments (organization_id, team_id);

-- Audit: no foreign key, so history outlives what it describes.
create table audit_logs (
    id bigint generated always as identity primary key,
    organization_id uuid,
    actor text not null,
    action text not null,
    resource_type text not null,
    resource_id text not null,
    metadata jsonb not null default '{}',
    created_at timestamptz not null default now()
);
create index on audit_logs (organization_id, id desc);

-- Jobs ------------------------------------------------------------------------------
create table jobs (
    id uuid primary key default gen_random_uuid(),
    kind text not null,
    -- Jobs sharing a key never run at the same time.
    key text not null,
    payload jsonb not null default '{}',
    status text not null default 'queued' check (status in ('queued', 'running', 'done', 'failed')),
    attempts int not null default 0,
    max_attempts int not null default 5,
    run_at timestamptz not null default now(),
    locked_by uuid,
    locked_until timestamptz,
    last_error text,
    correlation_id uuid not null,
    trace_context jsonb not null default '{}',
    created_at timestamptz not null default now(),
    finished_at timestamptz
);
create unique index jobs_queued on jobs (kind, key) where status = 'queued';
create unique index jobs_running on jobs (key) where status = 'running';
create index on jobs (run_at) where status = 'queued';
