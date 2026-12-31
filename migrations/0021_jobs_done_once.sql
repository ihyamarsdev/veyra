-- Jobs marked `once` that ended well in the environment holding the lease, and so are not run again.
-- Kept here as the data they made lives in the namespace, and goes with it.
alter table namespace_leases add column jobs_done text[] not null default '{}';
