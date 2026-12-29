//! Deterministic, Kubernetes-safe names.
use uuid::Uuid;

/// Lowercase DNS-label characters only; runs of anything else become one dash.
pub fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() { "env".into() } else { out.into() }
}

pub fn is_slug(s: &str) -> bool {
    s.len() <= 40 && slugify(s) == s
}

fn cut(s: &str, max: usize) -> &str {
    s[..s.len().min(max)].trim_end_matches('-')
}

pub fn short_id(id: Uuid) -> String {
    id.simple().to_string()[..8].into()
}

pub fn environment_name(source: &str) -> String {
    cut(&slugify(source), 40).into()
}

/// Same name plus an id, for when two sources normalize to one slug.
pub fn disambiguate(name: &str, id: Uuid) -> String {
    format!("{}-{}", cut(name, 31), short_id(id))
}

pub fn namespace(org: &str, project: &str, app: &str, env: &str, id: Uuid) -> String {
    let base = format!("org-{org}-{project}-{app}-{env}");
    format!("{}-{}", cut(&base, 54), short_id(id))
}

/// An application with its own preview domain gets the bare name; on a shared
/// cluster domain the application and id keep the host unique.
pub fn hostname(env: &str, app: &str, id: Uuid, app_domain: Option<&str>, cluster_domain: &str) -> String {
    match app_domain {
        Some(d) => format!("{env}.{d}"),
        None => format!("{}-{}-{}.{cluster_domain}", cut(env, 34), cut(app, 18), short_id(id)),
    }
}

/// One DNS label from a template with `{{name}}` in it. A long one keeps its start and gets a hash.
pub fn label(template: &str, values: &[(&str, &str)]) -> String {
    let (mut text, mut rest) = (String::new(), template);
    while let Some((before, after)) = rest.split_once("{{") {
        let (name, after) = after.split_once("}}").unwrap_or((after, ""));
        text.push_str(before);
        text.push_str(values.iter().find(|(n, _)| *n == name.trim()).map_or("", |(_, v)| v));
        rest = after;
    }
    let slug = slugify(&(text + rest));
    if slug.len() <= 63 { slug } else { format!("{}-{}", cut(&slug, 54), &crate::crypto::sha256_hex(&slug)[..8]) }
}

pub fn is_hostname(s: &str) -> bool {
    s.len() <= 180
        && s.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// `owner/name`, using only characters GitHub allows.
pub fn is_repository(s: &str) -> bool {
    let part = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    matches!(s.split_once('/'), Some((o, n)) if part(o) && part(n))
}

pub fn is_commit_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The subset of `git check-ref-format` that keeps a branch safe in URLs and commands.
pub fn is_branch(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && !s.starts_with(['-', '/', '.'])
        && !s.ends_with(['/', '.'])
        && !s.ends_with(".lock")
        && !s.contains("..")
        && !s.contains("//")
        && !s.contains("@{")
        && !s.chars().any(|c| c.is_control() || " ~^:?*[\\#".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_dns_labels() {
        assert_eq!(slugify("feature/Payment__v2"), "feature-payment-v2");
        assert_eq!(slugify("///"), "env");
        assert_eq!(slugify("ünïcode/x"), "n-code-x");
        let id = Uuid::new_v4();
        let long = "x".repeat(300);
        for s in ["feature/payment", &long, "a/-/b"] {
            let env = environment_name(s);
            let (org, app) = ("o".repeat(40), "a".repeat(40));
            for n in [
                namespace(&org, "ecommerce", &app, &env, id),
                hostname(&env, &app, id, None, "p.example.com").split('.').next().unwrap().into(),
                disambiguate(&env, id),
            ] {
                assert!(n.len() <= 63 && slugify(&n) == n, "{n}");
            }
        }
        assert_eq!(hostname("pr-102", "shop", id, Some("preview.example.com"), "c"), "pr-102.preview.example.com");
    }

    #[test]
    fn templates_make_one_label() {
        let v = [("n", "Feature/Pay"), ("p", "shop")];
        assert_eq!(label("{{ n }}-{{p}}", &v), "feature-pay-shop");
        assert_eq!(label("{{gone}}-{{p}}", &v), "shop");
        let (a, b) = (label("{{n}}", &[("n", &"x".repeat(80))]), label("{{n}}", &[("n", &"x".repeat(81))]));
        assert!(a.len() <= 63 && a != b, "cut names stay apart");
    }

    #[test]
    fn rejects_hostile_refs() {
        assert!(is_branch("feature/payment"));
        for b in ["", "--upload-pack=x", "a..b", "a b", "a#b:c", "x.lock", "a\nb"] {
            assert!(!is_branch(b), "{b}");
        }
        assert!(is_repository("acme/store.front"));
        for r in ["acme", "acme/../x", "acme/..", "a/b/c", "a/b?x"] {
            assert!(!is_repository(r), "{r}");
        }
        assert!(!is_commit_sha("abc123"));
    }
}
