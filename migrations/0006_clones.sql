-- Environments made from a blueprint (PRD 2.3, chapters 30, 33 and 35).
alter table environments
    add column blueprint_version_id uuid references blueprint_versions,
    -- The version's services with this environment's overrides. Never contains a secret value.
    add column spec jsonb,
    -- Images by digest of the last deployment, for jobs that run before a delete.
    add column images jsonb,
    drop constraint environments_status_check,
    add check (status in (
        'created', 'pending', 'waiting_capacity', 'provisioning', 'building', 'deploying', 'ready', 'updating', 'expired',
        'deleting', 'deleted', 'provision_failed', 'build_failed', 'deploy_failed', 'health_check_failed'));
create index on environments (blueprint_version_id);

-- Made once per environment: database passwords, generated values and secret overrides.
create table environment_secrets (
    environment_id uuid not null references environments on delete cascade,
    service text not null,
    key text not null,
    value_encrypted text not null,
    primary key (environment_id, service, key)
);

-- Hostnames in use anywhere in this installation. A row goes when its route is proven gone.
create table domains (
    hostname text primary key,
    environment_id uuid not null references environments on delete cascade,
    service text not null,
    unique (environment_id, service)
);

-- Read-only access to one Doppler config, used by blueprints of the project.
create table secret_connections (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null,
    project_id uuid not null,
    name text not null,
    token_encrypted text not null,
    created_at timestamptz not null default now(),
    unique (project_id, name),
    foreign key (organization_id, project_id) references projects (organization_id, id) on delete cascade
);
