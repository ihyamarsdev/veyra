-- What a namespace allows, in thousandths of a CPU and in bytes, as its agent reports it. Null if not known.
alter table namespace_slots
    add requests_cpu bigint,
    add requests_memory bigint,
    add limits_cpu bigint,
    add limits_memory bigint;
-- What was asked for in Veyra; null for the same as the installed ones.
alter table cluster_namespaces
    add quota jsonb,
    -- Set until the cluster has it.
    add quota_changed_at timestamptz;
