//! The image-generation request attached to a runner job.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(try_from = "AuthoredSnapshot", rename_all = "kebab-case")]
pub struct ImageSnapshot {
    image_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(rename = "if", skip_serializing_if = "Option::is_none")]
    condition: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged, rename_all_fields = "kebab-case", deny_unknown_fields)]
enum AuthoredSnapshot {
    Name(String),
    Options {
        image_name: String,
        version: Option<String>,
        #[serde(rename = "if")]
        condition: Option<String>,
    },
}

impl TryFrom<AuthoredSnapshot> for ImageSnapshot {
    type Error = anyhow::Error;

    fn try_from(authored: AuthoredSnapshot) -> Result<Self> {
        let (image_name, version, condition) = match authored {
            AuthoredSnapshot::Name(name) => (name, None, None),
            AuthoredSnapshot::Options {
                image_name,
                version,
                condition,
            } => (image_name, version, condition),
        };
        ensure!(
            !image_name.trim().is_empty() && !image_name.contains("${{"),
            "snapshot image-name must be a nonempty literal"
        );
        if let Some(version) = &version {
            let major = version
                .strip_suffix(".*")
                .context("snapshot version must be MAJOR.*")?;
            ensure!(
                major.bytes().all(|c| c.is_ascii_digit()) && major.parse::<i32>().is_ok(),
                "invalid snapshot major version"
            );
        }
        let condition = condition
            .map(|source| {
                let expression = match crate::template::expression(&source)? {
                    Some(expression) => expression.into_owned(),
                    None => source,
                };
                github_actions_expressions::Expr::parse(&expression)?;
                Ok::<_, anyhow::Error>(expression)
            })
            .transpose()?;
        Ok(Self {
            image_name,
            version,
            condition,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn both_forms_round_trip_through_a_single_validated_request() {
        let named = serde_json::from_value::<ImageSnapshot>(json!("ci-image")).unwrap();
        assert_eq!(
            serde_json::to_value(named).unwrap(),
            json!({"image-name":"ci-image"})
        );
        let mapping = json!({"image-name":"ci-image","version":"2.*","if":"steps.check.conclusion == 'success'"});
        let mut wrapped = mapping.clone();
        wrapped["if"] = json!("${{ steps.check.conclusion == 'success' }}");
        for source in [mapping.clone(), wrapped] {
            let snapshot = serde_json::from_value::<ImageSnapshot>(source).unwrap();
            assert_eq!(serde_json::to_value(snapshot).unwrap(), mapping);
        }
        for invalid in [
            json!(" "),
            json!({}),
            json!({"image-name":"ci","version":"2.0.0"}),
            json!({"image-name":"ci","unknown":42}),
            json!({"image-name":"ci","version":"-1.*"}),
            json!({"image-name":"ci","if":"steps."}),
        ] {
            assert!(
                serde_json::from_value::<ImageSnapshot>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }
    }
}
