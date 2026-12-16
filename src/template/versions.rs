use std::collections::HashMap;

use serde_norway::Value;

use crate::error::{Error, Result};

struct ActionRef {
    job: String,
    step: Option<usize>,
    id: Option<String>,
    identity: String,
    occurrence: usize,
    value: String,
}

fn action_refs(document: &Value) -> Vec<ActionRef> {
    let mut refs = Vec::new();
    let Some(jobs) = document["jobs"].as_mapping() else {
        return refs;
    };
    for (job, config) in jobs {
        let Some(job) = job.as_str() else { continue };
        let mut occurrences = HashMap::new();
        let entries = std::iter::once((None, config)).chain(
            config["steps"]
                .as_sequence()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(index, step)| (Some(index), step)),
        );
        for (step, entry) in entries {
            if let Some(value) = entry["uses"].as_str() {
                let identity = value.rsplit_once('@').map_or(value, |(action, _)| action);
                let occurrence = occurrences.entry(identity.to_string()).or_insert(0);
                refs.push(ActionRef {
                    job: job.to_string(),
                    step,
                    id: entry["id"].as_str().map(str::to_string),
                    identity: identity.to_string(),
                    occurrence: *occurrence,
                    value: value.to_string(),
                });
                *occurrence += 1;
            }
        }
    }
    refs
}

// shortcut: edits require block-style uses fields; use a span-aware YAML parser for other layouts.
fn source_lines<'a>(content: &'a str, refs: &[ActionRef]) -> Result<Vec<(usize, usize, &'a str)>> {
    let mut sources = Vec::new();
    for (index, line) in content.split_inclusive('\n').enumerate() {
        let trimmed = line.trim_start();
        let entry = trimmed.strip_prefix("- ").unwrap_or(trimmed).trim_start();
        if !entry.starts_with("uses:") {
            continue;
        }
        let fragment: Value = serde_norway::from_str(entry)?;
        let Some(value) = fragment["uses"].as_str() else {
            return Err(unsupported_layout());
        };
        if refs.get(sources.len()).map(|r| r.value.as_str()) != Some(value) {
            return Err(unsupported_layout());
        }
        let colon = line.find(':').unwrap();
        sources.push((
            index,
            colon + 1,
            line[colon + 1..].trim_end_matches(['\r', '\n']),
        ));
    }
    if sources.len() != refs.len() {
        return Err(unsupported_layout());
    }
    Ok(sources)
}

fn unsupported_layout() -> Error {
    Error::YamlValidation(
        "cannot safely preserve action versions; use single-line block-style uses fields, or set ignore_action_versions = false".into(),
    )
}

pub fn preserve_action_versions(current: &str, rendered: &str) -> Result<String> {
    let current_document: Value = serde_norway::from_str(current)?;
    let mut expected: Value = serde_norway::from_str(rendered)?;
    let current_refs = action_refs(&current_document);
    let rendered_refs = action_refs(&expected);
    let mut replacements = Vec::new();
    for (rendered_index, target) in rendered_refs.iter().enumerate() {
        if !target.value.contains('@')
            || target.value.starts_with("./")
            || target.value.starts_with("docker://")
        {
            continue;
        }
        let matches_action = |r: &ActionRef| {
            r.job == target.job
                && r.step.is_some() == target.step.is_some()
                && r.identity == target.identity
                && r.value.contains('@')
        };
        let source = target
            .id
            .as_ref()
            .and_then(|id| {
                current_refs
                    .iter()
                    .enumerate()
                    .find(|(_, r)| matches_action(r) && r.id.as_ref() == Some(id))
            })
            .or_else(|| {
                current_refs
                    .iter()
                    .enumerate()
                    .find(|(_, r)| matches_action(r) && r.occurrence == target.occurrence)
            });
        if let Some((current_index, source)) = source {
            replacements.push((rendered_index, current_index));
            let entry = match target.step {
                Some(index) => &mut expected["jobs"][&target.job]["steps"][index],
                None => &mut expected["jobs"][&target.job],
            };
            entry["uses"] = Value::String(source.value.clone());
        }
    }
    if replacements.is_empty() {
        return Ok(rendered.to_string());
    }

    let current_sources = source_lines(current, &current_refs)?;
    let rendered_sources = source_lines(rendered, &rendered_refs)?;
    let mut lines: Vec<String> = rendered.split_inclusive('\n').map(str::to_string).collect();
    for (rendered_index, current_index) in replacements {
        let (line_index, prefix_end, _) = rendered_sources[rendered_index];
        let suffix = current_sources[current_index].2;
        let line = &lines[line_index];
        let ending = if line.ends_with("\r\n") {
            "\r\n"
        } else if line.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        lines[line_index] = format!("{}{suffix}{ending}", &line[..prefix_end]);
    }
    let preserved = lines.concat();
    // Check that source matching changed only the intended YAML fields, never script text.
    if serde_norway::from_str::<Value>(&preserved)? != expected {
        return Err(unsupported_layout());
    }
    Ok(preserved)
}

const PRESERVE_MARKER: &str = "# orcastrate:preserve";
const RENOVATE_MARKER: &str = "# renovate:";

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Explicit,
    Renovate,
}

struct ValueLine<'a> {
    line: usize,
    job: Option<&'a str>,
    key: &'a str,
    occurrence: usize,
    prefix_end: usize,
    rest: &'a str,
    mark: Option<Mark>,
}

// shortcut: line scan of block-style YAML keyed by job, key and occurrence; use a span-aware parser if layouts vary more.
fn value_lines(content: &str) -> Vec<ValueLine<'_>> {
    let mut out = Vec::new();
    let mut occurrences = HashMap::new();
    let (mut in_jobs, mut job_indent, mut job) = (false, None, None);
    let (mut block_owner, mut pending) = (None, None);
    for (line, text) in content.lines().enumerate() {
        let trimmed = text.trim_start();
        let indent = text.len() - trimmed.len();
        if let Some(owner) = block_owner {
            if trimmed.is_empty() || indent > owner {
                continue;
            }
            block_owner = None;
        }
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') {
            pending = if trimmed.starts_with(PRESERVE_MARKER) {
                Some(Mark::Explicit)
            } else if trimmed.starts_with(RENOVATE_MARKER) {
                Some(Mark::Renovate)
            } else {
                None
            };
            continue;
        }
        let mark = pending.take();
        if indent == 0 {
            in_jobs = trimmed.starts_with("jobs:");
            (job_indent, job) = (None, None);
        } else if in_jobs && *job_indent.get_or_insert(indent) == indent {
            job = trimmed.split(':').next();
        }
        let entry = trimmed.strip_prefix('-').map_or(trimmed, str::trim_start);
        let Some((key, rest)) = entry.split_once(':') else {
            continue;
        };
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            || !(rest.is_empty() || rest.starts_with([' ', '\t']))
        {
            continue;
        }
        if rest.trim_start().starts_with(['|', '>']) {
            block_owner = Some(indent);
        }
        let mark = if rest.trim_end().ends_with(PRESERVE_MARKER) {
            Some(Mark::Explicit)
        } else {
            mark
        };
        let occurrence = occurrences.entry((job, key)).or_insert(0);
        out.push(ValueLine {
            line,
            job,
            key,
            occurrence: *occurrence,
            prefix_end: text.len() - rest.len(),
            rest,
            mark,
        });
        *occurrence += 1;
    }
    out
}

fn scalar(rest: &str) -> Option<String> {
    match serde_norway::from_str::<Value>(&format!("v:{rest}")).ok()?["v"].clone() {
        Value::String(s) => Some(s),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn without_versions(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_ascii_digit() {
            out.push(c);
            continue;
        }
        while chars.next_if(|n| n.is_ascii_digit() || *n == '.').is_some() {}
        out.push('0');
    }
    out
}

/// Keeps the repository's value for lines marked with `# orcastrate:preserve`
/// (always) or preceded by a `# renovate:` annotation (when `renovate` is set,
/// and only when the values differ just in version numbers).
pub fn preserve_marked_values(current: &str, rendered: &str, renovate: bool) -> Result<String> {
    let current_lines = value_lines(current);
    let rendered_lines = value_lines(rendered);
    let count = |lines: &[ValueLine], t: &ValueLine| {
        lines
            .iter()
            .filter(|l| l.job == t.job && l.key == t.key)
            .count()
    };
    let mut lines: Vec<String> = rendered.split_inclusive('\n').map(str::to_string).collect();
    let mut changed = false;
    for target in &rendered_lines {
        let explicit = match target.mark {
            Some(Mark::Explicit) => true,
            Some(Mark::Renovate) if renovate => false,
            _ => continue,
        };
        if count(&current_lines, target) != count(&rendered_lines, target) {
            continue;
        }
        let Some(source) = current_lines.iter().find(|l| {
            l.job == target.job && l.key == target.key && l.occurrence == target.occurrence
        }) else {
            continue;
        };
        let is_block = |rest: &str| rest.trim_start().starts_with(['|', '>']);
        if source.rest == target.rest || is_block(source.rest) || is_block(target.rest) {
            continue;
        }
        if !explicit {
            let (Some(old), Some(new)) = (scalar(source.rest), scalar(target.rest)) else {
                continue;
            };
            if without_versions(&old) != without_versions(&new) {
                continue;
            }
        }
        let line = &lines[target.line];
        let ending = &line[line.trim_end_matches(['\r', '\n']).len()..];
        lines[target.line] = format!("{}{}{ending}", &line[..target.prefix_end], source.rest);
        changed = true;
    }
    if !changed {
        return Ok(rendered.to_string());
    }
    let preserved = lines.concat();
    serde_norway::from_str::<Value>(&preserved)?;
    Ok(preserved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workflow(steps: &str) -> String {
        format!("name: CI\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n{steps}")
    }

    #[test]
    fn preserves_tags_hashes_quotes_and_version_comments() {
        for reference in [
            "actions/checkout@v7",
            "'actions/checkout@v7'",
            "\"actions/checkout@abcdef123456\" # v7.0.1",
        ] {
            let current = workflow(&format!("      - uses: {reference}\n"));
            let rendered = workflow("      - uses: actions/checkout@v4 # v4.0.0\n");
            assert_eq!(
                preserve_action_versions(&current, &rendered).unwrap(),
                current
            );
        }
    }

    #[test]
    fn preserves_versions_when_workflow_structure_changes() {
        let current = workflow("      - uses: actions/checkout@v7 # v7\n      - run: cargo test\n");
        let rendered = workflow("      - name: Checkout\n        uses: actions/checkout@v4\n      - uses: actions/setup-node@v4\n      - run: cargo test --all-features\n");
        let expected = workflow("      - name: Checkout\n        uses: actions/checkout@v7 # v7\n      - uses: actions/setup-node@v4\n      - run: cargo test --all-features\n");
        assert_eq!(
            preserve_action_versions(&current, &rendered).unwrap(),
            expected
        );
    }

    #[test]
    fn action_replacements_local_actions_and_containers_are_not_ignored() {
        let current = workflow("      - uses: actions/checkout@v7\n      - uses: ./local\n      - uses: docker://alpine@sha256:new\n      - uses: org/unversioned\n");
        let rendered = workflow("      - uses: other/checkout@v1\n      - uses: ./different\n      - uses: docker://alpine@sha256:old\n      - uses: org/unversioned@v1\n");
        assert_eq!(
            preserve_action_versions(&current, &rendered).unwrap(),
            rendered
        );
    }

    #[test]
    fn matches_refs_within_jobs_including_reusable_workflows() {
        let current = "jobs:\n  first:\n    steps:\n      - uses: actions/checkout@v7\n  second:\n    steps:\n      - uses: actions/checkout@v6\n  reusable:\n    uses: org/repo/.github/workflows/ci.yml@new\n";
        let rendered = "jobs:\n  second:\n    steps:\n      - uses: actions/checkout@v4\n  first:\n    steps:\n      - uses: actions/checkout@v4\n  reusable:\n    uses: org/repo/.github/workflows/ci.yml@old\n";
        let expected = "jobs:\n  second:\n    steps:\n      - uses: actions/checkout@v6\n  first:\n    steps:\n      - uses: actions/checkout@v7\n  reusable:\n    uses: org/repo/.github/workflows/ci.yml@new\n";
        assert_eq!(
            preserve_action_versions(current, rendered).unwrap(),
            expected
        );
    }

    #[test]
    fn repeated_actions_keep_their_own_refs() {
        let current = workflow("      - uses: org/action@v2\n      - uses: org/action@v3\n");
        let rendered = workflow("      - uses: org/action@v1\n      - uses: org/action@v1\n");
        assert_eq!(
            preserve_action_versions(&current, &rendered).unwrap(),
            current
        );
    }

    #[test]
    fn step_ids_preserve_refs_when_repeated_actions_are_reordered() {
        let current = workflow("      - id: first\n        uses: org/action@v2\n      - id: second\n        uses: org/action@v3\n");
        let rendered = workflow("      - id: second\n        uses: org/action@v1\n      - id: first\n        uses: org/action@v1\n");
        let expected = workflow("      - id: second\n        uses: org/action@v3\n      - id: first\n        uses: org/action@v2\n");
        assert_eq!(
            preserve_action_versions(&current, &rendered).unwrap(),
            expected
        );
    }

    #[test]
    fn refuses_to_rewrite_ambiguous_script_text_or_inline_yaml() {
        let script = workflow("      - run: |\n          uses: actions/checkout@v7\n      - uses: actions/checkout@v7\n");
        let rendered = workflow("      - uses: actions/checkout@v4\n");
        assert!(preserve_action_versions(&script, &rendered).is_err());
        let inline = "jobs: {test: {steps: [{uses: actions/checkout@v7}]}}\n";
        assert!(preserve_action_versions(inline, &rendered).is_err());
        let ambiguous = workflow("      - run: |\n          uses: actions/checkout@v4\n      - {uses: actions/checkout@v4}\n");
        let current = workflow("      - uses: actions/checkout@v7\n");
        assert!(preserve_action_versions(&current, &ambiguous).is_err());
    }

    #[test]
    fn renovate_annotations_keep_version_bumps_but_not_other_changes() {
        let current = "jobs:\n  test:\n    runs-on: ubuntu-26.04\n    steps:\n      - uses: oven-sh/setup-bun@v2\n        with:\n          bun-version: \"1.4.5\" # bumped\n";
        let rendered = "jobs:\n  test:\n    # renovate: datasource=github-runners depName=ubuntu\n    runs-on: ubuntu-24.04\n    steps:\n      - uses: oven-sh/setup-bun@v2\n        with:\n          # renovate: datasource=npm depName=bun\n          bun-version: 1.4.4\n";
        let expected = "jobs:\n  test:\n    # renovate: datasource=github-runners depName=ubuntu\n    runs-on: ubuntu-26.04\n    steps:\n      - uses: oven-sh/setup-bun@v2\n        with:\n          # renovate: datasource=npm depName=bun\n          bun-version: \"1.4.5\" # bumped\n";
        assert_eq!(
            preserve_marked_values(current, rendered, true).unwrap(),
            expected
        );
        assert_eq!(
            preserve_marked_values(current, rendered, false).unwrap(),
            rendered
        );
        let custom = rendered.replace("ubuntu-24.04", "self-hosted");
        assert!(preserve_marked_values(current, &custom, true)
            .unwrap()
            .contains("runs-on: self-hosted"));
    }

    #[test]
    fn explicit_marker_keeps_any_value_matched_per_job() {
        let current = "jobs:\n  a:\n    timeout-minutes: 30\n  b:\n    timeout-minutes: 5\n    steps:\n      - run: |\n          timeout-minutes: 99\n";
        let rendered = "jobs:\n  b:\n    timeout-minutes: 10 # orcastrate:preserve\n    steps:\n      - run: |\n          timeout-minutes: 1\n  a:\n    # orcastrate:preserve\n    timeout-minutes: 10\n";
        let expected = "jobs:\n  b:\n    timeout-minutes: 5\n    steps:\n      - run: |\n          timeout-minutes: 1\n  a:\n    # orcastrate:preserve\n    timeout-minutes: 30\n";
        assert_eq!(
            preserve_marked_values(current, rendered, false).unwrap(),
            expected
        );
    }

    #[test]
    fn unmarked_or_unmatched_values_follow_the_template() {
        let current = "jobs:\n  test:\n    runs-on: ubuntu-26.04\n    timeout-minutes: 30\n";
        let rendered = "jobs:\n  test:\n    runs-on: ubuntu-24.04\n    timeout-minutes: 10\n  other:\n    # orcastrate:preserve\n    runs-on: ubuntu-24.04\n";
        assert_eq!(
            preserve_marked_values(current, rendered, true).unwrap(),
            rendered
        );
    }
}
