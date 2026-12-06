//! Evaluate event-dependent job guards before compiling dependency edges.
use anyhow::{Result, bail, ensure};
use github_actions_expressions::{Expr, SpannedExpr, call::Function, literal::Literal};
use serde_json::Value;

pub(crate) fn condition(value: Option<&Value>, github: &Value) -> Result<Option<bool>> {
    let text = match value {
        None | Some(Value::Null | Value::Bool(true)) => return Ok(None),
        Some(Value::Bool(false)) => return Ok(Some(false)),
        Some(Value::Number(number)) => return Ok((number.as_f64() == Some(0.)).then_some(false)),
        Some(Value::String(text)) => text.trim(),
        _ => bail!("invalid job condition"),
    };
    let inner = text
        .strip_prefix("${{")
        .and_then(|s| s.strip_suffix("}}"))
        .unwrap_or(text)
        .trim();
    if inner.is_empty() {
        return Ok(None);
    }
    let mut expr = Expr::parse(inner)?;
    if let Expr::Call(call) = &expr.inner {
        match call.func {
            Function::Always => return Ok(Some(true)),
            Function::Success => return Ok(None),
            _ => {}
        }
    }
    bind_event(&mut expr, github)?;
    let value = expr
        .consteval()
        .ok_or_else(|| anyhow::anyhow!("unsupported job condition {text}"))?;
    // A true event predicate still depends on the success of upstream jobs.
    Ok((!value.as_boolean()).then_some(false))
}

fn bind_event(expr: &mut SpannedExpr<'_>, github: &Value) -> Result<()> {
    match &mut expr.inner {
        Expr::Context(context) => {
            let (head, path) = context
                .parts
                .split_first()
                .ok_or_else(|| anyhow::anyhow!("empty context"))?;
            ensure!(
                matches!(&head.inner, Expr::Identifier(id) if id.as_str().eq_ignore_ascii_case("github")),
                "unsupported job condition context"
            );
            ensure!(github.is_object(), "job condition requires an event");
            let mut field = github;
            for part in path {
                let key = match &part.inner {
                    Expr::Identifier(id) => id.as_str(),
                    Expr::Index(index) => match &index.inner {
                        Expr::Literal(Literal::String(s)) => s.as_ref(),
                        _ => bail!("unsupported event index"),
                    },
                    _ => bail!("unsupported event selector"),
                };
                field = field
                    .as_object()
                    .and_then(|obj| obj.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)))
                    .map_or(&Value::Null, |(_, v)| v);
            }
            expr.inner = Expr::Literal(match field {
                Value::Null => Literal::Null,
                Value::String(s) => Literal::String(s.clone().into()),
                Value::Bool(b) => Literal::Boolean(*b),
                Value::Number(n) => Literal::Number(
                    n.as_f64()
                        .ok_or_else(|| anyhow::anyhow!("invalid event number"))?,
                ),
                _ => bail!("expected scalar event field in job condition"),
            });
        }
        Expr::BinExpr(op) => {
            bind_event(&mut op.lhs, github)?;
            bind_event(&mut op.rhs, github)?;
        }
        Expr::UnExpr { expr, .. } => bind_event(expr, github)?,
        Expr::Call(call) => {
            ensure!(
                matches!(
                    call.func,
                    Function::StartsWith | Function::EndsWith | Function::Contains
                ),
                "unsupported function in job condition"
            );
            for arg in &mut call.args {
                bind_event(arg, github)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn event_values_are_data_and_matching_jobs_keep_the_dependency_gate() {
        let event = json!({"repository":"octo/app","event":{"a-b":"it's true || false"}});
        for (expr, expected) in [
            ("github.repository == 'OCTO/app'", None),
            ("github.repository != 'octo/app'", Some(false)),
            ("github.event['a-b'] == 'it''s true || false'", None),
            ("github.event.missing", Some(false)),
            ("!startsWith(github.Repository, 'other/') && 2 > 1", None),
            ("always()", Some(true)),
        ] {
            assert_eq!(condition(Some(&json!(expr)), &event).unwrap(), expected);
        }
        assert!(condition(Some(&json!("needs.previous.result")), &event).is_err());
    }
}
