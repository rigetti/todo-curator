//! Searching a source tree for `TODO` lines that reference given items.

use anyhow::Result;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use crate::checker::ProjectDetection;
use crate::todo::{TodoExtractor, TodoReferenceKind};

/// Lines of context to print around each match.
#[derive(Debug, Clone, Copy, Default)]
pub struct Context {
    /// Lines printed before each match.
    pub before: usize,
    /// Lines printed after each match.
    pub after: usize,
}

/// The result of [`search_refs`].
#[derive(Debug, Default)]
pub struct SearchResult {
    /// The text to print, in `grep` style.
    pub output: String,
    /// Whether any `TODO` line matched.
    pub matched: bool,
    /// The queries that are not recognized or resolvable references.
    pub unresolved: Vec<String>,
}

/// Finds every `TODO` line under `path` that references any of `queries`,
/// whatever the spelling of either.
///
/// # Errors
///
/// Fails if `exclude_file_regex` is invalid or the tree cannot be walked.
pub fn search_refs(
    path: &Path,
    queries: &[String],
    project_detection: &ProjectDetection,
    exclude_file_regex: &str,
    context: Context,
) -> Result<SearchResult> {
    let extractor = TodoExtractor::with_exclude_file_regex(exclude_file_regex)?;
    search_refs_with_extractor(path, queries, project_detection, &extractor, context)
}

/// Finds references while excluding files matching any of the supplied regexes.
///
/// # Errors
///
/// Fails if the tree cannot be walked.
pub fn search_refs_with_exclude_file_regexes(
    path: &Path,
    queries: &[String],
    project_detection: &ProjectDetection,
    exclude_file_regexes: Vec<Regex>,
    context: Context,
) -> Result<SearchResult> {
    let extractor = TodoExtractor::with_exclude_file_regexes(exclude_file_regexes);
    search_refs_with_extractor(path, queries, project_detection, &extractor, context)
}

/// Finds references using the file selection of `extractor`.
///
/// # Errors
///
/// Fails if the tree cannot be walked.
pub fn search_refs_with_extractor(
    path: &Path,
    queries: &[String],
    project_detection: &ProjectDetection,
    extractor: &TodoExtractor,
    context: Context,
) -> Result<SearchResult> {
    let mut wanted: HashSet<TodoReferenceKind> = HashSet::new();
    let mut unresolved = Vec::new();
    for query in queries {
        match extractor.resolve_token(query, project_detection) {
            Some(key) => {
                wanted.insert(key);
            }
            None => unresolved.push(query.clone()),
        }
    }

    let extraction = extractor.extract_from_directory(path)?;
    let mut hits: BTreeMap<&str, BTreeSet<u64>> = BTreeMap::new();
    for reference in &extraction.references {
        if reference
            .resolve(project_detection)
            .is_some_and(|key| wanted.contains(&key))
        {
            hits.entry(reference.file_path())
                .or_default()
                .insert(reference.line_number());
        }
    }

    let mut output = String::new();
    let mut previous: Option<(&str, u64)> = None;
    let separate = context.before > 0 || context.after > 0;
    for (file, hit_lines) in &hits {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!(file, %error, "failed to read file");
                continue;
            }
        };
        let lines: Vec<&str> = text.lines().collect();
        let last = lines.len() as u64;

        let mut shown: BTreeSet<u64> = BTreeSet::new();
        for &line in hit_lines {
            let from = line.saturating_sub(context.before as u64).max(1);
            let to = line.saturating_add(context.after as u64).min(last);
            shown.extend(from..=to);
        }

        for number in shown {
            let adjacent = previous == Some((file, number.wrapping_sub(1)));
            if separate && previous.is_some() && !adjacent {
                output.push_str("--\n");
            }
            let marker = if hit_lines.contains(&number) {
                ':'
            } else {
                '-'
            };
            let line_text = number
                .checked_sub(1)
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| lines.get(index))
                .copied()
                .unwrap_or_default();
            let _ = writeln!(output, "{file}{marker}{number}{marker}{line_text}");
            previous = Some((file, number));
        }
    }

    Ok(SearchResult {
        output,
        matched: !hits.is_empty(),
        unresolved,
    })
}
