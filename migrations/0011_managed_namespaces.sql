-- Namespaces of a pool that were asked for in Veyra rather than installed with the agent.
create table cluster_namespaces (
    cluster_id uuid not null references clusters on delete cascade,
    namespace text not null,
    -- Whether the cluster has it; until then it is being made.
    ready_at timestamptz,
    -- Set while it is being deleted. Its slot is set aside for as long.
    removing_at timestamptz,
    problem text,
    created_by text not null,
    created_at timestamptz not null default now(),
    primary key (cluster_id, namespace)
);

insert into role_permissions (role_id, permission)
select r.id, 'cluster.namespaces.manage' from roles r where r.builtin and r.name in ('Owner', 'Admin', 'Platform Engineer')
on conflict do nothing;
