-- Run after migrations as the database owner (or a role allowed to grant these).
-- Re-run after every upgrade; this file is also embedded by `veyra-api migrate --grant`.
-- No role creation or password management belongs here.

GRANT USAGE ON SCHEMA public TO veyra_api, veyra_worker, veyra_scheduler;
GRANT EXECUTE ON FUNCTION purge_expired() TO veyra_scheduler;
GRANT SELECT ON platform, _sqlx_migrations TO veyra_api, veyra_worker, veyra_scheduler;
GRANT INSERT ON audit_logs TO veyra_api, veyra_worker, veyra_scheduler;
GRANT SELECT ON audit_logs TO veyra_api;

-- The API serves user, agent, and CI traffic. It owns no schema objects and
-- cannot alter schema or read/write the export outbox directly.
GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE
    users, user_identities, user_sessions, organizations,
    organization_members, teams, team_members, clusters, projects,
    applications, environments, environment_events, variables, deployments,
    deployment_logs, integrations, webhook_deliveries, ci_trust_policies,
    ci_sessions, api_credentials, idempotency_keys, roles, role_permissions,
    role_assignments, jobs, password_links, registry_connections,
    cluster_assignments, enrollment_tokens, agent_identities, namespace_slots,
    namespace_leases, agent_operations, blueprints, blueprint_versions,
    environment_secrets, domains, secret_connections, user_tokens,
    device_logins, shared_variables, cluster_namespaces, recovery_codes,
    sign_in_failures, notification_channels, organization_tokens,
    oauth_clients, oauth_codes, oauth_grants, policy_tokens,
    skill_presets, skill_preset_assignments
TO veyra_api;
-- History that the API adds to and cannot rewrite.
GRANT SELECT, INSERT ON skill_preset_revisions, agent_activity TO veyra_api;

-- Workers consume queued work and update deployment/agent state. Read-only
-- access to configuration and identity data is needed to execute that work.
GRANT SELECT ON TABLE
    organizations, projects, applications, variables, integrations, registry_connections,
    cluster_assignments, blueprints, blueprint_versions, secret_connections, shared_variables,
    notification_channels
TO veyra_worker;
GRANT UPDATE (repository_id, repository) ON applications TO veyra_worker;
GRANT UPDATE (problem, delivered_at) ON notification_channels TO veyra_worker;
GRANT UPDATE (status, checks, verified_at) ON registry_connections TO veyra_worker;
GRANT SELECT, INSERT, UPDATE ON jobs, environments, deployments, deployment_logs, namespace_leases TO veyra_worker;
GRANT SELECT, INSERT ON environment_events TO veyra_worker;
GRANT SELECT, UPDATE ON clusters TO veyra_worker;
GRANT SELECT, UPDATE, DELETE ON namespace_slots, cluster_namespaces TO veyra_worker;
GRANT SELECT, INSERT, UPDATE, DELETE ON agent_operations, domains, environment_secrets TO veyra_worker;
GRANT SELECT, UPDATE ON audit_export_config TO veyra_worker;
GRANT SELECT, UPDATE (attempts, next_attempt_at, delivered_at, last_error) ON audit_export_events TO veyra_worker;

-- The scheduler only expires/reconciles environments and claims scheduled work.
GRANT SELECT ON TABLE
    organizations, clusters, projects, applications, cluster_assignments,
    namespace_slots, namespace_leases, cluster_namespaces
TO veyra_scheduler;
GRANT SELECT (id, organization_id, events) ON notification_channels TO veyra_scheduler;
GRANT UPDATE (scheduled_at) ON applications TO veyra_scheduler;
GRANT UPDATE (status, told_away) ON clusters TO veyra_scheduler;
GRANT SELECT, INSERT, UPDATE ON jobs, environments, deployments TO veyra_scheduler;
GRANT SELECT, INSERT ON environment_events TO veyra_scheduler;
GRANT SELECT, UPDATE ON agent_operations TO veyra_scheduler;

-- Assert the critical role boundary and the export worker access. This makes
-- an incomplete or accidentally broadened grant fail both psql and CLI runs.
DO $grants$
BEGIN
    IF has_table_privilege('veyra_api', 'audit_export_events', 'SELECT')
       OR has_table_privilege('veyra_api', 'audit_export_events', 'INSERT')
       OR NOT has_table_privilege('veyra_worker', 'audit_export_config', 'SELECT')
       OR NOT has_table_privilege('veyra_worker', 'audit_export_config', 'UPDATE')
       OR NOT has_table_privilege('veyra_worker', 'audit_export_events', 'SELECT')
       OR NOT has_column_privilege('veyra_worker', 'audit_export_events', 'delivered_at', 'UPDATE')
       OR has_column_privilege('veyra_worker', 'audit_export_events', 'action', 'UPDATE')
       OR has_table_privilege('veyra_scheduler', 'users', 'SELECT')
       OR has_table_privilege('veyra_worker', 'user_sessions', 'SELECT')
       OR has_table_privilege('veyra_api', 'audit_logs', 'DELETE, UPDATE')
       OR has_table_privilege('veyra_worker', 'audit_logs', 'DELETE, UPDATE')
       OR has_table_privilege('veyra_scheduler', 'audit_logs', 'DELETE, UPDATE')
       OR has_table_privilege('veyra_worker', 'audit_export_events', 'INSERT')
       OR has_table_privilege('veyra_worker', 'audit_export_events', 'DELETE')
       OR has_table_privilege('veyra_api', 'audit_export_config', 'SELECT')
       OR has_table_privilege('veyra_scheduler', 'audit_export_config', 'SELECT')
       OR has_table_privilege('veyra_scheduler', 'audit_export_events', 'SELECT')
       OR has_schema_privilege('veyra_api', 'public', 'CREATE')
       OR has_schema_privilege('veyra_worker', 'public', 'CREATE')
       OR has_schema_privilege('veyra_scheduler', 'public', 'CREATE') THEN
        RAISE EXCEPTION 'unexpected privileges of the runtime logins';
    END IF;
END
$grants$;
