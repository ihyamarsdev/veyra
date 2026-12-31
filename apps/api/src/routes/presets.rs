//! Skill presets: what an organization tells its members' coding agents. And the record of what agents did.
use crate::{
    App,
    error::Result,
    extract::Caller,
    guard::{self, About, Record},
    skills,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, types::Json as Db};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;
use veyra_auth::Kind;
use veyra_core::{
    Error,
    skills::{Base, Entry, Finding, Mode, Preset},
};
use veyra_database::audit;
use veyra_rbac::{self as rbac, Target};

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(get, update, remove))
        .routes(routes!(revisions))
        .routes(routes!(library))
        .routes(routes!(manifest))
        .routes(routes!(load))
        .routes(routes!(activity))
}

fn admin(caller: &Caller, organization: Uuid) -> Result<()> {
    caller.require(rbac::ORG_UPDATE, &Target::organization(organization))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
struct Assigned {
    /// To everyone who has none through a role or by name.
    #[serde(default)]
    everyone: bool,
    #[serde(default)]
    roles: Vec<Uuid>,
    #[serde(default)]
    members: Vec<Uuid>,
}

#[derive(FromRow)]
struct Row {
    id: Uuid,
    organization_id: Uuid,
    name: String,
    description: String,
    base: String,
    is_template: bool,
    team_context: String,
    skills: Db<Vec<Entry>>,
    revision: i32,
    created_by: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    everyone: bool,
    roles: Vec<Uuid>,
    members: Vec<Uuid>,
}

const SELECT: &str = "select p.*, coalesce(bool_or(a.organization_id is not null and a.role_id is null and a.user_id is null), false) as everyone,
        array_remove(array_agg(a.role_id), null) as roles, array_remove(array_agg(a.user_id), null) as members
    from skill_presets p left join skill_preset_assignments a on a.preset_id = p.id";

#[derive(Serialize, ToSchema)]
struct SkillPreset {
    id: Uuid,
    organization_id: Uuid,
    #[serde(flatten)]
    preset: Preset,
    assigned: Assigned,
    /// Goes up with every change. Send it back when changing the preset.
    revision: i32,
    created_by: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

fn base(name: &str) -> Base {
    match name {
        "lean" => Base::Lean,
        "none" => Base::None,
        _ => Base::Full,
    }
}

impl From<Row> for SkillPreset {
    fn from(r: Row) -> Self {
        let preset = Preset { name: r.name, description: r.description, base: base(&r.base), is_template: r.is_template, team_context: r.team_context, skills: r.skills.0 };
        let assigned = Assigned { everyone: r.everyone, roles: r.roles, members: r.members };
        Self { id: r.id, organization_id: r.organization_id, preset, assigned, revision: r.revision, created_by: r.created_by, created_at: r.created_at, updated_at: r.updated_at }
    }
}

async fn fetch(db: &mut PgConnection, id: Uuid) -> Result<SkillPreset> {
    let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} where p.id = $1 group by p.id"))).bind(id).fetch_optional(db).await?;
    Ok(row.ok_or(Error::NotFound("resource"))?.into())
}

#[utoipa::path(get, path = "/organizations/{id}/skill-presets", responses((status = 200, body = Vec<SkillPreset>)))]
async fn list(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<Vec<SkillPreset>>> {
    admin(&caller, id)?;
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} where p.organization_id = $1 group by p.id order by p.name"))).bind(id).fetch_all(app.db()).await?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

#[derive(Deserialize, ToSchema)]
struct PresetBody {
    #[serde(flatten)]
    preset: Preset,
    #[serde(default)]
    assigned: Assigned,
    /// The revision that was changed. Needed when there is one.
    revision: Option<i32>,
}

/// Texts that must be fixed before the preset can be saved.
fn findings(found: Vec<Finding>) -> Response {
    let message = found.first().map(|f| format!("{}, line {}: {}", f.location, f.line, f.reason)).unwrap_or_default();
    (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"error": {"code": "invalid", "message": message, "findings": found}}))).into_response()
}

/// Nothing, or the answer that says what is wrong.
fn check(app: &App, b: &PresetBody) -> Result<Option<Response>> {
    let names: Vec<&str> = skills::published().map(|s| s.name).collect();
    b.preset.validate(&names)?;
    if b.preset.is_template && (b.assigned.everyone || !b.assigned.roles.is_empty() || !b.assigned.members.is_empty()) {
        return Err(Error::invalid("a template applies to nobody: copy it to a preset of its own first").into());
    }
    let found = b.preset.inspect(&app.public_url);
    Ok(if found.is_empty() { None } else { Some(findings(found)) })
}

/// Each target has one preset at most, so that nobody has to guess which one counts.
async fn assign(db: &mut PgConnection, organization: Uuid, preset: Uuid, a: &Assigned) -> Result<()> {
    sqlx::query("delete from skill_preset_assignments where preset_id = $1").bind(preset).execute(&mut *db).await?;
    let targets = a.everyone.then_some((None, None)).into_iter().chain(a.roles.iter().map(|r| (Some(*r), None))).chain(a.members.iter().map(|m| (None, Some(*m))));
    for (role, member) in targets {
        let taken: Option<String> = sqlx::query_scalar(
            "select p.name from skill_preset_assignments a join skill_presets p on p.id = a.preset_id
             where a.organization_id = $1 and a.role_id is not distinct from $2 and a.user_id is not distinct from $3",
        )
        .bind(organization)
        .bind(role)
        .bind(member)
        .fetch_optional(&mut *db)
        .await?;
        if let Some(name) = taken {
            let who = match (role, member) {
                (Some(_), _) => "one of these roles",
                (_, Some(_)) => "one of these members",
                _ => "everyone",
            };
            return Err(Error::conflict(format!("{who} already has the preset '{name}'")).into());
        }
        sqlx::query("insert into skill_preset_assignments (organization_id, preset_id, role_id, user_id) values ($1, $2, $3, $4)")
            .bind(organization)
            .bind(preset)
            .bind(role)
            .bind(member)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

/// Keeps what the preset now is, whole, and names it in Activity.
async fn remember(db: &mut PgConnection, caller: &Caller, p: &SkillPreset, action: &str) -> Result<()> {
    let state = json!({"preset": p.preset, "assigned": p.assigned});
    sqlx::query("insert into skill_preset_revisions (organization_id, preset_id, revision, action, state, actor) values ($1, $2, $3, $4, $5, $6)")
        .bind(p.organization_id)
        .bind(p.id)
        .bind(p.revision)
        .bind(action)
        .bind(state)
        .bind(&caller.name)
        .execute(&mut *db)
        .await?;
    audit(db, p.organization_id, &caller.name, &format!("skill_preset.{action}"), ("skill_preset", p.id), json!({"name": p.preset.name, "revision": p.revision})).await?;
    Ok(())
}

/// Refuses texts that look like an attack on the agents that will read them, with `findings` that say where.
#[utoipa::path(post, path = "/organizations/{id}/skill-presets", responses((status = 201, body = SkillPreset)))]
async fn create(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<PresetBody>) -> Result<Response> {
    admin(&caller, id)?;
    if let Some(refused) = check(&app, &b)? {
        return Ok(refused);
    }
    let mut tx = app.db().begin().await?;
    let p = &b.preset;
    let new: Uuid = sqlx::query_scalar(
        "insert into skill_presets (organization_id, name, description, base, is_template, team_context, skills, created_by) values ($1, $2, $3, $4, $5, $6, $7, $8) returning id",
    )
    .bind(id)
    .bind(p.name.trim())
    .bind(&p.description)
    .bind(p.base.name())
    .bind(p.is_template)
    .bind(&p.team_context)
    .bind(Db(&p.skills))
    .bind(&caller.name)
    .fetch_one(&mut *tx)
    .await?;
    assign(&mut tx, id, new, &b.assigned).await?;
    let made = fetch(&mut tx, new).await?;
    remember(&mut tx, &caller, &made, "create").await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(made)).into_response())
}

#[utoipa::path(get, path = "/skill-presets/{id}", responses((status = 200, body = SkillPreset)))]
async fn get(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<Json<SkillPreset>> {
    let p = fetch(&mut *app.db().acquire().await?, id).await?;
    admin(&caller, p.organization_id)?;
    Ok(Json(p))
}

#[utoipa::path(put, path = "/skill-presets/{id}", responses((status = 200, body = SkillPreset)))]
async fn update(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Json(b): Json<PresetBody>) -> Result<Response> {
    let organization = fetch(&mut *app.db().acquire().await?, id).await?.organization_id;
    admin(&caller, organization)?;
    if let Some(refused) = check(&app, &b)? {
        return Ok(refused);
    }
    let mut tx = app.db().begin().await?;
    let p = &b.preset;
    let changed = sqlx::query(
        "update skill_presets set name = $3, description = $4, base = $5, is_template = $6, team_context = $7, skills = $8, revision = revision + 1, updated_at = now() where id = $1 and revision = $2",
    )
    .bind(id)
    .bind(b.revision.ok_or_else(|| Error::invalid("revision is missing"))?)
    .bind(p.name.trim())
    .bind(&p.description)
    .bind(p.base.name())
    .bind(p.is_template)
    .bind(&p.team_context)
    .bind(Db(&p.skills))
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(Error::conflict("someone else changed this preset in the meantime: load it again").into());
    }
    assign(&mut tx, organization, id, &b.assigned).await?;
    let now = fetch(&mut tx, id).await?;
    remember(&mut tx, &caller, &now, "update").await?;
    tx.commit().await?;
    Ok(Json(now).into_response())
}

#[utoipa::path(delete, path = "/skill-presets/{id}", responses((status = 204)))]
async fn remove(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let mut tx = app.db().begin().await?;
    let p = fetch(&mut tx, id).await?;
    admin(&caller, p.organization_id)?;
    sqlx::query("delete from skill_presets where id = $1").bind(id).execute(&mut *tx).await?;
    remember(&mut tx, &caller, &p, "delete").await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(FromRow, Serialize, ToSchema)]
struct PresetRevision {
    id: i64,
    preset_id: Uuid,
    revision: i32,
    /// `create`, `update` or `delete`.
    action: String,
    /// The whole preset as it was then, and whom it was for.
    #[schema(value_type = Object)]
    state: Value,
    actor: String,
    created_at: DateTime<Utc>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct OfPreset {
    preset_id: Option<Uuid>,
    /// Return entries older than this id.
    before: Option<i64>,
}

/// Newest first, 50 at a time. Presets that are gone are still in it.
#[utoipa::path(get, path = "/organizations/{id}/skill-preset-revisions", params(OfPreset), responses((status = 200, body = Vec<PresetRevision>)))]
async fn revisions(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Query(q): Query<OfPreset>) -> Result<Json<Vec<PresetRevision>>> {
    admin(&caller, id)?;
    let rows = sqlx::query_as(
        "select * from skill_preset_revisions where organization_id = $1 and ($2::uuid is null or preset_id = $2) and ($3::bigint is null or id < $3) order by id desc limit 50",
    );
    Ok(Json(rows.bind(id).bind(q.preset_id).bind(q.before).fetch_all(app.db()).await?))
}

#[derive(Serialize, ToSchema)]
struct PublishedSkill {
    name: &'static str,
    description: &'static str,
    content: &'static str,
}

/// The skills that Veyra publishes. The last one is the whole of a `lean` base.
#[utoipa::path(get, path = "/skills", responses((status = 200, body = Vec<PublishedSkill>)))]
async fn library(_: Caller) -> Json<Vec<PublishedSkill>> {
    let lean = skills::find(skills::LEAN);
    Json(skills::published().chain(lean).map(|s| PublishedSkill { name: s.name, description: s.description, content: s.content }).collect())
}

/// For whom to look, if not for the caller. Only an admin may.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct As {
    member: Option<Uuid>,
    role: Option<Uuid>,
}

/// The preset that counts: a member's own, else that of one of their roles, else everyone's.
async fn resolve(app: &App, caller: &Caller, organization: Uuid, who: &As) -> Result<Option<SkillPreset>> {
    if !caller.grants.0.iter().any(|g| g.organization_id == organization) {
        return Err(Error::NotFound("resource").into());
    }
    let (member, role) = match (who.member, who.role) {
        (None, None) => match caller.kind {
            Kind::User(id) => (Some(id), None),
            Kind::Agent(id) => (None, sqlx::query_scalar("select role_id from policy_tokens where id = $1").bind(id).fetch_optional(app.db()).await?),
            _ => (None, None),
        },
        (Some(_), Some(_)) => return Err(Error::invalid("give member or role, not both").into()),
        other => {
            admin(caller, organization)?;
            other
        }
    };
    let id: Option<Uuid> = sqlx::query_scalar(
        "select a.preset_id from skill_preset_assignments a left join roles r on r.id = a.role_id
         where a.organization_id = $1 and (
             a.user_id = $2
             or a.role_id = $3
             or a.role_id in (select ra.role_id from role_assignments ra where ra.organization_id = $1
                 and (ra.user_id = $2 or ra.team_id in (select team_id from team_members where organization_id = $1 and user_id = $2)))
             or (a.user_id is null and a.role_id is null))
         order by a.user_id is null, a.role_id is null, r.name limit 1",
    )
    .bind(organization)
    .bind(member)
    .bind(role)
    .fetch_optional(app.db())
    .await?;
    Ok(match id {
        Some(id) => Some(fetch(&mut *app.db().acquire().await?, id).await?),
        None => None,
    })
}

#[derive(Serialize, ToSchema)]
struct Active {
    id: Uuid,
    name: String,
    revision: i32,
}

#[derive(Serialize, ToSchema)]
struct Manifest {
    /// Absent: Veyra's skills as they are published.
    preset: Option<Active>,
    base: Base,
    skills: Vec<Offered>,
}

#[derive(Serialize, ToSchema)]
struct Offered {
    name: String,
    description: String,
    /// How the organization changed it. Absent if it did not.
    mode: Option<Mode>,
    /// About how much of a model's memory it takes.
    tokens: usize,
}

/// A rough count: four characters to a token.
fn tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// The whole text of a skill as an agent gets it, or nothing if it has none.
fn compose(p: Option<&SkillPreset>, name: &str) -> Option<(String, String, Option<Mode>)> {
    let preset = p.map(|p| &p.preset);
    let entry = preset.and_then(|p| p.skills.iter().find(|e| e.skill_name == name));
    let ours = match preset.map_or(Base::Full, |p| p.base) {
        Base::Full => skills::published().find(|s| s.name == name),
        // Whichever of our skills an agent asks for, the short one is the answer.
        Base::Lean if skills::find(name).is_some() => skills::find(skills::LEAN),
        Base::Lean | Base::None => None,
    };
    let own = |e: &Entry| e.content.clone().unwrap_or_default();
    let (description, mut content, mode) = match (entry, ours) {
        (Some(e), Some(s)) if e.mode == Mode::Overlay => {
            (s.description.to_owned(), format!("{}\n\n# Instructions of your organization\n\nThey add to the skill above. Where the two differ, these count.\n\n{}", s.content, own(e)), Some(e.mode))
        }
        (Some(e), _) if e.mode == Mode::Disable => return None,
        (Some(e), _) => (e.description.clone().unwrap_or_default(), own(e), Some(e.mode)),
        (None, Some(s)) => (s.description.to_owned(), s.content.to_owned(), None),
        (None, None) => return None,
    };
    if let Some(context) = preset.map(|p| p.team_context.trim()).filter(|c| !c.is_empty()) {
        content += &format!("\n\n# About this team\n\n{context}");
    }
    Some((description, content, mode))
}

/// The skills that the caller's agent has here, without their texts.
#[utoipa::path(get, path = "/organizations/{id}/skills", params(As), responses((status = 200, body = Manifest)))]
async fn manifest(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Query(who): Query<As>) -> Result<Json<Manifest>> {
    let p = resolve(&app, &caller, id, &who).await?;
    let base = p.as_ref().map_or(Base::Full, |p| p.preset.base);
    let ours: Vec<&str> = match base {
        Base::Full => skills::published().map(|s| s.name).collect(),
        Base::Lean => vec![skills::LEAN],
        Base::None => vec![],
    };
    let added = p.iter().flat_map(|p| &p.preset.skills).filter(|e| e.mode == Mode::Add).map(|e| e.skill_name.as_str());
    let skills = ours
        .into_iter()
        .chain(added)
        .filter_map(|name| compose(p.as_ref(), name).map(|(description, content, mode)| Offered { name: name.into(), description, mode, tokens: tokens(&content) }))
        .collect();
    let preset = p.map(|p| Active { id: p.id, name: p.preset.name, revision: p.revision });
    Ok(Json(Manifest { preset, base, skills }))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Purpose {
    /// An agent is about to follow it, so it is recorded. Without this, a person is reading.
    #[serde(default)]
    load: bool,
}

#[derive(Serialize, ToSchema)]
struct Loaded {
    name: String,
    description: String,
    content: String,
    mode: Option<Mode>,
    preset: Option<Active>,
}

/// One skill, with everything the organization adds to it.
#[utoipa::path(get, path = "/organizations/{id}/skills/{name}", params(As, Purpose), responses((status = 200, body = Loaded)))]
async fn load(State(app): State<App>, caller: Caller, Path((id, name)): Path<(Uuid, String)>, Query(who): Query<As>, Query(why): Query<Purpose>) -> Result<Json<Loaded>> {
    let p = resolve(&app, &caller, id, &who).await?;
    let (description, content, mode) = compose(p.as_ref(), &name).ok_or_else(|| match &p {
        Some(p) if skills::find(&name).is_some() => Error::conflict(format!("your organization turned the skill '{name}' off, with the preset '{}': do not use it", p.preset.name)),
        _ => Error::NotFound("skill"),
    })?;
    let preset = p.map(|p| Active { id: p.id, name: p.preset.name, revision: p.revision });
    if why.load && who.member.is_none() && who.role.is_none() {
        let message = preset.as_ref().map(|p| format!("{} (revision {})", p.name, p.revision)).unwrap_or_default();
        let about = About { organization_id: Some(id), ..Default::default() };
        let record = Record { organization: id, caller: &caller, source: "skill", skill: Some(name.clone()), action: "load".into(), looks: true, status: 200, message, about };
        guard::record(&app, record).await;
    }
    Ok(Json(Loaded { name, description, content, mode, preset }))
}

#[derive(FromRow, Serialize, ToSchema)]
struct AgentAction {
    id: i64,
    /// `user:` and an email address, or `agent:` and the name of a policy token.
    actor: String,
    /// `mcp`, `skill` or `policy`.
    source: String,
    /// What the agent says it was following. Nobody checks that.
    skill: Option<String>,
    /// The tool of the MCP server, the endpoint, or `load` for a skill.
    action: String,
    denied: bool,
    status: i32,
    message: String,
    project_id: Option<Uuid>,
    environment_id: Option<Uuid>,
    /// The environment's name, also when it is gone.
    target: String,
    created_at: DateTime<Utc>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Wanted {
    /// Only what the caller's own agents did. Everyone may see that.
    #[serde(default)]
    mine: bool,
    source: Option<String>,
    /// Only what was refused, or only what was not.
    denied: Option<bool>,
    /// Return entries older than this id.
    before: Option<i64>,
}

/// What agents did in the last 90 days. Newest first, 100 at a time.
#[utoipa::path(get, path = "/organizations/{id}/agent-activity", params(Wanted), responses((status = 200, body = Vec<AgentAction>)))]
async fn activity(State(app): State<App>, caller: Caller, Path(id): Path<Uuid>, Query(q): Query<Wanted>) -> Result<Json<Vec<AgentAction>>> {
    let user = if q.mine { Some(caller.user_id()?) } else { None };
    if user.is_none() {
        caller.require(rbac::AUDIT_READ, &Target::organization(id))?;
    } else if !caller.grants.0.iter().any(|g| g.organization_id == id) {
        return Err(Error::NotFound("resource").into());
    }
    let rows = sqlx::query_as(
        "select * from agent_activity where organization_id = $1 and ($2::uuid is null or user_id = $2) and ($3::text is null or source = $3)
             and ($4::boolean is null or denied = $4) and ($5::bigint is null or id < $5) order by id desc limit 100",
    );
    Ok(Json(rows.bind(id).bind(user).bind(q.source).bind(q.denied).bind(q.before).fetch_all(app.db()).await?))
}
