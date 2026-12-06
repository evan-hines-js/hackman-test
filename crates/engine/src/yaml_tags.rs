//! Validate authored YAML types before Serde erases the scalar style and tags.
use anyhow::{Result, ensure};
use yaml_rust2::{
    parser::{Event, Parser, Tag},
    scanner::TScalarStyle,
};

pub(crate) fn validate(source: &str) -> Result<()> {
    if !source.contains('!') {
        return Ok(());
    }
    let mut parser = Parser::new_from_str(source);
    loop {
        let (event, mark) = parser.next_token()?;
        let (tag, valid) = match event {
            Event::StreamEnd => return Ok(()),
            Event::Scalar(_, style, _, Some(tag)) => {
                let valid = match core_type(&tag) {
                    Some("str") => true,
                    Some("null" | "bool" | "int" | "float") => style == TScalarStyle::Plain,
                    _ => false,
                };
                (tag, valid)
            }
            Event::SequenceStart(_, Some(tag)) => {
                let valid = core_type(&tag) == Some("seq");
                (tag, valid)
            }
            Event::MappingStart(_, Some(tag)) => {
                let valid = core_type(&tag) == Some("map");
                (tag, valid)
            }
            _ => continue,
        };
        ensure!(
            valid,
            "invalid Actions YAML tag or style {}{} at line {}, column {}",
            tag.handle,
            tag.suffix,
            mark.line(),
            mark.col() + 1
        );
    }
}

fn core_type(tag: &Tag) -> Option<&str> {
    const CORE: &str = "tag:yaml.org,2002:";
    match tag.handle.as_str() {
        CORE => Some(&tag.suffix),
        "" => tag.suffix.strip_prefix(CORE),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_scalar_types_require_the_matching_style() {
        for doc in [
            "v: !!int 2",
            "v: !!str 'two'",
            "v: '!!timestamp 2020'",
            "v: |\n  !!int \"3\"",
        ] {
            validate(doc).unwrap();
        }
        for doc in [
            "v: !!int '2'",
            "v: !<tag:yaml.org,2002:bool> \"true\"",
            "v: !!timestamp yesterday",
            "v: !custom value",
        ] {
            assert!(validate(doc).is_err(), "{doc}");
        }
    }
}
