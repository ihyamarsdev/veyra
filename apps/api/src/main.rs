use anyhow::{Context, Result, bail};
use veyra_api::{App, Inner, link_url, metrics_router, router};
use veyra_auth::{
    oidc::{Issuer, Login},
    password, second_factor,
};
use veyra_core::{config, crypto, telemetry};
use veyra_environment::Engine;
use std::net::SocketAddr;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Logs go to stdout, where a command prints its answer for scripts to read.
    let _telemetry = if args.is_empty() { Some(telemetry::init("api")?) } else { None };
    if args.as_slice() == ["migrate"] || args.as_slice() == ["migrate", "--grant"] {
        let db = veyra_database::connect(&config::required("DATABASE_URL")?).await?;
        veyra_database::migrate(&db).await?;
        if args.len() == 2 {
            sqlx::raw_sql(include_str!("../../../deploy/postgresql/grants.sql"))
                .execute(&db)
                .await?;
        }
        println!("Database migrations applied.");
        return Ok(());
    }
    let (key, previous) = config::master_keys()?;
    let setup_code = crypto::setup_code(&key);
    let rotating = previous.is_some();
    let cipher = crypto::Cipher::new(&key)?.reading(previous.as_deref())?;
    drop((key, previous));
    let engine = Engine::from_env(cipher).await?;
    let db = engine.db.clone();
    let public_url = config::required("PUBLIC_URL")?.trim_end_matches('/').to_owned();
    // For the owner who is locked out and has nobody to ask.
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => {}
        ["password-link", email] => {
            let user = sqlx::query_scalar("select id from users where email = $1")
                .bind(email.to_lowercase())
                .fetch_optional(&db)
                .await?
                .context("no such user")?;
            let token = password::create_link(&mut *db.acquire().await?, user).await?;
            println!("{}", link_url(&public_url, &token));
            return Ok(());
        }
        ["second-factor-off", email] => {
            let user = sqlx::query_scalar("select id from users where email = $1").bind(email.to_lowercase()).fetch_optional(&db).await?.context("no such user")?;
            second_factor::turn_off(&mut *db.acquire().await?, user).await?;
            veyra_database::audit_person(&db, user, "second_factor.disable", serde_json::json!({"with": "command line"})).await?;
            println!("{email} signs in with the password alone now");
            return Ok(());
        }
        ["rotate-key"] => {
            if !rotating {
                bail!("set MASTER_KEY to the new key and MASTER_KEY_PREVIOUS to the old one first");
            }
            let places = engine.renew_secrets().await?;
            for p in &places {
                println!("{:<42}{:>6} renewed{:>6} unreadable", p.place, p.renewed, p.unreadable);
            }
            if places.iter().any(|p| p.unreadable > 0) {
                bail!("some values fit neither key and were left alone, keep the old key until they are set again");
            }
            println!("Everything uses the new key. Run this once more after the last process with the old key is gone, then remove MASTER_KEY_PREVIOUS.");
            return Ok(());
        }
        ["setup-code"] => {
            println!("{setup_code}");
            return Ok(());
        }
        _ => bail!("usage: veyra-api [password-link EMAIL | second-factor-off EMAIL | setup-code | rotate-key | migrate [--grant]]"),
    }
    let login = match config::optional("OIDC_ISSUER") {
        None => None,
        Some(issuer) => Some(Login {
            // Kept verbatim: an issuer is compared character by character.
            issuer: Issuer::new(issuer)?,
            client_id: config::required("OIDC_CLIENT_ID")?,
            client_secret: config::required("OIDC_CLIENT_SECRET")?,
            redirect_uri: format!("{public_url}/api/v1/auth/callback"),
        }),
    };
    // With an identity provider, passwords and the open setup page must be asked for.
    let password_login = config::or("PASSWORD_LOGIN", if login.is_some() { "false" } else { "true" }) == "true";
    if login.is_none() && !password_login {
        bail!("nobody could sign in: set OIDC_ISSUER or PASSWORD_LOGIN=true");
    }
    if password_login && password::needs_setup(&mut *db.acquire().await?).await? {
        tracing::info!("create the first account at {public_url}/#setup={setup_code}");
    }
    let cluster_admin_mfa = match config::or("CLUSTER_ADMIN_MFA", "true").as_str() {
        "true" => true,
        "false" => false,
        _ => bail!("CLUSTER_ADMIN_MFA must be true or false"),
    };
    let app = App::new(Inner {
        engine,
        login,
        cluster_admin_mfa,
        password_login,
        setup_code,
        github_client_secret: config::optional("GITHUB_APP_ID").map(|_| config::required("GITHUB_APP_CLIENT_SECRET")).transpose()?,
        github_oidc: Issuer::new(config::or("GITHUB_OIDC_ISSUER", "https://token.actions.githubusercontent.com"))?,
        ci_audience: config::or("CI_OIDC_AUDIENCE", &public_url),
        public_url,
        webhook_secret: config::optional("GITHUB_WEBHOOK_SECRET"),
        trust_proxy: config::or("TRUST_PROXY", "false") == "true",
        requests_per_minute: config::or("REQUESTS_PER_MINUTE", "600").parse()?,
        static_dir: config::optional("STATIC_DIR"),
    });
    let metrics = TcpListener::bind(config::or("METRICS_ADDR", "0.0.0.0:9090")).await?;
    tokio::spawn(async move { axum::serve(metrics, metrics_router(db)).await });
    let listener = TcpListener::bind(config::or("LISTEN_ADDR", "0.0.0.0:8080")).await?;
    tracing::info!("listening on {}", listener.local_addr()?);
    axum::serve(listener, router(app).into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(telemetry::shutdown_signal())
        .await?;
    Ok(())
}
