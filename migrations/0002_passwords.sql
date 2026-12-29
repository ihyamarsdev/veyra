alter table users add column password_hash text;

-- One-time links, for an invitation or a forgotten password. There is no mail server to send
-- them through, so an administrator passes them on.
create table password_links (
    token_hash text primary key,
    user_id uuid not null references users on delete cascade,
    expires_at timestamptz not null
);
create index on password_links (user_id);
