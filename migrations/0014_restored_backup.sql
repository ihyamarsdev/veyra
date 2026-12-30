-- An environment the agent runs in a namespace without Veyra knowing it, as after restoring a backup.
alter table namespace_slots
    add held_by uuid,
    add held_generation bigint;
