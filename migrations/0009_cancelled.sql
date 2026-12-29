-- A deployment that was called off did not fail: what ran before still runs.
alter table environments drop constraint environments_status_check,
    add check (status in ('created', 'pending', 'waiting_capacity', 'provisioning', 'building', 'deploying', 'updating', 'ready', 'stopping', 'stopped',
        'expired', 'deleting', 'deleted', 'provision_failed', 'build_failed', 'deploy_failed', 'health_check_failed', 'cancelled'));
update environments set status = 'cancelled' where status = 'deploy_failed' and status_message like 'cancelled by %';
