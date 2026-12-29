-- Variables of a whole organization, or of one project in it (PRD 2.3, 33.2). An application's own win.
create table shared_variables (
    organization_id uuid not null references organizations on delete cascade,
    project_id uuid,
    key text not null,
    value_encrypted text not null,
    secret boolean not null,
    unique nulls not distinct (organization_id, project_id, key),
    foreign key (organization_id, project_id) references projects (organization_id, id) on delete cascade
);
