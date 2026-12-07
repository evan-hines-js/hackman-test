//! Authored Actions scalar templates and mapping directives.
use anyhow::{Result, ensure};
use serde_json::Value;
use std::borrow::Cow;

/// Split the next Actions interpolation, preserving braces inside quoted expression strings.
pub fn next_interpolation(source: &str) -> Result<Option<(&str, &str, &str)>> {
    let Some((literal, rest)) = source.split_once("${{") else {
        return Ok(None);
    };
    let mut quoted = false;
    for (index, ch) in rest.char_indices() {
        if ch == '\'' {
            quoted = !quoted;
        } else if !quoted && rest[index..].starts_with("}}") {
            let expression = rest[..index].trim();
            ensure!(!expression.is_empty(), "empty Actions expression");
            return Ok(Some((literal, expression, &rest[index + 2..])));
        }
    }
    anyhow::bail!("unterminated Actions expression")
}

pub enum Scalar<'a> {
    Literal(&'a str),
    Expression(Cow<'a, str>),
    Insert,
}

pub fn expression(source: &str) -> Result<Option<Cow<'_, str>>> {
    match parse(source)? {
        Scalar::Literal(_) => Ok(None),
        Scalar::Expression(expr) => Ok(Some(expr)),
        Scalar::Insert => anyhow::bail!("insert is only valid as a mapping key"),
    }
}

/// Compile Actions template syntax once for both planning and runner messages.
pub fn parse(source: &str) -> Result<Scalar<'_>> {
    let mut rest = source;
    let mut format = String::new();
    let mut args = Vec::new();
    while let Some((literal, expr, suffix)) = next_interpolation(rest)? {
        if expr.split_whitespace().next() == Some("insert") {
            ensure!(
                expr == "insert" && literal.is_empty() && args.is_empty() && suffix.is_empty(),
                "insert must occupy an entire mapping key and takes no arguments"
            );
            return Ok(Scalar::Insert);
        }
        if literal.is_empty() && args.is_empty() && suffix.is_empty() {
            return Ok(Scalar::Expression(expr.into()));
        }
        format.push_str(&escape(literal));
        format.push_str(&format!("{{{}}}", args.len()));
        args.push(expr);
        rest = suffix;
    }
    if args.is_empty() {
        return Ok(Scalar::Literal(source));
    }
    format.push_str(&escape(rest));
    Ok(Scalar::Expression(
        format!("format('{format}', {})", args.join(", ")).into(),
    ))
}
fn escape(s: &str) -> String {
    s.replace('\'', "''").replace('{', "{{").replace('}', "}}")
}

/// Validate scalar positions before a job is admitted, including nested mapping inserts.
pub(crate) fn validate_map<'a>(
    entries: impl IntoIterator<Item = (&'a String, &'a Value)>,
) -> Result<()> {
    for (key, value) in entries {
        if matches!(parse(key)?, Scalar::Insert) {
            ensure!(
                value.is_object()
                    || value
                        .as_str()
                        .is_some_and(|s| matches!(parse(s), Ok(Scalar::Expression(_)))),
                "insert requires a mapping or a mapping expression"
            );
        }
        validate_value(value)?;
    }
    Ok(())
}

fn validate_value(value: &Value) -> Result<()> {
    match value {
        Value::String(s) => {
            expression(s)?;
        }
        Value::Object(map) => validate_map(map)?,
        Value::Array(seq) => {
            for entry in seq {
                validate_value(entry)?;
            }
        }
        _ => {}
    }
    Ok(())
}
