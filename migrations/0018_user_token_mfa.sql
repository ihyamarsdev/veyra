alter table user_tokens add column mfa boolean not null default false;
-- What the browser that approved the code had, until the terminal collects its token.
alter table device_logins add column mfa boolean not null default false;
