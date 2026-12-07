//! Evaluate event-dependent job guards before compiling dependency edges.
use anyhow::{Context, Result, bail, ensure};
use github_actions_expressions::{Expr, SpannedExpr, call::Function, literal::Literal};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

/// The scheduler waits for every dependency edge. This predicate determines
/// which of their conclusions are required once the join is complete.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(crate) enum JobGate {
    Never,
    Succeeded(BTreeSet<usize>),
    AnyUnsuccessful(BTreeSet<usize>),
    And(Box<Self>, Box<Self>),
}

impl JobGate {
    pub fn always() -> Self {
        Self::Succeeded(BTreeSet::new())
    }

    pub fn and(self, other: &Self) -> Self {
        if other == &Self::always() || &self == other {
            return self;
        }
        if self == Self::always() {
            return other.clone();
        }
        match (self, other) {
            (Self::Succeeded(mut required), Self::Succeeded(parent)) => {
                required.extend(parent);
                Self::Succeeded(required)
            }
            (Self::Never, _) | (_, Self::Never) => Self::Never,
            (left, right) => Self::And(Box::new(left), Box::new(right.clone())),
        }
    }

    pub fn rebase(&self, members: &impl Fn(usize) -> BTreeSet<usize>) -> Self {
        match self {
            Self::Never => Self::Never,
            Self::Succeeded(ids) => {
                Self::Succeeded(ids.iter().copied().flat_map(members).collect())
            }
            Self::AnyUnsuccessful(ids) => {
                Self::AnyUnsuccessful(ids.iter().copied().flat_map(members).collect())
            }
            Self::And(left, right) => left.rebase(members).and(&right.rebase(members)),
        }
    }

    pub fn expression(&self) -> String {
        match self {
            Self::Never => "false".into(),
            Self::Succeeded(ids) if ids.is_empty() => "true".into(),
            Self::Succeeded(ids) => ids
                .iter()
                .map(|i| format!("ok{i} = true"))
                .collect::<Vec<_>>()
                .join(" and "),
            Self::AnyUnsuccessful(ids) => ids
                .iter()
                .map(|i| format!("ok{i} = false"))
                .collect::<Vec<_>>()
                .join(" or "),
            Self::And(left, right) => {
                format!("({}) and ({})", left.expression(), right.expression())
            }
        }
    }
}

pub(crate) fn condition(
    value: Option<&Value>,
    github: &Value,
    dependencies: &BTreeMap<&str, Range<usize>>,
) -> Result<JobGate> {
    let implicit = || JobGate::Succeeded(dependencies.values().cloned().flatten().collect());
    let text = match value {
        None | Some(Value::Null | Value::Bool(true)) => return Ok(implicit()),
        Some(Value::Bool(false)) => return Ok(JobGate::Never),
        Some(Value::Number(number)) => {
            return Ok(if number.as_f64() == Some(0.) {
                JobGate::Never
            } else {
                implicit()
            });
        }
        Some(Value::String(text)) => text.trim(),
        _ => bail!("invalid job condition"),
    };
    let template = crate::template::expression(text)?;
    let inner = template.as_deref().unwrap_or(text);
    if inner.is_empty() {
        return Ok(implicit());
    }
    let expr = match Expr::parse(inner) {
        Ok(expr) => expr,
        Err(github_actions_expressions::Error::Call(
            github_actions_expressions::call::Error::Arity(Function::Success, _),
        )) => {
            return named_success(inner, github, dependencies);
        }
        Err(error) => return Err(error.into()),
    };
    // All zero-argument success() calls in one job observe the same result.
    // Fold the authored expression for the two possible outcomes of its join.
    let evaluate = |mut bound: SpannedExpr, success| -> Result<(bool, bool)> {
        let status = bind_context(&mut bound, &[("github", github)], Some(success))?;
        let value = bound
            .consteval()
            .with_context(|| format!("unsupported job condition {text}"))?;
        Ok((value.as_boolean(), status))
    };
    let (on_success, explicit) = evaluate(expr, true)?;
    if !explicit {
        return Ok(if on_success {
            implicit()
        } else {
            JobGate::Never
        });
    }
    let on_other = evaluate(Expr::parse(inner)?, false)?.0;
    Ok(match (on_success, on_other) {
        (true, true) => JobGate::always(),
        (false, false) => JobGate::Never,
        (true, false) => implicit(),
        (false, true) => {
            let ids: BTreeSet<_> = dependencies.values().cloned().flatten().collect();
            if ids.is_empty() {
                JobGate::Never
            } else {
                JobGate::AnyUnsuccessful(ids)
            }
        }
    })
}

// The shared expression parser implements the step-level, zero-argument
// status functions. Job-level success also accepts predecessor names.
fn named_success(
    source: &str,
    github: &Value,
    needs: &BTreeMap<&str, Range<usize>>,
) -> Result<JobGate> {
    let (func, tail) = source
        .split_once('(')
        .context("expected success(job, ...)")?;
    ensure!(
        func.trim().eq_ignore_ascii_case("success"),
        "unsupported compound named status check"
    );
    let args = tail
        .strip_suffix(')')
        .context("unterminated success check")?;
    let mut required = BTreeSet::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut quoted = false;
    for (index, ch) in args
        .char_indices()
        .chain(std::iter::once((args.len(), ',')))
    {
        match ch {
            '\'' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => {
                depth = depth
                    .checked_sub(1)
                    .context("unexpected closing parenthesis")?
            }
            ',' if !quoted && depth == 0 => {
                let mut arg = Expr::parse(args[start..index].trim())?;
                ensure!(
                    !bind_context(&mut arg, &[("github", github)], None)?,
                    "status check in job name"
                );
                let Some(github_actions_expressions::Evaluation::String(name)) = arg.consteval()
                else {
                    bail!("expected predecessor name in success check")
                };
                let indices = needs
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(&name))
                    .with_context(|| format!("success names unknown dependency {name}"))?
                    .1;
                required.extend(indices.clone());
                start = index + 1;
            }
            _ => {}
        }
    }
    ensure!(!quoted && depth == 0, "unterminated success argument");
    Ok(JobGate::Succeeded(required))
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
    match setting(expression, &[("github", github), ("matrix", matrix)])? {
        github_actions_expressions::Evaluation::Boolean(b) => Ok(b),
        _ => bail!("job setting requires a boolean result"),
    }
}

pub(crate) fn setting(
    expression: &str,
    contexts: &[(&str, &Value)],
) -> Result<github_actions_expressions::Evaluation> {
    let mut expr = Expr::parse(expression.trim())?;
    ensure!(
        !bind_context(&mut expr, contexts, None)?,
        "settings cannot use status checks"
    );
    expr.consteval().context("unsupported Actions setting")
}

/// Bind values and report any explicit status check in the authored syntax tree.
fn bind_context(
    expr: &mut SpannedExpr<'_>,
    contexts: &[(&str, &Value)],
    success: Option<bool>,
) -> Result<bool> {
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
            has_status_check = bind_context(&mut op.lhs, contexts, success)?;
            has_status_check |= bind_context(&mut op.rhs, contexts, success)?;
        }
        Expr::UnExpr { expr, .. } => has_status_check = bind_context(expr, contexts, success)?,
        Expr::Call(call) if call.func == Function::Success => {
            expr.inner = Expr::Literal(Literal::Boolean(
                success.context("success is only defined in a job guard")?,
            ));
            has_status_check = true;
        }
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
                has_status_check |= bind_context(arg, contexts, success)?;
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
            let deps = BTreeMap::from([("build", 2..3)]);
            let gate = condition(Some(&json!(expr)), &event, &deps).unwrap();
            assert_eq!(
                gate,
                match expected {
                    Some(false) => JobGate::Never,
                    Some(true) => JobGate::always(),
                    None => JobGate::Succeeded(BTreeSet::from([2])),
                }
            );
        }
        assert!(
            condition(
                Some(&json!("needs.previous.result")),
                &event,
                &BTreeMap::new()
            )
            .is_err()
        );
        assert!(boolean_setting(&json!("${{ !always() }}"), &event, &json!({})).is_err());
    }
}
