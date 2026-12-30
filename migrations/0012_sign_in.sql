-- A second factor for passwords, sessions a person can look through, and limits per account.
alter table users
    add totp text,
    add totp_pending text,
    -- The last step whose code was used, so that no code works twice.
    add totp_step bigint not null default 0;
create table recovery_codes (
    user_id uuid not null references users on delete cascade,
    code_hash text not null,
    primary key (user_id, code_hash)
);
alter table user_sessions
    add id uuid not null default gen_random_uuid() unique,
    add address text not null default '',
    add user_agent text not null default '',
    add last_used_at timestamptz not null default now();
create index on user_sessions (user_id);
-- By address typed in, whether or not it has an account, so that the limit does not tell which exist.
create table sign_in_failures (
    email text primary key,
    failures integer not null,
    since timestamptz not null default now()
);
create index audit_refusals on audit_logs (organization_id, actor, created_at) where action = 'access.refuse';
