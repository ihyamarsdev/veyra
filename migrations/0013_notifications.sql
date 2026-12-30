-- Where an organization wants to hear about its environments and clusters.
create table notification_channels (
    id uuid primary key default gen_random_uuid(),
    organization_id uuid not null references organizations on delete cascade,
    name text not null,
    kind text not null check (kind in ('slack', 'webhook')),
    -- Whoever has a Slack webhook address can post there, so it is kept like a password.
    url_encrypted text not null,
    host text not null,
    -- Signs what a webhook receives.
    secret_encrypted text,
    events text[] not null,
    created_at timestamptz not null default now(),
    delivered_at timestamptz,
    -- Why the newest delivery failed; empty once one works again.
    problem text
);
create index on notification_channels (organization_id);
-- Whether people were told that the cluster is away.
alter table clusters add told_away boolean not null default false;
