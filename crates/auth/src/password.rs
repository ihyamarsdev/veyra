//! Email and password accounts, for installations without an identity provider.
use anyhow::{Context, anyhow};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use eph_core::{
    Error, Result,
    crypto::{random_token, sha256_hex},
};
use sqlx::{PgConnection, PgPool};
use std::sync::LazyLock;
use tokio::sync::Semaphore;
use uuid::Uuid;

const MIN_LENGTH: usize = 12;
const LINK_HOURS: i32 = 72;
/// Each hash takes about 19 MiB, so a burst of logins must not run all at once.
static HASHING: Semaphore = Semaphore::const_new(4);
/// Verified when the account does not exist, so that takes as long as a wrong password.
static DECOY: LazyLock<String> = LazyLock::new(|| hash_now(&random_token("")).expect("argon2"));

fn hash_now(password: &str) -> anyhow::Result<String> {
    let hash = Argon2::default().hash_password(password.as_bytes()).map_err(|e| anyhow!("argon2: {e}"))?;
    Ok(hash.to_string())
}

async fn hash(password: &str) -> Result<String> {
    // The upper bound keeps the work per request fixed.
    if password.chars().count() < MIN_LENGTH || password.len() > 256 {
        return Err(Error::invalid(format!("use a password of at least {MIN_LENGTH} characters")));
    }
    let password = password.to_owned();
    let _permit = HASHING.acquire().await.context("semaphore")?;
    Ok(tokio::task::spawn_blocking(move || hash_now(&password)).await.context("hashing")??)
}

async fn verify(password: &str, stored: Option<String>) -> Result<bool> {
    if password.len() > 256 {
        return Ok(false);
    }
    let password = password.to_owned();
    let _permit = HASHING.acquire().await.context("semaphore")?;
    let check = move || {
        let known = stored.is_some();
        let stored = stored.unwrap_or_else(|| DECOY.clone());
        let parsed = PasswordHash::new(&stored).map_err(|e| anyhow!("stored password hash: {e}"))?;
        anyhow::Ok(Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok() && known)
    };
    Ok(tokio::task::spawn_blocking(check).await.context("hashing")??)
}

pub fn normalize_email(email: &str) -> Result<String> {
    let email = email.trim().to_lowercase();
    if email.len() > 254 || !matches!(email.split_once('@'), Some((l, d)) if !l.is_empty() && d.contains('.')) {
        return Err(Error::invalid("invalid email address"));
    }
    Ok(email)
}

/// The user, if the password is right. A wrong one says nothing about whether the account exists.
pub async fn login(db: &PgPool, email: &str, password: &str) -> Result<Uuid> {
    let row: Option<(Uuid, Option<String>)> = sqlx::query_as("select id, password_hash from users where email = $1")
        .bind(email.trim().to_lowercase())
        .fetch_optional(db)
        .await
        .context("loading user")?;
    let (id, stored) = row.unzip();
    match (verify(password, stored.flatten()).await?, id) {
        (true, Some(id)) => Ok(id),
        _ => Err(Error::forbidden("the email or password is wrong")),
    }
}

/// True until somebody is able to sign in.
pub async fn needs_setup(db: &mut PgConnection) -> Result<bool> {
    let anyone: bool = sqlx::query_scalar(
        "select exists (select 1 from users where password_hash is not null) or exists (select 1 from user_identities)",
    )
    .fetch_one(db)
    .await
    .context("checking accounts")?;
    Ok(!anyone)
}

/// Creates the very first account.
pub async fn setup(db: &PgPool, email: &str, name: &str, password: &str) -> Result<Uuid> {
    let email = normalize_email(email)?;
    let hash = hash(password).await?;
    let mut tx = db.begin().await.context("begin")?;
    // Two people opening the setup page together: the second waits, then finds it done.
    sqlx::query("select pg_advisory_xact_lock(7236402)").execute(&mut *tx).await.context("lock")?;
    if !needs_setup(&mut tx).await? {
        return Err(Error::conflict("this platform is already set up, sign in instead"));
    }
    let id = sqlx::query_scalar(
        "insert into users (email, name, password_hash) values ($1, $2, $3)
         on conflict (email) do update set name = excluded.name, password_hash = excluded.password_hash returning id",
    )
    .bind(email)
    .bind(name.trim())
    .bind(hash)
    .fetch_one(&mut *tx)
    .await
    .context("creating user")?;
    tx.commit().await.context("commit")?;
    Ok(id)
}

/// A secret that lets its holder choose this user's password. Replaces any earlier one.
pub async fn create_link(db: &mut PgConnection, user: Uuid) -> anyhow::Result<String> {
    let token = random_token("ephl_");
    revoke_links(db, user).await?;
    sqlx::query("insert into password_links (token_hash, user_id, expires_at) values ($1, $2, now() + make_interval(hours => $3))")
        .bind(sha256_hex(&token))
        .bind(user)
        .bind(LINK_HOURS)
        .execute(db)
        .await?;
    Ok(token)
}

pub async fn revoke_links(db: &mut PgConnection, user: Uuid) -> anyhow::Result<()> {
    sqlx::query("delete from password_links where user_id = $1").bind(user).execute(db).await?;
    Ok(())
}

/// `(user, email, name)` behind a link that still works.
pub async fn open_link(db: &mut PgConnection, token: &str) -> Result<(Uuid, String, String)> {
    let row = sqlx::query_as(
        "select u.id, u.email, u.name from password_links l join users u on u.id = l.user_id
         where l.token_hash = $1 and l.expires_at > now() for update",
    )
    .bind(sha256_hex(token))
    .fetch_optional(db)
    .await
    .context("loading link")?;
    row.ok_or_else(|| Error::invalid("this link was already used or has expired, ask for a new one"))
}

/// Uses up a link: sets the password and signs the user out everywhere.
pub async fn accept_link(db: &PgPool, token: &str, name: &str, password: &str) -> Result<Uuid> {
    let hash = hash(password).await?;
    let mut tx = db.begin().await.context("begin")?;
    let (user, _, _) = open_link(&mut tx, token).await?;
    sqlx::query("update users set name = coalesce(nullif($2, ''), name) where id = $1")
        .bind(user)
        .bind(name.trim())
        .execute(&mut *tx)
        .await
        .context("saving name")?;
    store(&mut tx, user, Some(&hash)).await?;
    tx.commit().await.context("commit")?;
    Ok(user)
}

/// Changes a password the user knows, and signs them out everywhere.
pub async fn change(db: &PgPool, user: Uuid, current: &str, new: &str) -> Result<()> {
    let stored: Option<String> = sqlx::query_scalar("select password_hash from users where id = $1")
        .bind(user)
        .fetch_one(db)
        .await
        .context("loading user")?;
    if !verify(current, stored).await? {
        return Err(Error::forbidden("the current password is wrong"));
    }
    let hash = hash(new).await?;
    let mut tx = db.begin().await.context("begin")?;
    store(&mut tx, user, Some(&hash)).await?;
    tx.commit().await.context("commit")?;
    Ok(())
}

/// Whoever held the old password, a session or a link loses access.
pub async fn store(db: &mut PgConnection, user: Uuid, hash: Option<&str>) -> anyhow::Result<()> {
    sqlx::query("update users set password_hash = $2 where id = $1").bind(user).bind(hash).execute(&mut *db).await?;
    sqlx::query("delete from user_sessions where user_id = $1").bind(user).execute(&mut *db).await?;
    sqlx::query("delete from user_tokens where user_id = $1").bind(user).execute(&mut *db).await?;
    revoke_links(db, user).await
}
