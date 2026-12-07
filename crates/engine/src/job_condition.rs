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
    let template = crate::template::expression(text)?;
    let inner = template.as_deref().unwrap_or(text);
    if inner.is_empty() {
        return Ok(None);
    }
    let mut expr = Expr::parse(inner)?;
    if matches!(&expr.inner, Expr::Call(call) if call.func == Function::Success) {
        return Ok(None);
    }
    let has_status_check = bind_context(&mut expr, &[("github", github)])?;
    let value = expr
        .consteval()
        .ok_or_else(|| anyhow::anyhow!("unsupported job condition {text}"))?;
    // An explicit status check suppresses the implicit success() dependency gate.
    let run = value.as_boolean();
    Ok((has_status_check || !run).then_some(run))
}

pub(crate) fn boolean_setting(value: &Value, github: &Value, matrix: &Value) -> Result<bool> {
    if let Some(b) = value.as_bool() {
        return Ok(b);
    }
    let expression = value
        .as_str()
        .and_then(|text| text.trim().strip_prefix("${{"))
        .and_then(|text| text.strip_suffix("}}"))
        .ok_or_else(|| anyhow::anyhow!("expected a boolean or an Actions expression"))?;
    let mut expr = Expr::parse(expression.trim())?;
    let has_status_check = bind_context(&mut expr, &[("github", github), ("matrix", matrix)])?;
    ensure!(!has_status_check, "job settings cannot use status checks");
    match expr.consteval() {
        Some(github_actions_expressions::Evaluation::Boolean(b)) => Ok(b),
        _ => bail!("job setting requires a boolean result"),
    }
}

/// Bind values and report any explicit status check in the authored syntax tree.
fn bind_context(expr: &mut SpannedExpr<'_>, contexts: &[(&str, &Value)]) -> Result<bool> {
    let mut has_status_check = false;
    match &mut expr.inner {
        Expr::Context(context) => {
            let (head, path) = context
                .parts
                .split_first()
                .ok_or_else(|| anyhow::anyhow!("empty context"))?;
            let Expr::Identifier(id) = &head.inner else {
                bail!("invalid job expression context");
            };
            let mut field = contexts
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(id.as_str()))
                .map(|(_, v)| *v)
                .ok_or_else(|| anyhow::anyhow!("unsupported job expression context"))?;
            ensure!(field.is_object(), "missing job expression context");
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
            has_status_check = bind_context(&mut op.lhs, contexts)?;
            has_status_check |= bind_context(&mut op.rhs, contexts)?;
        }
        Expr::UnExpr { expr, .. } => has_status_check = bind_context(expr, contexts)?,
        Expr::Call(call) if call.func == Function::Always => {
            expr.inner = Expr::Literal(Literal::Boolean(true));
            has_status_check = true;
        }
        Expr::Call(call) => {
            ensure!(
                matches!(
                    call.func,
                    Function::StartsWith
                        | Function::EndsWith
                        | Function::Contains
                        | Function::Format
                        | Function::ToJSON
                        | Function::FromJSON
                ),
                "unsupported function in job condition"
            );
            for arg in &mut call.args {
                has_status_check |= bind_context(arg, contexts)?;
            }
        }
        _ => {}
    }
    Ok(has_status_check)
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
            ("${{ false }}", Some(false)),
            ("false || ${{ false }}", None),
            ("{${{ github.event['a-b'] }}} and it's ${{ true }}", None),
            ("${{ '' }}${{ '' }}", Some(false)),
        ] {
            assert_eq!(condition(Some(&json!(expr)), &event).unwrap(), expected);
        }
        assert!(condition(Some(&json!("needs.previous.result")), &event).is_err());
        assert!(boolean_setting(&json!("${{ !always() }}"), &event, &json!({})).is_err());
    }
}
