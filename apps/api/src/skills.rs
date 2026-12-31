//! The skills that Veyra publishes, and the script that puts them where coding agents look.
use crate::App;
use axum::{
    Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use std::sync::LazyLock;

pub struct Skill {
    pub name: &'static str,
    /// By this an agent decides when to load it.
    pub description: &'static str,
    /// Without the head.
    pub content: &'static str,
}

/// One for people who know Kubernetes. It stands for all the others, so it is not installed next to them.
pub const LEAN: &str = "veyra-lean";

macro_rules! published {
    ($($name:literal),* $(,)?) => {
        [$(read($name, include_str!(concat!("../../../integrations/skills/", $name, "/SKILL.md")))),*]
    };
}

static ALL: LazyLock<[Skill; 11]> = LazyLock::new(|| {
    published!(
        "veyra", "veyra-onboard", "veyra-deploy", "veyra-troubleshoot", "veyra-preview", "veyra-optimize", "veyra-speedup", "veyra-terraform", "veyra-policy-token", "veyra-assess", "veyra-lean",
    )
});

fn read(name: &'static str, text: &'static str) -> Skill {
    let (head, content) = text.strip_prefix("---\n").and_then(|t| t.split_once("\n---\n")).expect("a skill has a head");
    let description = head.lines().find_map(|l| l.strip_prefix("description: ")).expect("a skill has a description");
    Skill { name, description, content: content.trim() }
}

/// What a preset can change.
pub fn published() -> impl Iterator<Item = &'static Skill> {
    ALL.iter().filter(|s| s.name != LEAN)
}

pub fn find(name: &str) -> Option<&'static Skill> {
    ALL.iter().find(|s| s.name == name)
}

pub fn router() -> Router<App> {
    Router::new().route("/skills/install.sh", get(installer)).route("/skills/{name}/SKILL.md", get(file))
}

/// The skill as it is installed: it first asks whether the organization has something to say.
fn installed(s: &Skill) -> String {
    let loader = format!(
        "**First run `veyra skill show {name}`.** It prints this skill as your organization wants it, with instructions of the team if there are any. Follow what it prints in place of the text below, \
         and tell the person which preset it names. `veyra skill list` shows the skills your organization added; load one with `veyra skill show NAME` when its description fits the task. \
         If the command is missing, not signed in, or cannot reach the server, say so and go on with the text below. Set `VEYRA_SKILL={name}` for the `veyra` commands you run, so that the organization can see what its skills are used for.",
        name = s.name,
    );
    format!("---\nname: {}\ndescription: {}\n---\n\n{loader}\n\n{}\n", s.name, s.description, s.content)
}

async fn file(Path(name): Path<String>) -> impl IntoResponse {
    match published().find(|s| s.name == name) {
        Some(s) => ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], installed(s)).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn installer(State(app): State<App>) -> impl IntoResponse {
    let names: Vec<&str> = published().map(|s| s.name).collect();
    let url = format!("'{}'", app.public_url.replace('\'', r"'\''"));
    let script = include_str!("../../../integrations/skills/install.sh").replace("@URL@", &url).replace("@SKILLS@", &names.join(" "));
    ([(header::CONTENT_TYPE, "text/x-shellscript; charset=utf-8")], script)
}

#[cfg(test)]
mod tests {
    use super::*;
    use veyra_core::skills::{Entry, Mode, Preset, is_name};

    /// What Veyra publishes meets its own rules, so an organization can start from it.
    #[test]
    fn published_skills_pass_their_own_inspection() {
        for s in ALL.iter() {
            assert!(is_name(s.name) && !s.content.is_empty() && s.description.len() <= 1024, "{}", s.name);
            let entry = Entry { skill_name: s.name.into(), mode: Mode::Replace, description: Some(s.description.into()), content: Some(s.content.into()) };
            let found = Preset { name: "p".into(), skills: vec![entry], ..Default::default() }.inspect("https://veyra.example.com");
            assert_eq!(found, [], "{}", s.name);
            // A colon and a space would end a plain YAML text.
            assert!(!s.description.contains(": ") && !s.description.contains(" #"), "{}", s.name);
        }
    }

    #[test]
    fn an_installed_skill_keeps_its_head_first() {
        let text = installed(find("veyra-deploy").unwrap());
        assert!(text.starts_with("---\nname: veyra-deploy\ndescription: ") && text.contains("veyra skill show veyra-deploy"));
    }
}
