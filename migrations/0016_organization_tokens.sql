-- For tools that manage an organization's projects, such as Terraform. They belong to nobody in particular.
create table organization_tokens (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null references organizations on delete cascade,
    name text not null,
    token_hash text not null unique,
    permissions text[] not null,
    expires_at timestamptz not null,
    revoked_at timestamptz,
    last_used_at timestamptz,
    created_at timestamptz not null default now()
);
create index on organization_tokens (organization_id);
