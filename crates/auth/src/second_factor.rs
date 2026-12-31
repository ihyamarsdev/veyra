//! Codes from an authenticator app (TOTP, RFC 6238), and recovery codes for when it is lost.
use anyhow::{Context, anyhow};
use chrono::Utc;
use veyra_core::{
    Error, Result,
    crypto::{Cipher, sha256_hex},
};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

const PERIOD: i64 = 30;
const RECOVERY_CODES: usize = 8;

fn context(user: Uuid) -> String {
    format!("totp:{user}")
}

fn base32(bytes: &[u8]) -> String {
    let bits: String = bytes.iter().map(|b| format!("{b:08b}")).collect();
    let letter = |five: &str| char::from(b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[usize::from_str_radix(five, 2).expect("bits")]);
    // Only used for lengths that divide evenly, 10 and 20 bytes.
    bits.as_bytes().as_chunks::<5>().0.iter().map(|c| letter(std::str::from_utf8(c).expect("ascii"))).collect()
}

fn code_at(secret: &[u8], step: i64) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).expect("any length");
    mac.update(&step.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let at = usize::from(digest[19] & 15);
    let number = u32::from_be_bytes(digest[at..at + 4].try_into().expect("four bytes")) & 0x7fff_ffff;
    format!("{:06}", number % 1_000_000)
}

/// The step a code belongs to: now or one either way, for clocks that differ, and later than the last one used.
fn step_of(secret: &[u8], code: &str, now: i64, last: i64) -> Option<i64> {
    let now = now / PERIOD;
    (now - 1..=now + 1).find(|s| *s > last && code_at(secret, *s) == code)
}

fn unseal(cipher: &Cipher, user: Uuid, sealed: &str) -> anyhow::Result<Vec<u8>> {
    Ok(hex::decode(cipher.open(&context(user), sealed)?)?)
}

/// Keeps a new secret aside until a code proves that the app has it. Returns it for the app.
pub async fn begin(db: &PgPool, cipher: &Cipher, user: Uuid) -> Result<String> {
    let secret: [u8; 20] = rand::random();
    let kept = sqlx::query("update users set totp_pending = $2 where id = $1 and totp is null")
        .bind(user)
        .bind(cipher.seal(&context(user), &hex::encode(secret))?)
        .execute(db)
        .await
        .context("keeping secret")?;
    if kept.rows_affected() == 0 {
        return Err(Error::conflict("a second factor is on already, turn it off first"));
    }
    Ok(base32(&secret))
}

/// Turns the second factor on. The recovery codes are shown this once.
pub async fn confirm(db: &mut PgConnection, cipher: &Cipher, user: Uuid, code: &str) -> Result<Vec<String>> {
    let pending: Option<String> = sqlx::query_scalar("select totp_pending from users where id = $1 for update").bind(user).fetch_one(&mut *db).await.context("loading secret")?;
    let secret = unseal(cipher, user, &pending.ok_or_else(|| Error::conflict("start again"))?)?;
    let step = step_of(&secret, code.trim(), Utc::now().timestamp(), 0).ok_or_else(|| Error::invalid("that code is not right, wait for the next one and check your phone's clock"))?;
    sqlx::query("update users set totp = totp_pending, totp_pending = null, totp_step = $2 where id = $1").bind(user).bind(step).execute(&mut *db).await.context("saving")?;
    let codes: Vec<String> = (0..RECOVERY_CODES).map(|_| base32(&rand::random::<[u8; 10]>())).collect();
    let hashes: Vec<String> = codes.iter().map(|c| sha256_hex(c)).collect();
    sqlx::query("insert into recovery_codes (user_id, code_hash) select $1, unnest($2::text[])").bind(user).bind(hashes).execute(&mut *db).await.context("saving codes")?;
    Ok(codes.iter().map(|c| [&c[..4], &c[4..8], &c[8..12], &c[12..]].join("-")).collect())
}

/// Whether the code is right. Uses it up, also when two requests bring it at once.
pub(crate) async fn check(db: &PgPool, cipher: &Cipher, user: Uuid, sealed: &str, code: &str) -> Result<bool> {
    let code: String = code.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_uppercase();
    let used = if code.len() == 6 {
        let last: i64 = sqlx::query_scalar("select totp_step from users where id = $1").bind(user).fetch_one(db).await.context("loading step")?;
        let Some(step) = step_of(&unseal(cipher, user, sealed)?, &code, Utc::now().timestamp(), last) else { return Ok(false) };
        sqlx::query("update users set totp_step = $2 where id = $1 and totp_step < $2").bind(user).bind(step).execute(db).await
    } else {
        sqlx::query("delete from recovery_codes where user_id = $1 and code_hash = $2").bind(user).bind(sha256_hex(&code)).execute(db).await
    };
    Ok(used.map_err(|e| anyhow!("using code: {e}"))?.rows_affected() == 1)
}

pub async fn turn_off(db: &mut PgConnection, user: Uuid) -> anyhow::Result<()> {
    sqlx::query("update users set totp = null, totp_pending = null where id = $1").bind(user).execute(&mut *db).await?;
    sqlx::query("delete from recovery_codes where user_id = $1").bind(user).execute(&mut *db).await?;
    sqlx::query("update user_tokens set mfa = false where user_id = $1").bind(user).execute(&mut *db).await?;
    sqlx::query("update device_logins set mfa = false where user_id = $1").bind(user).execute(db).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_rfc_6238_and_refuses_reuse() {
        let secret = b"12345678901234567890";
        assert_eq!(base32(secret), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        for (at, code) in [(59, "287082"), (1_111_111_109, "081804"), (20_000_000_000, "353130")] {
            assert_eq!(code_at(secret, at / PERIOD), code);
            assert_eq!(step_of(secret, code, at + PERIOD, 0), Some(at / PERIOD));
            assert_eq!(step_of(secret, code, at + 3 * PERIOD, 0), None);
            assert_eq!(step_of(secret, code, at, at / PERIOD), None);
        }
    }
}
