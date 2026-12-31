//! Tells people outside Veyra what happened, in Slack or through a webhook of their own.
use crate::Engine;
use anyhow::{Context, Result, anyhow};
use chrono::Utc;
use veyra_core::telemetry;
use veyra_database::{Cluster, Environment, fetch};
use veyra_queue::Job;
use hmac::{Hmac, KeyInit, Mac};
use reqwest::{Url, dns::{Addrs, Name, Resolve, Resolving}, redirect};
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::{net::{IpAddr, SocketAddr}, sync::Arc, time::Duration};
use uuid::Uuid;

/// What a channel can listen to.
pub const EVENTS: &[&str] = &["ready", "failed", "expiring", "cluster"];

pub fn channel_context(id: Uuid, what: &str) -> String {
    format!("notification-{what}:{id}")
}

/// Sends to addresses that people type in. They must not lead into the network Veyra runs in, whose
/// services, such as a cloud's metadata, trust whoever can reach them.
#[derive(Clone)]
pub struct Outside {
    client: reqwest::Client,
    private: bool,
}

struct Public;
impl Resolve for Public {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            // The very addresses that were checked are used, so a second answer cannot differ.
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.filter(|a| is_public(a.ip())).collect();
            if found.is_empty() {
                return Err("the address is not on the public internet".into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_documentation() || a == 0 || a >= 224
                || (a == 100 && b & 0xc0 == 64) || (a == 198 && b & 0xfe == 18) || (a, b, c) == (192, 0, 0))
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_public(v4.into()),
            // Global unicast, without the ranges that wrap an IPv4 address or are for examples.
            None => {
                let s = v6.segments();
                s[0] & 0xe000 == 0x2000 && s[0] != 0x2002 && !(s[0] == 0x2001 && (s[1] == 0 || s[1] == 0xdb8))
            }
        },
    }
}

impl Outside {
    /// With `private`, internal addresses and plain HTTP are fine too.
    pub fn new(private: bool) -> Self {
        let mut client = reqwest::Client::builder().timeout(Duration::from_secs(10)).redirect(redirect::Policy::none());
        if !private {
            client = client.dns_resolver(Arc::new(Public));
        }
        Self { client: client.build().expect("TLS is available"), private }
    }

    pub(crate) fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// The address, if it may be used. Names are looked up, and checked again, when sending.
    pub fn check(&self, url: &str) -> Result<Url, &'static str> {
        let url: Url = url.trim().parse().map_err(|_| "that is not a web address")?;
        let host = url.host_str().ok_or("that is not a web address")?;
        if self.private {
            return if matches!(url.scheme(), "http" | "https") { Ok(url) } else { Err("the address must start with https://") };
        }
        if url.scheme() != "https" {
            return Err("the address must start with https://");
        }
        // An address written as a number is never looked up.
        match host.trim_matches(['[', ']']).parse::<IpAddr>() {
            Ok(ip) if !is_public(ip) => Err("the address is not on the public internet"),
            _ => Ok(url),
        }
    }
}

#[derive(sqlx::FromRow)]
struct Channel {
    id: Uuid,
    kind: String,
    url_encrypted: String,
    secret_encrypted: Option<String>,
}

pub struct Undelivered {
    pub message: String,
    /// Another attempt may work.
    again: bool,
}

/// Queues one delivery per channel that listens, in the caller's transaction.
async fn queue(db: &mut PgConnection, organization: Uuid, listen: &str, payload: Value) -> sqlx::Result<()> {
    let channels: Vec<Uuid> = sqlx::query_scalar("select id from notification_channels where organization_id = $1 and $2 = any(events)")
        .bind(organization)
        .bind(listen)
        .fetch_all(&mut *db)
        .await?;
    for channel in channels {
        let id = Uuid::new_v4();
        let mut payload = payload.clone();
        payload["channel"] = json!(channel);
        payload["at"] = json!(Utc::now());
        veyra_queue::enqueue(db, "announce", &format!("announce:{id}"), payload, id, telemetry::inject()).await?;
    }
    Ok(())
}

/// Called for everything that is recorded about an environment.
pub(crate) async fn environment(db: &mut PgConnection, id: Uuid, kind: &str, to: Option<&str>, message: &str) -> sqlx::Result<()> {
    let what = match to {
        Some("ready") => "ready",
        Some(s) if s.ends_with("_failed") => "failed",
        None if kind == "expiring" => "expiring",
        _ => return Ok(()),
    };
    let organization = sqlx::query_scalar("select organization_id from environments where id = $1").bind(id).fetch_one(&mut *db).await?;
    queue(db, organization, what, json!({"event": format!("environment.{what}"), "environment": id, "message": message})).await
}

/// Only what is needed to follow up, and nothing that is secret in Veyra.
fn short(message: &str) -> String {
    match message.char_indices().nth(400) {
        Some((at, _)) => format!("{}…", &message[..at]),
        None => message.into(),
    }
}

fn slack(body: &Value) -> Value {
    let plain = |v: &Value| v.as_str().unwrap_or_default().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let message = plain(&body["message"]);
    let about = if body["cluster"].is_object() { &body["cluster"] } else { &body["environment"] };
    let name = match about["url"].as_str() {
        Some(url) => format!("*<{url}|{}>*", plain(&about["name"])),
        None => format!("*{}*", plain(&about["name"])),
    };
    let from = format!("\n{}, `{}`", plain(&about["application"]), plain(&about["branch"]));
    let text = match body["event"].as_str().unwrap_or_default() {
        "environment.ready" => format!(":white_check_mark: {name} is ready. <{}|Open preview>{from}", plain(&about["preview_url"])),
        "environment.failed" => format!(":x: {name} failed: {message}{from}"),
        "environment.expiring" => format!(":hourglass_flowing_sand: {name} ends within the hour. Extend it to keep it.{from}"),
        "cluster.disconnected" => format!(":warning: Cluster {name} stopped answering. Previews on it cannot be changed until it is back."),
        "cluster.connected" => format!(":white_check_mark: Cluster {name} is back."),
        _ => format!(":wave: {message}"),
    };
    json!({"text": text, "unfurl_links": false})
}

impl Engine {
    /// Says once that a cluster is away, and once that it is back. Short gaps are not worth a word.
    pub(crate) async fn watch_clusters(&self) -> Result<()> {
        let mut tx = self.db.begin().await?;
        let changed: Vec<(Uuid, Uuid, bool)> = sqlx::query_as(
            "update clusters set told_away = not told_away where deleted_at is null and draining_at is null and case when told_away
                 then status in ('connected', 'deployed')
                 else status = 'unreachable' or (status = 'disconnected' and last_heartbeat_at < now() - interval '3 minutes') end
             returning id, organization_id, told_away",
        )
        .fetch_all(&mut *tx)
        .await?;
        for (id, organization, away) in changed {
            let event = if away { "cluster.disconnected" } else { "cluster.connected" };
            queue(&mut tx, organization, "cluster", json!({"event": event, "cluster": id})).await?;
        }
        Ok(tx.commit().await?)
    }

    pub(crate) async fn run_announce(&self, job: &Job) -> Result<()> {
        let channel: Uuid = serde_json::from_value(job.payload["channel"].clone())?;
        let mut body = json!({"event": job.payload["event"], "at": job.payload["at"]});
        let link = |path: String| self.public_url.as_ref().map(|u| format!("{u}{path}"));
        if let Some(id) = job.payload["environment"].as_str() {
            let env = fetch!(&self.db, Environment, "environments", id.parse::<Uuid>()?).await?.context("environment is gone")?;
            let application: String = sqlx::query_scalar("select name from applications where id = $1").bind(env.application_id).fetch_one(&self.db).await?;
            body["message"] = short(job.payload["message"].as_str().unwrap_or_default()).into();
            body["environment"] = json!({"id": env.id, "name": env.name, "application": application, "branch": env.source_branch, "commit": env.source_commit_sha,
                "pull_request": env.pull_request_number, "preview_url": env.preview_url, "expires_at": env.expires_at, "url": link(format!("/environments/{}", env.id))});
        } else if let Some(id) = job.payload["cluster"].as_str() {
            let c = fetch!(&self.db, Cluster, "clusters", id.parse::<Uuid>()?).await?.context("cluster is gone")?;
            body["cluster"] = json!({"id": c.id, "name": c.name, "url": link(format!("/clusters/{}", c.id))});
        }
        match self.announce(channel, &job.key, &body).await? {
            // A refusal is shown beside the channel; asking the same again would not change it.
            Err(e) if e.again && !job.is_last_attempt() => Err(anyhow!(e.message)),
            _ => Ok(()),
        }
    }

    /// Delivers one message and remembers how it went.
    pub async fn announce(&self, channel: Uuid, delivery: &str, body: &Value) -> Result<Result<(), Undelivered>> {
        let c: Option<Channel> = sqlx::query_as("select id, kind, url_encrypted, secret_encrypted from notification_channels where id = $1")
            .bind(channel)
            .fetch_optional(&self.db)
            .await?;
        // Removed in the meantime.
        let Some(c) = c else { return Ok(Ok(())) };
        let sent = self.send(&c, delivery, body).await?;
        let problem = sent.as_ref().err().map(|e| &e.message);
        sqlx::query("update notification_channels set problem = $2, delivered_at = case when $2 is null then now() else delivered_at end where id = $1")
            .bind(channel)
            .bind(problem)
            .execute(&self.db)
            .await?;
        Ok(sent)
    }

    async fn send(&self, c: &Channel, delivery: &str, body: &Value) -> Result<Result<(), Undelivered>> {
        let url = self.cipher.open(&channel_context(c.id, "url"), &c.url_encrypted)?;
        let url = match self.outside.check(&url) {
            Ok(url) => url,
            Err(e) => return Ok(Err(Undelivered { message: e.into(), again: false })),
        };
        let text = if c.kind == "slack" { slack(body) } else { body.clone() }.to_string();
        let mut request = self.outside.client.post(url).header("content-type", "application/json").header("user-agent", "Veyra");
        if let Some(secret) = &c.secret_encrypted {
            let mut mac = Hmac::<sha2::Sha256>::new_from_slice(self.cipher.open(&channel_context(c.id, "secret"), secret)?.as_bytes()).expect("any length");
            mac.update(text.as_bytes());
            request = request
                .header("x-veyra-signature-256", format!("sha256={}", hex::encode(mac.finalize().into_bytes())))
                .header("x-veyra-delivery", delivery.trim_start_matches("announce:"));
        }
        Ok(match request.body(text).send().await {
            Ok(r) if r.status().is_success() => Ok(()),
            Ok(r) => {
                let status = r.status();
                Err(Undelivered { message: format!("it answered {}", status.as_u16()), again: status.is_server_error() || matches!(status.as_u16(), 408 | 429) })
            }
            // Without the address, which can be a secret in itself.
            Err(e) => Err(Undelivered { again: true, message: why(&e.without_url()) }),
        })
    }
}

/// The innermost reason; the ones around it only say that sending failed.
fn why(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        return "it did not answer within 10 seconds".into();
    }
    let mut inner: &dyn std::error::Error = e;
    while let Some(next) = inner.source() {
        inner = next;
    }
    format!("could not connect: {inner}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_public_internet() {
        for inside in ["127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "224.0.0.1", "255.255.255.255",
            "::1", "::", "fd00:ec2::254", "fe80::1", "::ffff:169.254.169.254", "64:ff9b::a9fe:a9fe", "2002:a9fe:a9fe::1", "2001:db8::1"] {
            assert!(!is_public(inside.parse().unwrap()), "{inside}");
        }
        for outside in ["1.1.1.1", "100.128.0.1", "172.32.0.1", "2606:4700::1111"] {
            assert!(is_public(outside.parse().unwrap()), "{outside}");
        }
        let guarded = Outside::new(false);
        for bad in ["http://hooks.slack.com/x", "https://169.254.169.254/latest", "https://2852039166/", "https://0x7f.1/", "https://[::1]/", "https://[::ffff:10.0.0.1]/", "file:///etc/passwd", "x"] {
            assert!(guarded.check(bad).is_err(), "{bad}");
        }
        assert!(guarded.check("https://hooks.slack.com/services/x").is_ok());
        assert!(Outside::new(true).check("http://127.0.0.1:9/").is_ok());
    }

    #[tokio::test]
    async fn a_name_that_leads_inside_is_refused() {
        let e = Outside::new(false).client.post("https://localhost:1/").send().await.unwrap_err();
        assert!(why(&e).contains("not on the public internet"), "{}", why(&e));
    }

    #[test]
    fn slack_text_cannot_be_forged() {
        let body = json!({"event": "environment.failed", "message": "a <!channel> & b", "environment": {"name": "<x|y>", "application": "Shop", "branch": "main"}});
        assert_eq!(slack(&body)["text"], ":x: *&lt;x|y&gt;* failed: a &lt;!channel&gt; &amp; b\nShop, `main`");
    }
}
