-- Environment templates (PRD 2.3, chapter 29). A blueprint is edited as a draft; publishing copies
-- the draft into a version, which never changes again.
create table blueprints (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null,
    project_id uuid not null,
    -- The application whose branches and pull requests its environments belong to.
    application_id uuid not null,
    slug text not null,
    name text not null,
    draft jsonb not null,
    -- Grows with every save, so two editors cannot overwrite each other unseen.
    draft_revision int not null default 1,
    latest_version int not null default 0,
    deleted_at timestamptz,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    unique (organization_id, project_id, id),
    foreign key (organization_id, project_id, application_id)
        references applications (organization_id, project_id, id) on delete cascade
);
create unique index on blueprints (project_id, slug) where deleted_at is null;
create index on blueprints (application_id) where deleted_at is null;

create table blueprint_versions (
    id uuid primary key default gen_random_uuid(),
    blueprint_id uuid not null references blueprints on delete cascade,
    version int not null,
    spec jsonb not null,
    note text not null default '',
    created_by text not null,
    created_at timestamptz not null default now(),
    unique (blueprint_id, version)
);
create function refuse_change() returns trigger language plpgsql as $$
begin
    raise exception '% rows never change', tg_table_name;
end $$;
create trigger immutable before update on blueprint_versions for each row execute function refuse_change();

alter table projects
    add column default_blueprint_id uuid,
    add foreign key (organization_id, id, default_blueprint_id) references blueprints (organization_id, project_id, id);

-- Existing organizations keep their copies of the default roles; give those the new permissions.
insert into role_permissions (role_id, permission)
select r.id, p from roles r
cross join unnest(array['blueprint.read', 'blueprint.create', 'blueprint.update', 'blueprint.clone', 'blueprint.delete']) p
where r.builtin and (r.name in ('Owner', 'Admin', 'Platform Engineer')
    or (r.name = 'Developer' and p <> 'blueprint.delete')
    or (r.name in ('QA Engineer', 'Viewer') and p = 'blueprint.read'))
on conflict do nothing;
