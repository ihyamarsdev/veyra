-- Pipelines and people at a terminal (PRD 2.3, chapters 10, 11, 14 and 38).
alter table environments
    drop constraint environments_status_check,
    add check (status in (
        'created', 'pending', 'waiting_capacity', 'provisioning', 'building', 'deploying', 'ready', 'updating', 'stopping', 'stopped',
        'expired', 'deleting', 'deleted', 'provision_failed', 'build_failed', 'deploy_failed', 'health_check_failed'));

insert into role_permissions (role_id, permission)
select r.id, p from roles r cross join unnest(array['environment.start', 'environment.stop']) p
where r.builtin and r.name in ('Owner', 'Admin', 'Platform Engineer', 'Developer')
on conflict do nothing;

-- Pull requests are deployed by CI from now on, so webhooks no longer do it unasked. Organizations
-- that exist keep what they are used to.
update organizations set policy = jsonb_set(
        jsonb_set(policy, '{triggers}', coalesce(nullif(policy -> 'triggers', 'null'), '{}')), '{triggers,pull_request}', '{"enabled": true}')
where coalesce(policy #> '{triggers,pull_request}', 'null') = 'null';

-- Lets a person's own tools act as them. Only hashes are kept.
create table user_tokens (
    id uuid primary key default gen_random_uuid(),
    user_id uuid not null references users on delete cascade,
    token_hash text not null unique,
    name text not null,
    created_at timestamptz not null default now(),
    expires_at timestamptz not null,
    last_used_at timestamptz
);
create index on user_tokens (user_id);
-- A terminal waiting for its person to approve it in the browser.
create table device_logins (
    device_hash text primary key,
    user_code text not null unique,
    name text not null,
    user_id uuid references users on delete cascade,
    expires_at timestamptz not null
);

-- The application meant when a request names only the project.
create function primary_application(project uuid) returns uuid language sql stable as $$
    select coalesce(
        (select b.application_id from projects p join blueprints b on b.id = p.default_blueprint_id where p.id = project),
        (select (array_agg(id))[1] from applications where project_id = project and deleted_at is null having count(*) = 1))
$$;
