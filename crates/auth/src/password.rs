//! Email and password accounts, for installations without an identity provider.
use anyhow::{Context, anyhow};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use crate::second_factor;
use veyra_core::{
    Error, Result,
    crypto::{Cipher, random_token, sha256_hex},
};
use sqlx::{PgConnection, PgPool};
use std::sync::LazyLock;
use tokio::sync::Semaphore;
use uuid::Uuid;

const MIN_LENGTH: usize = 12;
const LINK_HOURS: i32 = 72;
/// Wrong passwords or codes for one account before it takes a break of up to 15 minutes. Sessions go on.
const FAILURES: i32 = 10;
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

pub enum Outcome {
    In { user: Uuid, mfa: bool },
    /// The password is right and a code is still missing.
    NeedsCode,
    /// `user` is set when the refusal belongs in the records.
    Refused { user: Option<Uuid>, why: &'static str, message: &'static str },
}

/// Checks a password, and a code for those who have a second factor. A refusal says nothing about
/// whether the account exists.
pub async fn login(db: &PgPool, cipher: &Cipher, email: &str, password: &str, code: Option<&str>) -> Result<Outcome> {
    let email = normalize_email(email)?;
    // Counted before checking, so that many guesses at once do not slip through together.
    let tries: i32 = sqlx::query_scalar(
        "insert into sign_in_failures as f (email, failures) values ($1, 1) on conflict (email) do update set
             failures = case when f.since < now() - interval '15 minutes' then 1 else f.failures + 1 end,
             since = case when f.since < now() - interval '15 minutes' then now() else f.since end
         returning failures",
    )
    .bind(&email)
    .fetch_one(db)
    .await
    .context("counting attempts")?;
    let row: Option<(Uuid, Option<String>, Option<String>)> =
        sqlx::query_as("select id, password_hash, totp from users where email = $1").bind(&email).fetch_optional(db).await.context("loading user")?;
    let (user, stored, totp) = row.map_or((None, None, None), |(u, p, t)| (Some(u), p, t));
    if tries > FAILURES {
        // Recorded once, not for every try that follows.
        let user = user.filter(|_| tries == FAILURES + 1);
        return Ok(Outcome::Refused { user, why: "locked", message: "too many attempts for this account, wait 15 minutes" });
    }
    let (true, Some(id)) = (verify(password, stored).await?, user) else {
        return Ok(Outcome::Refused { user, why: "password", message: "the email or password is wrong" });
    };
    if let Some(totp) = &totp {
        let Some(code) = code.filter(|c| !c.trim().is_empty()) else { return Ok(Outcome::NeedsCode) };
        if !second_factor::check(db, cipher, id, totp, code).await? {
            return Ok(Outcome::Refused { user, why: "code", message: "that code is wrong or was already used" });
        }
    }
    sqlx::query("delete from sign_in_failures where email = $1").bind(&email).execute(db).await.context("clearing attempts")?;
    Ok(Outcome::In { user: id, mfa: totp.is_some() })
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
    let token = random_token("veyl_");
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

/// Uses up a link: sets the password and signs the user out everywhere. The flag says whether they
/// have a second factor, which the link does not replace.
pub async fn accept_link(db: &PgPool, token: &str, name: &str, password: &str) -> Result<(Uuid, bool)> {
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
    // The holder of a link is not the one who was guessing.
    sqlx::query("delete from sign_in_failures f using users u where u.id = $1 and f.email = u.email").bind(user).execute(&mut *tx).await.context("clearing attempts")?;
    let second = sqlx::query_scalar("select totp is not null from users where id = $1").bind(user).fetch_one(&mut *tx).await.context("loading user")?;
    tx.commit().await.context("commit")?;
    Ok((user, second))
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
    sqlx::query("delete from oauth_grants where user_id = $1").bind(user).execute(&mut *db).await?;
    sqlx::query("delete from oauth_codes where user_id = $1").bind(user).execute(&mut *db).await?;
    revoke_links(db, user).await
}
