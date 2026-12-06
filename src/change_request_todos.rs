use crate::{write_location, write_source_line, OutputFormat};
use anyhow::Result;
use colored::Colorize;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process;
use todo_curator::checker::{ProjectDetection, StatusChecker};
use todo_curator::todo::{TodoReference, TodoReferenceKind};

/// JSON output format for change request TODO check results
#[derive(Debug, Serialize, Deserialize)]
struct ChangeRequestTodosOutput {
    items: Vec<ChangeRequestItem>,
    status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ChangeRequestItem {
    ClosingIssue {
        issue_number: u32,
        references: Vec<TodoReference>,
    },
    SelfReference {
        references: Vec<TodoReference>,
    },
}

impl ChangeRequestItem {
    #[cfg(test)]
    fn references(&self) -> &[TodoReference] {
        match self {
            Self::ClosingIssue { references, .. } | Self::SelfReference { references } => {
                references
            }
        }
    }
}

pub(crate) async fn find_change_request_todos(
    references: &std::collections::HashSet<TodoReference>,
    project_detection: &ProjectDetection,
    checker: &StatusChecker,
) -> Result<Vec<ChangeRequestItem>> {
    match project_detection {
        ProjectDetection::GitLab(project) => {
            let current: Vec<_> = checker
                .get_current_gitlab_mrs(project)
                .await?
                .into_iter()
                .map(|mr| {
                    (
                        CurrentChangeRequest::GitLab {
                            project: project.clone(),
                            iid: mr.iid,
                        },
                        mr.closing_issues,
                    )
                })
                .collect();
            Ok(match_all_change_request_todos(references, &current))
        }
        ProjectDetection::GitHub(repo) => {
            let current: Vec<_> = checker
                .get_current_github_prs(repo)
                .await?
                .into_iter()
                .map(|pr| {
                    (
                        CurrentChangeRequest::GitHub {
                            repo: repo.clone(),
                            number: pr.iid,
                        },
                        pr.closing_issues,
                    )
                })
                .collect();
            Ok(match_all_change_request_todos(references, &current))
        }
        ProjectDetection::None => {
            anyhow::bail!(
                "Could not detect project. Set CI_PROJECT_PATH or GITLAB_PROJECT environment variable."
            )
        }
    }
}

enum CurrentChangeRequest {
    GitLab { project: String, iid: u32 },
    GitHub { repo: String, number: u32 },
}

impl CurrentChangeRequest {
    fn is_referenced_by(&self, kind: &TodoReferenceKind) -> bool {
        match (self, kind) {
            (
                Self::GitLab { project, iid },
                TodoReferenceKind::GitLabMr {
                    project: ref_project,
                    number,
                },
            ) => number == iid && ref_project.as_ref().is_none_or(|p| p == project),
            (
                Self::GitHub { repo, number },
                TodoReferenceKind::GitHubPr {
                    repo: ref_repo,
                    number: ref_number,
                },
            ) => ref_number == number && ref_repo.eq_ignore_ascii_case(repo),
            (
                Self::GitHub { repo, number },
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: ref_repo,
                    number: ref_number,
                },
            ) => {
                ref_number == number
                    && ref_repo
                        .as_ref()
                        .is_none_or(|r| r.eq_ignore_ascii_case(repo))
            }
            (
                Self::GitHub { repo, number },
                TodoReferenceKind::ForgeRelativeReference {
                    project,
                    number: ref_number,
                },
            ) => {
                ref_number == number
                    && project
                        .as_ref()
                        .is_none_or(|p| p.eq_ignore_ascii_case(repo))
            }
            _ => false,
        }
    }

    fn closes(&self, kind: &TodoReferenceKind, issue: u32) -> bool {
        match (self, kind) {
            (
                Self::GitLab { project, .. },
                TodoReferenceKind::GitLabIssue {
                    project: ref_project,
                    number,
                },
            ) => *number == issue && ref_project.as_ref().is_none_or(|p| p == project),
            (
                Self::GitHub { repo, .. },
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: ref_repo,
                    number,
                },
            ) => {
                *number == issue
                    && ref_repo
                        .as_ref()
                        .is_none_or(|r| r.eq_ignore_ascii_case(repo))
            }
            (
                Self::GitHub { repo, .. },
                TodoReferenceKind::ForgeRelativeReference { project, number },
            ) => {
                *number == issue
                    && project
                        .as_ref()
                        .is_none_or(|p| p.eq_ignore_ascii_case(repo))
            }
            (
                Self::GitLab {
                    project: current, ..
                },
                TodoReferenceKind::ForgeRelativeReference { project, number },
            ) => *number == issue && project.as_ref().is_none_or(|p| p == current),
            _ => false,
        }
    }
}

/// Match against several current change requests at once, merging their results:
/// one `ClosingIssue` per issue and one `SelfReference`, with no reference repeated.
fn match_all_change_request_todos(
    references: &std::collections::HashSet<TodoReference>,
    current: &[(CurrentChangeRequest, Vec<u32>)],
) -> Vec<ChangeRequestItem> {
    let mut closing: Vec<(u32, Vec<TodoReference>)> = Vec::new();
    let mut self_refs: Vec<TodoReference> = Vec::new();

    for (request, closing_issues) in current {
        for item in match_change_request_todos(references, closing_issues, Some(request)) {
            match item {
                ChangeRequestItem::ClosingIssue {
                    issue_number,
                    references,
                } => {
                    let index = closing
                        .iter()
                        .position(|(number, _)| *number == issue_number)
                        .unwrap_or_else(|| {
                            closing.push((issue_number, Vec::new()));
                            closing.len() - 1
                        });
                    for reference in references {
                        if !closing[index].1.contains(&reference) {
                            closing[index].1.push(reference);
                        }
                    }
                }
                ChangeRequestItem::SelfReference { references } => {
                    for reference in references {
                        if !self_refs.contains(&reference) {
                            self_refs.push(reference);
                        }
                    }
                }
            }
        }
    }

    let mut items: Vec<_> = closing
        .into_iter()
        .map(
            |(issue_number, references)| ChangeRequestItem::ClosingIssue {
                issue_number,
                references,
            },
        )
        .collect();
    if !self_refs.is_empty() {
        items.push(ChangeRequestItem::SelfReference {
            references: self_refs,
        });
    }
    items
}

fn match_change_request_todos(
    references: &std::collections::HashSet<TodoReference>,
    closing_issues: &[u32],
    current_mr: Option<&CurrentChangeRequest>,
) -> Vec<ChangeRequestItem> {
    let mut items = Vec::new();
    let Some(current) = current_mr else {
        return items;
    };
    for &issue_num in closing_issues {
        let matching_refs: Vec<_> = references
            .iter()
            .filter(|r| current.closes(&r.kind, issue_num))
            .cloned()
            .collect();

        if !matching_refs.is_empty() {
            items.push(ChangeRequestItem::ClosingIssue {
                issue_number: issue_num,
                references: matching_refs,
            });
        }
    }

    {
        let self_refs: Vec<_> = references
            .iter()
            .filter(|r| current.is_referenced_by(&r.kind))
            .cloned()
            .collect();
        if !self_refs.is_empty() {
            items.push(ChangeRequestItem::SelfReference {
                references: self_refs,
            });
        }
    }

    items
}

pub(crate) fn print_change_request_text_output<W: Write + ?Sized>(
    writer: &mut W,
    change_request_items: &[ChangeRequestItem],
    format: OutputFormat,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let change_request_output = ChangeRequestTodosOutput {
                items: change_request_items.to_vec(),
                status: if change_request_items.is_empty() {
                    "success".to_string()
                } else {
                    "failure".to_string()
                },
            };
            let json = serde_json::to_string_pretty(&change_request_output)?;
            writeln!(writer, "{json}")?;
        }
        OutputFormat::Text => {
            if change_request_items.is_empty() {
                writeln!(
                    writer,
                    "{}",
                    "No TODOs reference issues closed by this MR.".green()
                )?;
            } else {
                writeln!(
                    writer,
                    "{}",
                    "TODO comments that will be closed by this MR:"
                        .yellow()
                        .bold()
                )?;
                for item in change_request_items {
                    match item {
                        ChangeRequestItem::ClosingIssue {
                            issue_number,
                            references,
                        } => {
                            writeln!(
                                writer,
                                "{}: closed by this MR",
                                format!("#{issue_number}").yellow()
                            )?;
                            for reference in references {
                                write_location(writer, reference)?;
                                write_source_line(writer, reference)?;
                            }
                        }
                        ChangeRequestItem::SelfReference { references } => {
                            for reference in references {
                                writeln!(
                                    writer,
                                    "{}: references this MR itself",
                                    reference.display().yellow()
                                )?;
                                write_location(writer, reference)?;
                                write_source_line(writer, reference)?;
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) async fn check_change_request_todos(
    references: &std::collections::HashSet<TodoReference>,
    format: OutputFormat,
    output_path: Option<PathBuf>,
    project_detection: &ProjectDetection,
    checker: &StatusChecker,
) -> Result<()> {
    let change_request_items =
        find_change_request_todos(references, project_detection, checker).await?;

    let mut output: Box<dyn Write> = if let Some(path) = output_path {
        Box::new(File::create(path)?)
    } else {
        Box::new(io::stdout())
    };

    print_change_request_text_output(&mut *output, &change_request_items, format)?;

    if !change_request_items.is_empty() {
        process::exit(1);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn local_gitlab_mr_ref(number: u32) -> TodoReference {
        TodoReference::new(
            TodoReferenceKind::GitLabMr {
                project: None,
                number,
            },
            &format!("// TODO(!{number}): remove"),
            "src/lib.rs",
            1,
            &format!("!{number}"),
            None,
        )
    }

    #[test]
    fn todo_referencing_the_current_gitlab_mr_is_reported() {
        let references: HashSet<_> = [local_gitlab_mr_ref(685), local_gitlab_mr_ref(686)].into();

        let current = CurrentChangeRequest::GitLab {
            project: "group/proj".to_string(),
            iid: 685,
        };
        let found = match_change_request_todos(&references, &[], Some(&current));

        let reported: Vec<_> = found
            .iter()
            .flat_map(|item| item.references())
            .map(|r| r.original_reference.as_str())
            .collect();
        assert_eq!(reported, ["!685"]);
    }

    fn github_ref(kind: TodoReferenceKind, original: &str) -> TodoReference {
        TodoReference::new(kind, "// TODO: remove", "src/lib.rs", 1, original, None)
    }

    #[test]
    fn todo_referencing_the_current_github_pr_is_reported() {
        let repo = "rigetti/proj".to_string();
        let references: HashSet<_> = [
            github_ref(
                TodoReferenceKind::GitHubPr {
                    repo: repo.clone(),
                    number: 12,
                },
                "rigetti/proj#12",
            ),
            github_ref(
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: None,
                    number: 12,
                },
                "#12",
            ),
            github_ref(
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: Some(repo.clone()),
                    number: 12,
                },
                "rigetti/proj#12 (shorthand)",
            ),
            github_ref(
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: None,
                    number: 13,
                },
                "#13",
            ),
            github_ref(
                TodoReferenceKind::GitHubPr {
                    repo: "rigetti/other".to_string(),
                    number: 12,
                },
                "rigetti/other#12",
            ),
        ]
        .into();

        let current = CurrentChangeRequest::GitHub { repo, number: 12 };
        let found = match_change_request_todos(&references, &[], Some(&current));

        let mut reported: Vec<_> = found
            .iter()
            .flat_map(|item| item.references())
            .map(|r| r.original_reference.as_str())
            .collect();
        reported.sort_unstable();
        assert_eq!(
            reported,
            ["#12", "rigetti/proj#12", "rigetti/proj#12 (shorthand)"]
        );
    }

    #[test]
    fn todo_referencing_an_issue_closed_by_the_github_pr_is_reported() {
        let repo = "rigetti/proj".to_string();
        let references: HashSet<_> = [
            github_ref(
                TodoReferenceKind::ForgeRelativeReference {
                    project: None,
                    number: 5,
                },
                "#5",
            ),
            github_ref(
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: Some("rigetti/other".to_string()),
                    number: 5,
                },
                "rigetti/other#5",
            ),
            github_ref(
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: None,
                    number: 6,
                },
                "#6",
            ),
        ]
        .into();

        let current = CurrentChangeRequest::GitHub { repo, number: 12 };
        let found = match_change_request_todos(&references, &[5], Some(&current));

        assert_eq!(found.len(), 1);
        assert!(matches!(
            &found[0],
            ChangeRequestItem::ClosingIssue { issue_number: 5, references }
                if references.len() == 1 && references[0].original_reference == "#5"
        ));
    }

    fn text_output(items: &[ChangeRequestItem]) -> String {
        let mut out = Vec::new();
        print_change_request_text_output(&mut out, items, OutputFormat::Text).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn closing_issue_output_lists_each_matched_line() {
        let reference = |file: &str, line: u64, source: &str| {
            TodoReference::new(
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: None,
                    number: 5,
                },
                source,
                file,
                line,
                "#5",
                None,
            )
        };
        let text = text_output(&[ChangeRequestItem::ClosingIssue {
            issue_number: 5,
            references: vec![
                reference("src/lib.rs", 42, "// TODO(#5): remove the shim"),
                reference("README.md", 7, "<!-- TODO(#5): update docs -->"),
            ],
        }]);

        for expected in [
            "#5",
            "src/lib.rs",
            "42",
            "// TODO(#5): remove the shim",
            "README.md",
            "7",
            "<!-- TODO(#5): update docs -->",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        assert!(!text.contains("reference(s) found"), "{text}");
    }

    #[test]
    fn self_reference_output_shows_the_matched_line() {
        let reference = TodoReference::new(
            TodoReferenceKind::GitHubPr {
                repo: "rigetti/proj".to_string(),
                number: 12,
            },
            "// TODO(rigetti/proj#12): remove after merge",
            "src/main.rs",
            3,
            "rigetti/proj#12",
            None,
        );
        let text = text_output(&[ChangeRequestItem::SelfReference {
            references: vec![reference],
        }]);

        assert!(
            text.contains("// TODO(rigetti/proj#12): remove after merge"),
            "{text}"
        );
    }

    #[test]
    fn several_change_requests_are_all_checked_and_merged() {
        let issue_ref = |number: u32| {
            github_ref(
                TodoReferenceKind::GitHubIssueOrPr { repo: None, number },
                &format!("#{number}"),
            )
        };
        let pr_ref = |number: u32| {
            github_ref(
                TodoReferenceKind::GitHubPr {
                    repo: "rigetti/proj".to_string(),
                    number,
                },
                &format!("rigetti/proj#{number}"),
            )
        };
        let references: HashSet<_> = [
            issue_ref(5),
            issue_ref(6),
            issue_ref(7),
            pr_ref(12),
            pr_ref(13),
            pr_ref(14),
        ]
        .into();
        let current = |number| CurrentChangeRequest::GitHub {
            repo: "rigetti/proj".to_string(),
            number,
        };

        let found = match_all_change_request_todos(
            &references,
            &[(current(12), vec![5]), (current(13), vec![5, 6])],
        );

        let mut closing: Vec<_> = found
            .iter()
            .filter_map(|item| match item {
                ChangeRequestItem::ClosingIssue {
                    issue_number,
                    references,
                } => Some((
                    *issue_number,
                    references
                        .iter()
                        .map(|r| r.original_reference.clone())
                        .collect::<Vec<_>>(),
                )),
                ChangeRequestItem::SelfReference { .. } => None,
            })
            .collect();
        closing.sort();
        assert_eq!(
            closing,
            [(5, vec!["#5".to_string()]), (6, vec!["#6".to_string()])]
        );

        let self_refs: Vec<_> = found
            .iter()
            .filter(|item| matches!(item, ChangeRequestItem::SelfReference { .. }))
            .collect();
        assert_eq!(self_refs.len(), 1);
        let mut reported: Vec<_> = self_refs[0]
            .references()
            .iter()
            .map(|r| r.original_reference.as_str())
            .collect();
        reported.sort_unstable();
        assert_eq!(reported, ["rigetti/proj#12", "rigetti/proj#13"]);
    }

    #[test]
    fn forge_relative_scope_matches_only_the_current_project() {
        let same = TodoReferenceKind::ForgeRelativeReference {
            project: Some("group/project".into()),
            number: 5,
        };
        let other = TodoReferenceKind::ForgeRelativeReference {
            project: Some("group/other".into()),
            number: 5,
        };
        let github = CurrentChangeRequest::GitHub {
            repo: "Group/Project".into(),
            number: 5,
        };
        let gitlab = CurrentChangeRequest::GitLab {
            project: "group/project".into(),
            iid: 10,
        };
        assert!(github.closes(&same, 5));
        assert!(github.is_referenced_by(&same));
        assert!(!github.closes(&other, 5));
        assert!(!github.is_referenced_by(&other));
        assert!(gitlab.closes(&same, 5));
        assert!(!gitlab.closes(&other, 5));
        assert!(!gitlab.is_referenced_by(&same));
        assert!(gitlab.closes(
            &TodoReferenceKind::GitLabIssue {
                project: Some("group/project".into()),
                number: 5
            },
            5
        ));
    }
}
