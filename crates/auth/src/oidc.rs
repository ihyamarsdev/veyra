use anyhow::{Context, Result, anyhow, bail, ensure};
use veyra_core::crypto;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, jwk::JwkSet};
use reqwest::Url;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sqlx::PgPool;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use uuid::Uuid;

/// Verifies tokens of one issuer, following its key rotation.
pub struct Issuer {
    http: reqwest::Client,
    pub url: String,
    cache: Mutex<Option<(Instant, Discovery, JwkSet)>>,
}

#[derive(Clone, Deserialize)]
struct Discovery {
    issuer: String,
    jwks_uri: String,
    #[serde(default)]
    authorization_endpoint: String,
    #[serde(default)]
    token_endpoint: String,
}

impl Issuer {
    pub fn new(url: String) -> Result<Self> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?;
        Ok(Self { http, url, cache: Mutex::new(None) })
    }

    /// Keys are refetched hourly, or for an unknown key id at most every 30 seconds.
    async fn load(&self, kid: Option<&str>) -> Result<(Discovery, JwkSet)> {
        let mut cache = self.cache.lock().await;
        if let Some((at, d, keys)) = &*cache {
            let known = kid.is_none_or(|k| keys.find(k).is_some());
            if at.elapsed() < Duration::from_secs(if known { 3600 } else { 30 }) {
                return Ok((d.clone(), keys.clone()));
            }
        }
        let url = format!("{}/.well-known/openid-configuration", self.url.trim_end_matches('/'));
        let d: Discovery = self.http.get(url).send().await?.error_for_status()?.json().await?;
        ensure!(d.issuer == self.url, "issuer reports itself as '{}', configured as '{}'", d.issuer, self.url);
        let keys: JwkSet = self.http.get(&d.jwks_uri).send().await?.error_for_status()?.json().await?;
        *cache = Some((Instant::now(), d.clone(), keys.clone()));
        Ok((d, keys))
    }

    /// Checks signature, issuer, audience and expiry.
    pub async fn verify<T: DeserializeOwned + Clone>(&self, token: &str, audience: &str) -> Result<T> {
        let header = jsonwebtoken::decode_header(token)?;
        // Asymmetric only: an HMAC token could be signed with the public key.
        ensure!(
            matches!(header.alg, Algorithm::RS256 | Algorithm::RS384 | Algorithm::RS512 | Algorithm::ES256 | Algorithm::ES384),
            "unsupported token algorithm"
        );
        let kid = header.kid.context("token without key id")?;
        let (_, keys) = self.load(Some(&kid)).await?;
        let key = DecodingKey::from_jwk(keys.find(&kid).ok_or(anyhow!("unknown signing key"))?)?;
        let mut v = Validation::new(header.alg);
        v.set_issuer(&[&self.url]);
        v.set_audience(&[audience]);
        v.set_required_spec_claims(&["exp", "iss", "aud"]);
        v.validate_nbf = true;
        Ok(jsonwebtoken::decode::<T>(token, &key, &v)?.claims)
    }
}

/// Authorization-code login with PKCE for people.
pub struct Login {
    pub issuer: Issuer,
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
}

/// Kept by the browser, encrypted, between the redirect and the callback.
#[derive(Serialize, Deserialize)]
pub struct LoginState {
    pub state: String,
    nonce: String,
    verifier: String,
}

#[derive(Clone, Deserialize)]
struct IdToken {
    sub: String,
    nonce: Option<String>,
    email: Option<String>,
    #[serde(default)]
    email_verified: bool,
    #[serde(default)]
    name: String,
    /// How the person signed in (RFC 8176).
    #[serde(default)]
    amr: Vec<String>,
}

impl Login {
    pub async fn begin(&self) -> Result<(String, LoginState)> {
        let (d, _) = self.issuer.load(None).await?;
        let s = LoginState {
            state: crypto::random_token(""),
            nonce: crypto::random_token(""),
            verifier: crypto::random_token(""),
        };
        let mut url: Url = d.authorization_endpoint.parse()?;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("scope", "openid email profile"),
            ("client_id", &self.client_id),
            ("redirect_uri", &self.redirect_uri),
            ("state", &s.state),
            ("nonce", &s.nonce),
            ("code_challenge", &crypto::pkce_challenge(&s.verifier)),
            ("code_challenge_method", "S256"),
        ]);
        Ok((url.into(), s))
    }

    /// Exchanges the code and returns the local user, creating or linking it by verified email.
    /// The flag says whether the provider vouches for a second factor.
    pub async fn complete(&self, db: &PgPool, saved: &LoginState, code: &str) -> Result<(Uuid, bool)> {
        #[derive(Deserialize)]
        struct Tokens {
            id_token: String,
        }
        let (d, _) = self.issuer.load(None).await?;
        let r = self
            .issuer
            .http
            .post(&d.token_endpoint)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", &self.redirect_uri),
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
                ("code_verifier", &saved.verifier),
            ])
            .send()
            .await?
            .error_for_status()?;
        let token: IdToken = self.issuer.verify(&r.json::<Tokens>().await?.id_token, &self.client_id).await?;
        ensure!(token.nonce.as_deref() == Some(&saved.nonce), "nonce mismatch");
        // A key or one-time code can be the only factor in a passwordless login.
        let mfa = token.amr.iter().any(|m| m == "mfa")
            || (token.amr.iter().any(|m| m == "pwd")
                && token.amr.iter().any(|m| matches!(m.as_str(), "otp" | "hwk" | "swk" | "fido" | "sc")));
        Ok((link_user(db, &self.issuer.url, token).await?, mfa))
    }
}

async fn link_user(db: &PgPool, issuer: &str, t: IdToken) -> Result<Uuid> {
    let known: Option<Uuid> =
        sqlx::query_scalar("select user_id from user_identities where issuer = $1 and subject = $2")
            .bind(issuer)
            .bind(&t.sub)
            .fetch_optional(db)
            .await?;
    if let Some(id) = known {
        return Ok(id);
    }
    let email = t.email.filter(|_| t.email_verified).context("the identity provider sent no verified email")?.to_lowercase();
    let mut tx = db.begin().await?;
    // The row may already exist without an identity: that is an invitation.
    let id: Uuid = sqlx::query_scalar(
        "insert into users (email, name) values ($1, $2)
         on conflict (email) do update set name = excluded.name returning id",
    )
    .bind(&email)
    .bind(&t.name)
    .fetch_one(&mut *tx)
    .await?;
    let taken: bool = sqlx::query_scalar("select exists (select 1 from user_identities where user_id = $1)")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if taken {
        bail!("this email already belongs to another identity");
    }
    // The provider has verified this address; whoever set a password for it earlier had not.
    crate::password::store(&mut tx, id, None).await?;
    crate::second_factor::turn_off(&mut tx, id).await?;
    sqlx::query("insert into user_identities (issuer, subject, user_id) values ($1, $2, $3)")
        .bind(issuer)
        .bind(&t.sub)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(id)
}
