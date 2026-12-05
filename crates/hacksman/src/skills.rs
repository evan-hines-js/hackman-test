//! Match published skill groups at delivery, once the assigned agent and policy are known.
use playlet::policy::{Admission, Labels};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skills {
    #[serde(default)]
    pub platform: Labels,
    #[serde(default)]
    pub groups: BTreeMap<String, Group>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub selector: Labels,
    pub files: BTreeMap<String, String>,
}
enum Label<'a> {
    Platform(&'a str),
    Agent(&'a str),
    Enforced(&'a str),
    Excepted(&'a str),
}

impl<'a> Label<'a> {
    fn parse(label: &'a str, value: &str) -> Option<Self> {
        let (scope, key) = label.split_once('.')?;
        if value.is_empty()
            || key.is_empty()
            || key.len() > 128
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
        {
            return None;
        }
        match (scope, value) {
            ("platform", _) => Some(Self::Platform(key)),
            ("agent", _) => Some(Self::Agent(key)),
            ("security", "enforced") => Some(Self::Enforced(key)),
            ("security", "excepted") => Some(Self::Excepted(key)),
            _ => None,
        }
    }
    fn matches(&self, value: &str, platform: &Labels, admission: &Admission) -> bool {
        match *self {
            Self::Platform(k) => platform.get(k).is_some_and(|v| v == value),
            Self::Agent(k) => admission.labels.get(k).is_some_and(|v| v == value),
            Self::Enforced(k) => {
                admission.required.iter().any(|p| p == k)
                    && !admission.excepted.iter().any(|p| p == k)
            }
            Self::Excepted(k) => admission.excepted.iter().any(|p| p == k),
        }
    }
}
impl Group {
    pub fn validate_selector(&self) -> anyhow::Result<()> {
        for (key, value) in &self.selector {
            anyhow::ensure!(
                Label::parse(key, value).is_some(),
                "invalid label selector {key}"
            );
        }
        Ok(())
    }
}
impl Skills {
    pub fn maximum_instruction_bytes(&self) -> usize {
        self.groups
            .iter()
            .map(|(name, group)| {
                group
                    .files
                    .iter()
                    .map(|(path, body)| 10 + name.len() + path.len() + body.len())
                    .sum::<usize>()
            })
            .sum()
    }
    pub fn instructions(&self, admission: &Admission) -> String {
        let mut text = String::new();
        for (name, group) in &self.groups {
            if !group.selector.iter().all(|(key, value)| {
                Label::parse(key, value)
                    .is_some_and(|label| label.matches(value, &self.platform, admission))
            }) {
                continue;
            }
            for (path, body) in &group.files {
                text.push_str(&format!("\n\nSkill {name}/{path}\n{body}"));
            }
        }
        text
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selects_all_required_labels_against_the_admitted_agent() {
        let skills: Skills = serde_json::from_value(serde_json::json!({
            "platform":{"env":"lab"},
            "groups":{
                "always":{"selector":{},"files":{"all.md":"COMMON"}},
                "selected":{"selector":{"agent.role":"search","platform.env":"lab","security.baseline":"enforced"},"files":{"review.md":"SELECTED"}},
                "exception":{"selector":{"security.baseline":"excepted"},"files":{"except.md":"EXCEPTION"}}
            }
        })).unwrap();
        let mut admission = Admission {
            labels: Labels::from([("role".into(), "search".into())]),
            sandbox: Default::default(),
            required: vec!["baseline".into()],
            excepted: vec![],
        };
        assert!(skills.instructions(&admission).contains("SELECTED"));
        admission.labels.clear();
        assert!(!skills.instructions(&admission).contains("SELECTED"));
        admission.labels.insert("role".into(), "search".into());
        admission.excepted.push("baseline".into());
        let instructions = skills.instructions(&admission);
        assert!(instructions.contains("COMMON") && instructions.contains("EXCEPTION"));
        assert!(!instructions.contains("SELECTED"));
    }
}
