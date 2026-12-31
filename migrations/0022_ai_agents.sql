-- What AI agents may do through the MCP server: nothing, look, or also change things.
alter table organizations add column agent_access text not null default 'read' check (agent_access in ('off', 'read', 'write'));

-- Agents that a person let in through OAuth. Anyone may register a client; it can do nothing until a person approves it.
create table oauth_clients (
    id uuid primary key default gen_random_uuid(),
    name text not null,
    redirect_uris text[] not null,
    used_at timestamptz,
    created_at timestamptz not null default now()
);
create table oauth_codes (
    code_hash text primary key,
    client_id uuid not null references oauth_clients on delete cascade,
    user_id uuid not null references users on delete cascade,
    redirect_uri text not null,
    challenge text not null,
    write boolean not null,
    expires_at timestamptz not null
);
create table oauth_grants (
    id uuid primary key default gen_random_uuid(),
    client_id uuid not null references oauth_clients on delete cascade,
    user_id uuid not null references users on delete cascade,
    name text not null,
    write boolean not null,
    access_hash text not null unique,
    access_expires_at timestamptz not null,
    refresh_hash text not null unique,
    -- Using this one again means that someone else has a copy.
    old_refresh_hash text unique,
    refreshed_at timestamptz not null default now(),
    expires_at timestamptz not null,
    last_used_at timestamptz,
    created_at timestamptz not null default now()
);
create index on oauth_grants (user_id);

-- Tokens for agents. The policy judges every request, and the role bounds what it can allow.
create table policy_tokens (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null references organizations on delete cascade,
    role_id uuid not null,
    name text not null,
    description text not null default '',
    policy text not null,
    token_hash text not null unique,
    created_by text not null,
    expires_at timestamptz not null,
    last_used_at timestamptz,
    created_at timestamptz not null default now(),
    unique (organization_id, name),
    foreign key (organization_id, role_id) references roles (organization_id, id) on delete cascade
);

create table skill_presets (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null references organizations on delete cascade,
    name text not null,
    description text not null default '',
    base text not null check (base in ('full', 'lean', 'none')),
    is_template boolean not null default false,
    team_context text not null default '',
    skills jsonb not null default '[]',
    revision integer not null default 1,
    created_by text not null,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    unique (organization_id, name),
    unique (organization_id, id)
);
-- With neither a role nor a person, it is the organization's default.
create table skill_preset_assignments (
    organization_id uuid not null,
    preset_id uuid not null,
    role_id uuid,
    user_id uuid,
    check (num_nonnulls(role_id, user_id) <= 1),
    unique nulls not distinct (organization_id, role_id, user_id),
    foreign key (organization_id, preset_id) references skill_presets (organization_id, id) on delete cascade,
    foreign key (organization_id, role_id) references roles (organization_id, id) on delete cascade,
    foreign key (organization_id, user_id) references organization_members (organization_id, user_id) on delete cascade
);
create index on skill_preset_assignments (preset_id);
-- Outlives its preset, so that what an agent was once told can be looked up.
create table skill_preset_revisions (
    id bigint generated always as identity primary key,
    organization_id uuid not null references organizations on delete cascade,
    preset_id uuid not null,
    revision integer not null,
    action text not null check (action in ('create', 'update', 'delete')),
    state jsonb not null,
    actor text not null,
    created_at timestamptz not null default now()
);
create index on skill_preset_revisions (organization_id, id);

create table agent_activity (
    id bigint generated always as identity primary key,
    organization_id uuid not null references organizations on delete cascade,
    actor text not null,
    user_id uuid,
    policy_token_id uuid,
    source text not null check (source in ('mcp', 'skill', 'policy')),
    skill text,
    action text not null,
    denied boolean not null,
    status integer not null,
    message text not null default '',
    project_id uuid,
    environment_id uuid,
    target text not null default '',
    created_at timestamptz not null default now()
);
create index on agent_activity (organization_id, id);
create index on agent_activity (organization_id, created_at);

create or replace function purge_expired() returns void language sql security definer
set search_path = pg_catalog, public, pg_temp as $$
    delete from user_sessions where expires_at < now();
    delete from ci_sessions where expires_at < now();
    delete from user_tokens where expires_at < now();
    delete from sign_in_failures where since < now() - interval '15 minutes';
    delete from device_logins where expires_at < now();
    delete from idempotency_keys where created_at < now() - interval '1 day';
    delete from agent_operations where created_at < now() - interval '30 days';
    delete from enrollment_tokens where expires_at < now() - interval '30 days';
    delete from webhook_deliveries where received_at < now() - interval '30 days';
    delete from jobs where status in ('done', 'failed') and finished_at < now() - interval '7 days';
    delete from audit_export_events where delivered_at < now() - interval '7 days';
    delete from oauth_codes where expires_at < now();
    delete from oauth_grants where expires_at < now();
    delete from oauth_clients where coalesce(used_at + interval '180 days', created_at + interval '1 day') < now();
    delete from agent_activity where created_at < now() - interval '90 days';
$$;

create or replace function queue_audit_export() returns trigger language plpgsql security definer set search_path = pg_catalog, public, pg_temp as $$
begin
    if exists (select 1 from audit_export_config where only_row and enabled) then
        insert into audit_export_events (audit_log_id, occurred_at, organization_id, actor, action, resource_type, resource_id, alert)
        values (new.id, new.created_at, new.organization_id, new.actor,
                new.action,
                new.resource_type, new.resource_id,
                new.action like 'cluster.%' or new.action like 'session.%' or new.action like 'second_factor.%'
                or new.action like 'password.%' or new.action like 'terminal.%' or new.action = 'access.refuse'
                or new.action like 'role.%' or new.action like 'member.%' or new.action like 'team.%'
                or new.action like 'organization.%' or new.action like 'organization_token.%'
                or new.action like 'api_credential.%' or new.action like 'ci_policy.%'
                or new.action like 'integration.%' or new.action like 'registry.%'
                or new.action like 'project.secret_connection.%'
                or new.action like 'policy_token.%' or new.action like 'skill_preset.%' or new.action like 'connection.%');
    end if;
    return new;
end;
$$;
