-- Housekeeping does not grant the scheduler access to live sessions or token hashes.
create function purge_expired() returns void language sql security definer
set search_path = pg_catalog, public, pg_temp as $$
    delete from user_sessions where expires_at < now();
    delete from ci_sessions where expires_at < now();
    delete from user_tokens where expires_at < now();
    delete from sign_in_failures where since < now() - interval '15 minutes';
    delete from device_logins where expires_at < now();
    delete from idempotency_keys where created_at < now() - interval '1 day';
    delete from agent_operations where created_at < now() - interval '30 days';
    delete from enrollment_tokens where expires_at < now() - interval '30 days';
    delete from webhook_deliveries where received_at < now() - interval '30 days';
    delete from jobs where status in ('done', 'failed') and finished_at < now() - interval '7 days';
    delete from audit_export_events where delivered_at < now() - interval '7 days';
$$;
revoke execute on function purge_expired() from public;
