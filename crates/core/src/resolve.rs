//! Turns the variables of a spec into values for one environment. Whatever contains
//! a secret, directly or through another variable, is a secret itself.
use crate::spec::{Database, Engine, Part, Service, Spec, parse};
use std::collections::BTreeMap;

/// Name of a PostgreSQL database and of its user. Every environment has servers of its own.
pub const DATABASE_NAME: &str = "app";
/// Stands in for a service where an environment keeps the values of its secret parameters.
/// Not a service name, so it never meets one.
pub const PARAMETERS: &str = "#parameters";

/// By `(service, key)` or `(connection, name)`.
pub type Pairs = BTreeMap<(String, String), String>;

#[derive(Default)]
pub struct Context {
    /// `environment.id` and the like, by their whole path.
    pub facts: BTreeMap<String, String>,
    /// Address of each public service.
    pub urls: BTreeMap<String, String>,
    /// Secrets that belong to this environment: passwords, generated values and overrides.
    pub own: Pairs,
    /// Secrets kept elsewhere.
    pub external: Pairs,
}

/// Values of one service, plain and secret.
pub type Values = (BTreeMap<String, String>, BTreeMap<String, String>);

pub fn resolve(spec: &Spec, c: &Context) -> Result<BTreeMap<String, Values>, String> {
    let mut all = BTreeMap::new();
    for s in &spec.services {
        let (mut plain, mut secret) = Values::default();
        if let Service::Database(d) = s {
            if d.engine == Engine::Postgresql {
                secret.insert("POSTGRES_DB".into(), DATABASE_NAME.into());
                secret.insert("POSTGRES_USER".into(), DATABASE_NAME.into());
            }
            secret.insert(d.engine.password_key().into(), password(d, c)?);
        } else {
            let added = c.own.keys().filter(|(service, _)| service == s.name()).map(|(_, key)| key);
            for key in s.variables().iter().map(|v| &v.key).chain(added) {
                let (value, is_secret) = variable(spec, c, s, key, 0).map_err(|e| format!("{}.{key}: {e}", s.name()))?;
                if is_secret { &mut secret } else { &mut plain }.insert(key.clone(), value);
            }
        }
        all.insert(s.name().to_owned(), (plain, secret));
    }
    Ok(all)
}

/// The files of each service that has any, in the order of the spec.
pub fn files(spec: &Spec, c: &Context) -> Result<BTreeMap<String, Vec<String>>, String> {
    spec.services.iter().filter(|s| !s.files().is_empty()).map(|s| {
        let contents = s.files().iter().map(|f| {
            parse(&f.content).and_then(|parts| render(spec, c, s, parts, 0)).map(|(text, _)| text).map_err(|e| format!("{} in {}: {e}", f.path, s.name()))
        });
        Ok((s.name().to_owned(), contents.collect::<Result<_, String>>()?))
    }).collect()
}

fn password(d: &Database, c: &Context) -> Result<String, String> {
    c.own.get(&(d.name.clone(), d.engine.password_key().to_owned())).cloned().ok_or(format!("the password of {} is missing", d.name))
}

fn variable(spec: &Spec, c: &Context, s: &Service, key: &str, depth: usize) -> Result<(String, bool), String> {
    if let Some(v) = c.own.get(&(s.name().to_owned(), key.to_owned())) {
        return Ok((v.clone(), true));
    }
    let v = s.variables().iter().find(|v| v.key == key).ok_or(format!("there is no variable {key}"))?;
    if depth > s.variables().len() {
        return Err("variables refer to each other in a circle".into());
    }
    if let Some(r) = &v.secret_ref {
        let value = c.external.get(&(r.connection.clone(), r.name.clone()));
        return Ok((value.ok_or(format!("{} has no secret {}", r.connection, r.name))?.clone(), true));
    }
    if v.generated.is_some() {
        return Err("its generated value is missing".into());
    }
    render(spec, c, s, v.parts()?, depth)
}

/// Puts the pieces together, and tells whether any of them is a secret.
fn render(spec: &Spec, c: &Context, s: &Service, parts: Vec<Part>, depth: usize) -> Result<(String, bool), String> {
    let (mut out, mut secret) = (String::new(), false);
    for part in parts {
        match part {
            Part::Text(t) => out.push_str(&t),
            Part::Reference(path) => {
                let (value, is_secret) = reference(spec, c, s, &path, depth)?;
                out.push_str(&value);
                secret |= is_secret;
            }
        }
    }
    Ok((out, secret))
}

fn reference(spec: &Spec, c: &Context, s: &Service, path: &[String], depth: usize) -> Result<(String, bool), String> {
    let whole = path.join(".");
    let missing = || format!("'{whole}' has no value");
    match path.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["variables", key] => variable(spec, c, s, key, depth + 1),
        ["parameters", name] => match spec.parameter(name) {
            Some(p) if p.secret => Ok((c.own.get(&(PARAMETERS.to_owned(), (*name).to_owned())).ok_or_else(missing)?.clone(), true)),
            Some(p) => Ok((p.default.clone().ok_or_else(missing)?, false)),
            None => Err(missing()),
        },
        ["services", name, attribute] => match (spec.service(name), attribute) {
            (Some(_), "host") => Ok((name.to_owned(), false)),
            (Some(Service::Container(t)), "port") => Ok((t.port.to_string(), false)),
            (Some(Service::Container(t)), "internal_url") => Ok((format!("http://{name}:{}", t.port), false)),
            (Some(Service::Container(_)), "public_url") => Ok((c.urls.get(name).ok_or_else(missing)?.clone(), false)),
            (Some(Service::Database(d)), "port") => Ok((d.engine.port().to_string(), false)),
            (Some(Service::Database(Database { engine: Engine::Postgresql, .. })), "database" | "username") => Ok((DATABASE_NAME.into(), false)),
            (Some(Service::Database(d)), "password") => Ok((password(d, c)?, true)),
            // The password is made of characters that need no encoding.
            (Some(Service::Database(d)), "connection_url") => {
                let (password, port) = (password(d, c)?, d.engine.port());
                Ok((match d.engine {
                    Engine::Postgresql => format!("postgres://{DATABASE_NAME}:{password}@{name}:{port}/{DATABASE_NAME}"),
                    // Without a user, which some clients take for one of Redis' own.
                    Engine::Redis => format!("redis://:{password}@{name}:{port}"),
                }, true))
            }
            _ => Err(missing()),
        },
        _ => Ok((c.facts.get(&whole).ok_or_else(missing)?.clone(), false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn secrets_stay_secret_through_references() {
        let spec: Spec = serde_json::from_value(json!({"services": [
            {"name": "db", "type": "database", "engine": "postgresql", "version": "16", "storage": {"size": "1Gi"}},
            {"name": "cache", "type": "database", "engine": "redis", "version": "8", "storage": {"size": "1Gi"}},
            {"name": "api", "type": "container", "image": {"repository": "api"}, "port": 81},
            {"name": "web", "type": "container", "image": {"repository": "web"}, "port": 80, "exposure": "public", "variables": [
                {"key": "URL", "alias": "services.db.connection_url"},
                {"key": "DSN", "value": "${{ variables.URL }}?sslmode=disable"},
                {"key": "API", "value": "${{ services.api.internal_url }}/v1 for ${{ environment.name }}"},
                {"key": "SELF", "alias": "services.web.public_url"},
                {"key": "CACHE", "alias": "services.cache.connection_url"},
                {"key": "KEY", "secret_ref": {"connection": "vault", "name": "K"}},
                {"key": "SALT", "generated": 16},
                {"key": "MODE", "value": "a"}]}]})).unwrap();
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        let mut c = Context {
            facts: [("environment.name".to_owned(), "one".to_owned())].into(),
            urls: [("web".to_owned(), "https://one.test".to_owned())].into(),
            own: [(pair("db", "POSTGRES_PASSWORD"), "pw".to_owned()), (pair("cache", "REDIS_PASSWORD"), "rw".into()), (pair("web", "SALT"), "s".into()), (pair("web", "MODE"), "hidden".into()), (pair("web", "EXTRA"), "x".into())].into(),
            external: [(pair("vault", "K"), "k".to_owned())].into(),
        };
        let all = resolve(&spec, &c).unwrap();
        let (plain, secret) = &all["web"];
        assert_eq!(json!(plain), json!({"API": "http://api:81/v1 for one", "SELF": "https://one.test"}));
        assert_eq!(json!(secret), json!({"DSN": "postgres://app:pw@db:5432/app?sslmode=disable", "URL": "postgres://app:pw@db:5432/app", "CACHE": "redis://:rw@cache:6379",
            "KEY": "k", "SALT": "s", "MODE": "hidden", "EXTRA": "x"}), "an override replaces or adds");
        assert_eq!(all["db"].1["POSTGRES_PASSWORD"], "pw");
        assert_eq!(json!(all["cache"].1), json!({"REDIS_PASSWORD": "rw"}));
        c.external.clear();
        assert_eq!(resolve(&spec, &c).unwrap_err(), "web.KEY: vault has no secret K");
    }

    #[test]
    fn files_are_filled_in() {
        let spec: Spec = serde_json::from_value(json!({"services": [
            {"name": "db", "type": "database", "engine": "postgresql", "version": "16", "storage": {"size": "1Gi"}},
            {"name": "web", "type": "container", "image": {"repository": "web"}, "port": 80, "variables": [{"key": "MODE", "value": "a"}],
             "files": [{"path": "/a", "content": "url=${{ services.db.connection_url }}\nmode=${{ variables.MODE }}\n"}, {"path": "/b", "content": "plain"}]}]})).unwrap();
        let mut c = Context { own: [(("db".to_owned(), "POSTGRES_PASSWORD".to_owned()), "pw".to_owned())].into(), ..Default::default() };
        assert_eq!(json!(files(&spec, &c).unwrap()), json!({"web": ["url=postgres://app:pw@db:5432/app\nmode=a\n", "plain"]}));
        c.own.clear();
        assert_eq!(files(&spec, &c).unwrap_err(), "/a in web: the password of db is missing");
    }

    #[test]
    fn parameters_give_their_value() {
        let mut spec: Spec = serde_json::from_value(json!({
            "parameters": [{"name": "LEVEL", "default": "info"}, {"name": "TOKEN", "secret": true}],
            "services": [{"name": "web", "type": "container", "image": {"repository": "web"}, "port": 80, "variables": [
                {"key": "LOG", "value": "level=${{ parameters.LEVEL }}"},
                {"key": "AUTH", "value": "Bearer ${{ parameters.TOKEN }}"}]}]})).unwrap();
        let mut c = Context { own: [((PARAMETERS.to_owned(), "TOKEN".to_owned()), "t0k".to_owned())].into(), ..Default::default() };
        let all = resolve(&spec, &c).unwrap();
        assert_eq!(json!(all["web"]), json!([{"LOG": "level=info"}, {"AUTH": "Bearer t0k"}]), "a secret parameter makes its variable secret");
        assert!(!all.contains_key(PARAMETERS), "not a service");
        c.own.clear();
        assert_eq!(resolve(&spec, &c).unwrap_err(), "web.AUTH: 'parameters.TOKEN' has no value");
        spec.parameters[0].default = None;
        assert_eq!(resolve(&spec, &c).unwrap_err(), "web.LOG: 'parameters.LEVEL' has no value");
    }
}
