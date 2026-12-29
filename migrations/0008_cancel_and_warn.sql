alter table deployments drop constraint deployments_status_check,
    add check (status in ('pending', 'running', 'succeeded', 'failed', 'superseded', 'cancelled'));

-- The end that people were warned of. Another end is worth another warning.
alter table environments add column warned_of timestamptz;
