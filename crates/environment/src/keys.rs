//! Replacing `MASTER_KEY`: every encrypted value is read with whichever key fits and written with the new one.
use crate::Engine;
use anyhow::Result;

/// `(table, column, context)`: the context is what the code that seals the value binds it to, in SQL.
const SEALED: &[(&str, &str, &str)] = &[
    ("clusters", "token_encrypted", "'cluster:' || id"),
    ("applications", "registry_encrypted", "'registry:' || id"),
    ("variables", "value_encrypted", "'variable:' || application_id || ':' || coalesce(environment_id, uuid_nil) || ':' || key"),
    ("shared_variables", "value_encrypted", "'shared-variable:' || organization_id || ':' || coalesce(project_id, uuid_nil) || ':' || key"),
    ("environment_secrets", "value_encrypted", "'environment-secret:' || environment_id || ':' || service || ':' || key"),
    ("secret_connections", "token_encrypted", "'secret-connection:' || project_id || ':' || name"),
    ("users", "totp", "'totp:' || id"),
    ("users", "totp_pending", "'totp:' || id"),
    ("notification_channels", "url_encrypted", "'notification-url:' || id"),
    ("notification_channels", "secret_encrypted", "'notification-secret:' || id"),
];

/// How one column went.
pub struct Renewed {
    pub place: String,
    /// Written with the new key just now.
    pub renewed: usize,
    /// Fit neither key. Left as they are.
    pub unreadable: usize,
}

impl Engine {
    /// Safe to repeat, and while Veyra runs: a value that changes meanwhile is left to its writer.
    pub async fn renew_secrets(&self) -> Result<Vec<Renewed>> {
        let mut done = vec![];
        for (table, column, context) in SEALED {
            let rows: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "select {context}, {column} from {table}, (select '00000000-0000-0000-0000-000000000000'::uuid as uuid_nil) n where {column} <> ''"
            )))
            .fetch_all(&self.db)
            .await?;
            let (mut old, mut new, mut unreadable) = (vec![], vec![], 0);
            for (context, sealed) in rows {
                match self.cipher.renew(&context, &sealed) {
                    Ok(Some(again)) => {
                        old.push(sealed);
                        new.push(again);
                    }
                    Ok(None) => {}
                    Err(_) => unreadable += 1,
                }
            }
            // No two sealed values are alike, so the old one is enough to find its row.
            let sql = format!("update {table} t set {column} = n.new from unnest($1::text[], $2::text[]) n (old, new) where t.{column} = n.old");
            let renewed = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(old).bind(new).execute(&self.db).await?.rows_affected() as usize;
            done.push(Renewed { place: format!("{table}.{column}"), renewed, unreadable });
        }
        Ok(done)
    }
}
