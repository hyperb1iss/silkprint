use std::collections::HashSet;
use std::path::Path;

use comrak::nodes::AstNode;

use super::anchors;
use super::remote::percent_decode;
use super::semantics::{is_http_url, uri_scheme};
use crate::warnings::{SilkprintWarning, WarningCollector};

pub fn validate_links<'a>(
    root: &'a AstNode<'a>,
    input_path: Option<&Path>,
    warnings: &mut WarningCollector,
) {
    let base_dir = input_path.and_then(Path::parent);
    let here = names(root);
    let mut seen = HashSet::new();
    for target in anchors::link_targets(root) {
        if !seen.insert(target.clone()) {
            continue;
        }
        let result = if let Some(fragment) = target.strip_prefix('#') {
            validate_fragment(fragment, &here)
        } else if is_http_url(&target) {
            validate_remote(&target)
        } else if uri_scheme(&target).is_none() {
            validate_local(&target, base_dir)
        } else {
            Ok(())
        };
        if let Err(message) = result {
            warnings.push(SilkprintWarning::LinkValidationFailed { target, message });
        }
    }
}

/// What links to a place in a document can say.
fn names<'a>(root: &'a AstNode<'a>) -> HashSet<String> {
    let blocks = anchors::by_block(root).into_iter();
    blocks.flat_map(|(_, keys)| keys).collect()
}

fn validate_fragment(fragment: &str, names: &HashSet<String>) -> Result<(), String> {
    if anchors::is_top(fragment) || names.contains(&anchors::key(fragment)) {
        Ok(())
    } else {
        Err("no heading or anchor has this name".to_string())
    }
}

#[cfg(target_arch = "wasm32")]
fn validate_remote(_url: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn validate_remote(url: &str) -> Result<(), String> {
    crate::render::remote::validate_remote_link(url)
}

fn validate_local(target: &str, base_dir: Option<&Path>) -> Result<(), String> {
    let (file, fragment) = target.split_once('#').unwrap_or((target, ""));
    let base_dir = base_dir.unwrap_or_else(|| Path::new("."));
    let path = [file, &percent_decode(file)]
        .map(|file| base_dir.join(file))
        .into_iter()
        .find(|path| path.exists())
        .ok_or("local target not found")?;
    // GitHub links to lines of a file as `#L10`.
    let is_line = fragment
        .strip_prefix('L')
        .is_some_and(|line| line.starts_with(|ch: char| ch.is_ascii_digit()));
    let is_markdown = path
        .extension()
        .is_some_and(|it| it.eq_ignore_ascii_case("md") || it.eq_ignore_ascii_case("markdown"));
    if fragment.is_empty() || is_line || !is_markdown {
        return Ok(());
    }
    let source = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
    let arena = comrak::Arena::new();
    validate_fragment(fragment, &names(super::markdown::parse(&arena, &source)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warns_for_missing_local_targets() {
        let dir = tempfile::tempdir().expect("tempdir");
        let arena = comrak::Arena::new();
        let root = crate::render::markdown::parse(&arena, "[missing](missing.md)");
        let mut warnings = WarningCollector::new();

        validate_links(root, Some(&dir.path().join("doc.md")), &mut warnings);

        assert_eq!(warnings.warnings().len(), 1);
    }

    #[test]
    fn wikilink_validation_uses_markdown_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Guide.md"), "# Guide\n").expect("guide");
        let arena = comrak::Arena::new();
        let root = crate::render::markdown::parse(&arena, "[[Guide]]");
        let mut warnings = WarningCollector::new();

        validate_links(root, Some(&dir.path().join("doc.md")), &mut warnings);

        assert!(warnings.is_empty());
    }
    #[test]
    fn places_in_documents_are_looked_up() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("my guide.md"), "# Set up\n").expect("guide");
        let source = "# A & B\n\n[a](#a--b) [b](#gone) [again](#gone) [top](#)\n\n\
                      <a href=\"#gone-too\">c</a> <a href=\"mailto:x\">d</a>\n\n\
                      [e](my%20guide.md#set-up) [f](my%20guide.md#gone) [g](my%20guide.md#L1)\n";
        let arena = comrak::Arena::new();
        let root = crate::render::markdown::parse(&arena, source);
        let mut warnings = WarningCollector::new();

        validate_links(root, Some(&dir.path().join("doc.md")), &mut warnings);

        let broken: Vec<_> = warnings
            .warnings()
            .iter()
            .filter_map(|warning| match warning {
                SilkprintWarning::LinkValidationFailed { target, .. } => Some(target.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(broken, ["#gone", "#gone-too", "my%20guide.md#gone"]);
    }
}
