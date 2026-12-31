create table audit_export_config (
    only_row boolean primary key default true check (only_row),
    enabled boolean not null default false
);
insert into audit_export_config default values;

create table audit_export_events (
    id uuid primary key default gen_random_uuid(),
    audit_log_id bigint not null unique,
    occurred_at timestamptz not null,
    organization_id uuid,
    actor text not null,
    action text not null,
    resource_type text not null,
    resource_id text not null,
    alert boolean not null,
    attempts integer not null default 0,
    next_attempt_at timestamptz not null default now(),
    delivered_at timestamptz,
    last_error text
);
create index audit_export_pending on audit_export_events (next_attempt_at, occurred_at, id) where delivered_at is null;
create index audit_export_retention on audit_export_events (delivered_at) where delivered_at is not null;

create function queue_audit_export() returns trigger language plpgsql security definer set search_path = pg_catalog, public, pg_temp as $$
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
                or new.action like 'project.secret_connection.%');
    end if;
    return new;
end;
$$;
revoke execute on function queue_audit_export() from public;
create trigger audit_export_enqueue after insert on audit_logs for each row execute function queue_audit_export();
