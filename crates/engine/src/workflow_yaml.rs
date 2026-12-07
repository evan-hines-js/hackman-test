//! Read Actions YAML once, retaining scalar styles and types through schema conversion.
use anyhow::{Context, Result, bail, ensure};
use libyaml::{Event, Parser, ScalarStyle, tag};
use serde::{Deserialize, Deserializer};
use serde_yaml::{Mapping, Number, Value};
use std::collections::BTreeMap;

pub(super) fn read(
    source: &str,
    file: &str,
    used: &mut usize,
    limit: usize,
    depth: usize,
) -> Result<super::workflow::Workflow> {
    let parser = Parser::new(source.as_bytes())?;
    let mut reader = Reader {
        parser,
        anchors: BTreeMap::new(),
        used: *used,
        limit,
        max_depth: depth.min(256),
    };
    reader.charge(string_bytes(file))?;
    ensure!(
        matches!(reader.next()?, Event::StreamStart { .. }),
        "expected YAML stream"
    );
    ensure!(
        matches!(reader.next()?, Event::DocumentStart { .. }),
        "expected workflow document"
    );
    let event = reader.next()?;
    let (doc, _) = reader.node(event, 0)?;
    ensure!(
        matches!(reader.next()?, Event::DocumentEnd { .. })
            && matches!(reader.next()?, Event::StreamEnd),
        "expected a single workflow document"
    );
    *used = reader.used;
    Ok(serde_yaml::from_value(doc)?)
}

fn string_bytes(text: &str) -> usize {
    26 + 2 * text.encode_utf16().count()
}

struct Anchor {
    value: Value,
    bytes: usize,
    height: usize,
}
struct Reader<'a> {
    parser: Box<Parser<'a>>,
    anchors: BTreeMap<String, Anchor>,
    used: usize,
    limit: usize,
    max_depth: usize,
}

impl Reader<'_> {
    fn next(&mut self) -> Result<Event> {
        Ok(self.parser.parse()?)
    }

    fn charge(&mut self, bytes: usize) -> Result<()> {
        self.used = self
            .used
            .checked_add(bytes)
            .filter(|n| *n <= self.limit)
            .context("maximum workflow object size exceeded")?;
        Ok(())
    }

    fn mapping(&mut self, depth: usize) -> Result<(Value, usize)> {
        let mut map = Mapping::new();
        let mut height = 1;
        loop {
            let key = self.next()?;
            if key == Event::MappingEnd {
                break;
            }
            let (key, _) = self.node(key, depth + 1)?;
            let key = scalar_text(&key).context("workflow mapping keys must be scalars")?;
            let event = self.next()?;
            let (value, nested) = self.node(event, depth + 1)?;
            height = height.max(nested + 1);
            ensure!(
                map.insert(Value::String(key), value).is_none(),
                "duplicate workflow mapping key"
            );
        }
        Ok((Value::Mapping(map), height))
    }

    fn sequence(&mut self, depth: usize) -> Result<(Value, usize)> {
        let mut seq = Vec::new();
        let mut height = 1;
        loop {
            let event = self.next()?;
            if event == Event::SequenceEnd {
                break;
            }
            let (v, nested) = self.node(event, depth + 1)?;
            height = height.max(nested + 1);
            seq.push(v);
        }
        Ok((Value::Sequence(seq), height))
    }

    fn node(&mut self, event: Event, depth: usize) -> Result<(Value, usize)> {
        let start = self.used;
        if let Event::Alias { anchor } = event {
            let target = self
                .anchors
                .get(&anchor)
                .context("undefined or recursive YAML alias")?;
            ensure!(
                target.height + depth <= self.max_depth,
                "maximum object depth exceeded"
            );
            let bytes = target.bytes;
            self.charge(bytes)?;
            let target = &self.anchors[&anchor];
            return Ok((target.value.clone(), target.height));
        }
        self.charge(24)?;
        // Reusing an anchor name shadows its previous definition immediately.
        if let Event::SequenceStart {
            anchor: Some(name), ..
        }
        | Event::MappingStart {
            anchor: Some(name), ..
        } = &event
        {
            self.anchors.remove(name);
        }
        let (value, anchor, height) = match event {
            Event::Scalar {
                value,
                style,
                tag,
                anchor,
                ..
            } => {
                let value = scalar(value, style, tag.as_deref())?;
                if let Value::String(s) = &value {
                    self.charge(string_bytes(s))?;
                }
                (value, anchor, 0)
            }
            Event::SequenceStart { anchor, tag, .. } => {
                ensure!(
                    tag.as_deref().is_none_or(|s| s == tag::SEQ),
                    "invalid sequence tag"
                );
                ensure!(depth < self.max_depth, "maximum object depth exceeded");
                let (value, height) = self.sequence(depth)?;
                (value, anchor, height)
            }
            Event::MappingStart { anchor, tag, .. } => {
                ensure!(
                    tag.as_deref().is_none_or(|s| s == tag::MAP),
                    "invalid mapping tag"
                );
                ensure!(depth < self.max_depth, "maximum object depth exceeded");
                let (value, height) = self.mapping(depth)?;
                (value, anchor, height)
            }
            _ => bail!("expected workflow YAML value"),
        };
        if let Some(name) = anchor {
            self.anchors.insert(
                name,
                Anchor {
                    value: value.clone(),
                    bytes: self.used - start,
                    height,
                },
            );
        }
        Ok((value, height))
    }
}

fn scalar(text: String, style: Option<ScalarStyle>, tag: Option<&str>) -> Result<Value> {
    if tag == Some(tag::STR) || (tag.is_none() && style != Some(ScalarStyle::Plain)) {
        return Ok(Value::String(text));
    }
    ensure!(
        style == Some(ScalarStyle::Plain),
        "explicit scalar type requires plain YAML style"
    );
    let detected = match text.as_str() {
        "" | "~" | "null" | "Null" | "NULL" => Some((tag::NULL, Value::Null)),
        "true" | "True" | "TRUE" => Some((tag::BOOL, Value::Bool(true))),
        "false" | "False" | "FALSE" => Some((tag::BOOL, Value::Bool(false))),
        _ => numeric(&text, tag),
    };
    match (detected, tag) {
        (Some((kind, value)), authored) if authored.is_none_or(|t| t == kind) => Ok(value),
        (None, None) => Ok(Value::String(text)),
        _ => bail!(
            "invalid Actions YAML scalar for tag {}",
            tag.unwrap_or_default()
        ),
    }
}

fn numeric(text: &str, tag: Option<&str>) -> Option<(&'static str, Value)> {
    if tag != Some(tag::FLOAT) {
        let integer = if let Some(hex) = text.strip_prefix("0x") {
            u64::from_str_radix(hex, 16).ok().map(Number::from)
        } else if let Some(octal) = text.strip_prefix("0o") {
            u64::from_str_radix(octal, 8).ok().map(Number::from)
        } else {
            text.parse::<i64>()
                .map(Number::from)
                .or_else(|_| text.parse::<u64>().map(Number::from))
                .ok()
        };
        if let Some(n) = integer {
            return Some((tag::INT, Value::Number(n)));
        }
    }
    let n = match text {
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => f64::INFINITY,
        "-.inf" | "-.Inf" | "-.INF" => f64::NEG_INFINITY,
        ".nan" | ".NaN" | ".NAN" => f64::NAN,
        _ if text.bytes().any(|b| b.is_ascii_digit()) => text.parse::<f64>().ok()?,
        _ => return None,
    };
    Some((tag::FLOAT, Value::Number(n.into())))
}

fn scalar_text(value: &Value) -> Option<String> {
    Some(match value {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => number_text(n.as_f64()?),
        _ => return None,
    })
}

// Actions uses invariant-culture G15 for numbers converted to template strings.
fn number_text(n: f64) -> String {
    if n == 0.0 {
        return "0".into();
    }
    if !n.is_finite() {
        return if n.is_nan() {
            "NaN"
        } else if n.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        }
        .into();
    }
    let rounded = format!("{n:.14e}");
    let (digits, exponent) = rounded
        .split_once('e')
        .expect("scientific notation has an exponent");
    let exp: i32 = exponent.parse().expect("formatted exponent is an integer");
    if !(-4..15).contains(&exp) {
        return format!(
            "{}E{exp:+03}",
            digits.trim_end_matches('0').trim_end_matches('.')
        );
    }
    rounded
        .parse::<f64>()
        .expect("formatted finite number")
        .to_string()
}

pub(super) fn string_map<'de, D: Deserializer<'de>>(
    de: D,
) -> Result<BTreeMap<String, serde_json::Value>, D::Error> {
    BTreeMap::<String, Value>::deserialize(de)?
        .into_iter()
        .map(|(key, value)| {
            let v = match scalar_text(&value) {
                Some(text) => serde_json::Value::String(text),
                None => serde_json::to_value(value).map_err(serde::de::Error::custom)?,
            };
            Ok((key, v))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_and_repository_readers_reject_the_same_invalid_scalars() {
        for value in [
            "!!int '2'",
            "!!bool maybe",
            "!!null 1",
            "!!timestamp yesterday",
            "!custom value",
        ] {
            let source = format!(
                "on: push\njobs: {{check: {{runs-on: linux, steps: [{{run: echo, env: {{bad: {value}}}}}]}}}}"
            );
            assert!(
                super::super::workflow::Workflow::parse(&source).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn aliases_consume_the_expanded_size_and_depth_before_materialization() {
        let source = "on: push\nenv:\n  a: &a {b: {c: long}}\n  d: {e: *a}\njobs: {}";
        let mut used = 0;
        assert!(read(source, "", &mut used, usize::MAX, 4).is_err());
        read(source, "", &mut used, usize::MAX, 5).unwrap();
        assert!(read(source, "", &mut 0, used - 1, 5).is_err());
        assert!(read("a: &ref {self: *ref}", "", &mut 0, usize::MAX, 40).is_err());
    }
}
