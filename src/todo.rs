use grep_regex::RegexMatcher;
use grep_searcher::sinks::UTF8;
use grep_searcher::{BinaryDetection, SearcherBuilder};
use ignore::{DirEntry, WalkBuilder};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::{checker::ProjectDetection, ReferenceWarning};

/// Walk source files in a directory, respecting `.gitignore` and standard filters.
/// Yields only regular files (skips directories, symlinks, errors).
///
/// With `include_hidden`, hidden files and directories are walked too,
/// except for the VCS internals in `.git` and `.jj`.
fn walk_source_files(dir: &Path, include_hidden: bool) -> impl Iterator<Item = DirEntry> {
    let mut builder = WalkBuilder::new(dir);
    builder.standard_filters(true).hidden(!include_hidden);
    if include_hidden {
        builder.filter_entry(|entry| {
            entry.depth() == 0 || !matches!(entry.file_name().to_str(), Some(".git" | ".jj"))
        });
    }
    let ci_file = dir.join(".gitlab-ci.yml");
    if ci_file.exists() {
        builder.add(ci_file);
    }
    builder
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|ft| ft.is_file()))
}

/// A lint violation found in a TODO comment.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LintViolation {
    pub source_line: String,
    pub file_path: String,
    pub line_number: u64,
}

/// A list of TODO-like comment lines that do not match accepted TODO reference syntax.
pub type LintViolations = Vec<LintViolation>;

/// Result of TODO extraction, including parsed references and syntax violations.
#[derive(Debug, Default)]
pub struct ExtractionResult {
    pub references: HashSet<TodoReference>,
    pub lint_violations: LintViolations,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TodoReferenceKind {
    /// `#N` or `owner/repo#N`, resolved against the detected forge.
    ForgeRelativeReference {
        project: Option<String>,
        number: u32,
    },
    GitLabIssue {
        project: Option<String>,
        number: u32,
    },
    GitHubIssueOrPr {
        repo: Option<String>,
        number: u32,
    },
    GitLabMr {
        project: Option<String>,
        number: u32,
    },
    GitHubPr {
        repo: String,
        number: u32,
    },
    GitLabEpic {
        group: Option<String>,
        number: u32,
    },
    /// A group-level GitLab work item (not an epic or a project issue).
    GitLabWorkItem {
        group: String,
        number: u32,
    },
}

impl TodoReferenceKind {
    /// The canonical identity of the item, independent of how it was spelled.
    ///
    /// Bare `#N` and two-segment `owner/repo#N` references resolve against the
    /// detected forge; local `!N` and `&N` require a GitLab project.
    /// A GitHub pull request is normalized to `GitHubIssueOrPr`,
    /// since issues and pull requests share one number space.
    #[must_use]
    pub fn resolve(&self, project_detection: &ProjectDetection) -> Option<Self> {
        let local_project = || match project_detection {
            ProjectDetection::GitLab(project) => Some(project.clone()),
            _ => None,
        };
        let local_github_project = || match project_detection {
            ProjectDetection::GitHub(repo) => Some(repo.clone()),
            _ => None,
        };
        Some(match self {
            Self::ForgeRelativeReference { project, number } => match project_detection {
                ProjectDetection::GitHub(repo) => Self::GitHubIssueOrPr {
                    repo: Some(project.as_deref().unwrap_or(repo).to_ascii_lowercase()),
                    number: *number,
                },
                ProjectDetection::GitLab(current) => Self::GitLabIssue {
                    project: Some(project.clone().unwrap_or_else(|| current.clone())),
                    number: *number,
                },
                ProjectDetection::None => return None,
            },
            Self::GitLabIssue { project, number } => Self::GitLabIssue {
                project: Some(project.clone().or_else(local_project)?),
                number: *number,
            },
            Self::GitLabMr { project, number } => Self::GitLabMr {
                project: Some(project.clone().or_else(local_project)?),
                number: *number,
            },
            Self::GitLabEpic { group, number } => Self::GitLabEpic {
                group: Some(match group {
                    Some(group) => group.clone(),
                    None => local_project()?.rsplit_once('/')?.0.to_string(),
                }),
                number: *number,
            },
            Self::GitLabWorkItem { .. } => self.clone(),
            Self::GitHubIssueOrPr { repo, number } => Self::GitHubIssueOrPr {
                repo: Some(match repo {
                    Some(repo) => repo.to_ascii_lowercase(),
                    None => local_github_project()?.to_ascii_lowercase(),
                }),
                number: *number,
            },
            Self::GitHubPr { repo, number } => Self::GitHubIssueOrPr {
                repo: Some(repo.to_ascii_lowercase()),
                number: *number,
            },
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TodoReference {
    pub kind: TodoReferenceKind,
    pub source_line: String,
    pub file_path: String,
    pub line_number: u64,
    /// String token as matched from the TODO reference segment.
    pub original_reference: String,
    /// Suggested shorter format for URL-form references; `None` if already in preferred form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_format: Option<String>,
}

impl TodoReference {
    #[must_use]
    pub fn new(
        kind: TodoReferenceKind,
        source_line: &str,
        file_path: &str,
        line_number: u64,
        original_reference: &str,
        recommended_format: Option<String>,
    ) -> Self {
        Self {
            kind,
            source_line: source_line.trim().to_string(),
            file_path: file_path.to_string(),
            line_number,
            original_reference: original_reference.to_string(),
            recommended_format,
        }
    }

    #[must_use]
    pub fn display(&self) -> String {
        match &self.kind {
            TodoReferenceKind::GitHubIssueOrPr {
                repo: Some(repo),
                number,
            }
            | TodoReferenceKind::GitHubPr { repo, number } => {
                return format!("github.com/{repo}#{number}");
            }
            TodoReferenceKind::GitLabIssue {
                project: Some(project),
                number,
            } if project.split('/').count() == 2 => {
                return format!("gitlab.com/{project}#{number}");
            }
            _ => {}
        }
        let (scope, sigil, number) = match &self.kind {
            TodoReferenceKind::ForgeRelativeReference { project, number } => {
                (project.as_deref(), '#', number)
            }
            TodoReferenceKind::GitLabIssue {
                project, number, ..
            } => (project.as_deref(), '#', number),
            TodoReferenceKind::GitHubIssueOrPr { repo, number, .. } => {
                (repo.as_deref(), '#', number)
            }
            TodoReferenceKind::GitLabMr {
                project, number, ..
            } => (project.as_deref(), '!', number),
            TodoReferenceKind::GitHubPr { repo, number, .. } => (Some(repo.as_str()), '#', number),
            TodoReferenceKind::GitLabEpic { group, number, .. } => (group.as_deref(), '&', number),
            TodoReferenceKind::GitLabWorkItem { group, number } => {
                (Some(group.as_str()), '#', number)
            }
        };
        format!("{}{sigil}{number}", scope.unwrap_or_default())
    }

    #[must_use]
    pub fn source_line(&self) -> &str {
        &self.source_line
    }

    #[must_use]
    pub fn file_path(&self) -> &str {
        &self.file_path
    }

    #[must_use]
    pub const fn line_number(&self) -> u64 {
        self.line_number
    }

    /// The item this reference points at; see [`TodoReferenceKind::resolve`].
    #[must_use]
    pub fn resolve(&self, project_detection: &ProjectDetection) -> Option<TodoReferenceKind> {
        self.kind.resolve(project_detection)
    }

    /// The canonical `https://` URL of this reference.
    ///
    /// Bare and two-segment issue references resolve against the detected
    /// forge; local `!N` and `&N` require a GitLab project.
    #[must_use]
    pub fn expand_url(&self, project_detection: &ProjectDetection) -> Option<String> {
        let local_project = || match project_detection {
            ProjectDetection::GitLab(project) => Some(project.as_str()),
            _ => None,
        };
        Some(match &self.kind {
            TodoReferenceKind::ForgeRelativeReference { project, number } => {
                match project_detection {
                    ProjectDetection::GitHub(repo) => {
                        let repo = project.as_deref().unwrap_or(repo);
                        format!("https://github.com/{repo}/issues/{number}")
                    }
                    ProjectDetection::GitLab(current) => {
                        let project = project.as_deref().unwrap_or(current);
                        format!("https://gitlab.com/{project}/-/work_items/{number}")
                    }
                    ProjectDetection::None => return None,
                }
            }
            TodoReferenceKind::GitLabIssue { project, number } => {
                let project = project.as_deref().or_else(local_project)?;
                format!("https://gitlab.com/{project}/-/work_items/{number}")
            }
            TodoReferenceKind::GitLabMr { project, number } => {
                let project = project.as_deref().or_else(local_project)?;
                format!("https://gitlab.com/{project}/-/merge_requests/{number}")
            }
            TodoReferenceKind::GitLabEpic { group, number } => {
                let group = match group {
                    Some(group) => group.as_str(),
                    None => local_project()?.rsplit_once('/')?.0,
                };
                format!("https://gitlab.com/groups/{group}/-/epics/{number}")
            }
            TodoReferenceKind::GitLabWorkItem { group, number } => {
                format!("https://gitlab.com/groups/{group}/-/work_items/{number}")
            }
            TodoReferenceKind::GitHubIssueOrPr { repo, number } => {
                let repo = match repo {
                    Some(repo) => repo.as_str(),
                    None => match project_detection {
                        ProjectDetection::GitHub(repo) => repo.as_str(),
                        _ => return None,
                    },
                };
                format!("https://github.com/{repo}/issues/{number}")
            }
            TodoReferenceKind::GitHubPr { repo, number } => {
                format!("https://github.com/{repo}/pull/{number}")
            }
        })
    }

    #[must_use]
    pub fn suggest_simplified_format(
        &self,
        project_detection: &ProjectDetection,
    ) -> Option<ReferenceWarning> {
        let base_suggestion = self.recommended_format.as_deref()?;

        let suggestion = match &self.kind {
            TodoReferenceKind::GitLabIssue {
                project: Some(project),
                number,
                ..
            } => {
                if project_detection.matches_gitlab(project) {
                    format!("#{number}")
                } else if project.split('/').count() == 2 {
                    if matches!(project_detection, ProjectDetection::GitLab(_)) {
                        format!("{project}#{number}")
                    } else {
                        format!("gitlab.com/{project}#{number}")
                    }
                } else {
                    base_suggestion.to_string()
                }
            }
            TodoReferenceKind::GitLabMr {
                project: Some(project),
                number,
                ..
            } => {
                if project_detection.matches_gitlab(project) {
                    format!("!{number}")
                } else {
                    base_suggestion.to_string()
                }
            }
            TodoReferenceKind::GitLabEpic {
                group: Some(group),
                number,
                ..
            } => {
                if project_detection.parent_group_matches(group) {
                    format!("&{number}")
                } else {
                    base_suggestion.to_string()
                }
            }
            _ => base_suggestion.to_string(),
        };

        if suggestion == self.original_reference {
            return None;
        }
        Some(ReferenceWarning {
            reference: self.clone(),
            original: self.original_reference.clone(),
            suggestion,
        })
    }
}

/// What a reference token says, before it is tied to a location in a file.
struct ParsedReference {
    kind: TodoReferenceKind,
    recommended_format: Option<String>,
}

type ExtractorFn = Box<dyn Fn(&regex::Captures<'_>) -> Option<ParsedReference> + Send + Sync>;

type Pattern = (Regex, ExtractorFn);

pub struct TodoExtractor {
    todo_ref_pattern: Regex,
    patterns: Vec<(Regex, ExtractorFn)>,
    exclude_file_regexes: Vec<Regex>,
    include_hidden: bool,
}

const PATH_SEGMENT: &str = r"[A-Za-z0-9_](?:[A-Za-z0-9_.-]*[A-Za-z0-9_])?";

fn nested_path_regex(prefix: &str, sigil: &str) -> Regex {
    Regex::new(&format!(
        r"^{prefix}({PATH_SEGMENT}(?:/{PATH_SEGMENT})+){sigil}(\d+)$"
    ))
    .unwrap()
}

/// Whether the first segment of `path` cannot start a project or group path.
///
/// `github.com` and `gitlab.com` are hosts, not namespaces.
/// GitLab uses the `groups/` path segment in URLs (`gitlab.com/groups/<path>`)
/// to distinguish groups from projects, so `groups` is reserved as a top-level namespace.
fn is_reserved_first_segment(path: &str) -> bool {
    matches!(
        path.split('/').next(),
        Some("github.com" | "gitlab.com" | "groups")
    )
}

fn gitlab_issue_short_form(project: &str, number: u32) -> String {
    if project.split('/').count() == 2 {
        format!("gitlab.com/{project}#{number}")
    } else {
        format!("{project}#{number}")
    }
}

fn forge_relative_reference_pattern() -> Pattern {
    (
        Regex::new(r"^#(\d+)$").unwrap(),
        Box::new(|captures: &regex::Captures<'_>| {
            let number = captures.get(1)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::ForgeRelativeReference {
                    project: None,
                    number,
                },
                recommended_format: None,
            })
        }),
    )
}

fn gitlab_group_work_item_url_pattern() -> Pattern {
    // GitLab group-level work items with optional schema:
    // https://gitlab.com/groups/groupname/.../path/-/work_items/123
    // gitlab.com/groups/groupname/.../path/-/work_items/123
    // NOTE: must come BEFORE the project issue pattern, which would otherwise
    // read `groups/<groupname>` as a project path.
    (
        Regex::new(r"^(?:https?://)?gitlab\.com/groups/([^/]+(?:/[^/]+)*?)/-/work_items/(\d+)$")
            .unwrap(),
        Box::new(|caps: &regex::Captures<'_>| {
            let group = caps.get(1)?.as_str().to_string();
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            // `a/b#N` parses as a project issue, so only a single-segment group
            // has a short form that round-trips.
            let recommended = group
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                .then(|| format!("{group}#{number}"));
            Some(ParsedReference {
                kind: TodoReferenceKind::GitLabWorkItem { group, number },
                recommended_format: recommended,
            })
        }),
    )
}

fn gitlab_issue_url_pattern() -> Pattern {
    // GitLab issues/work items with optional schema:
    // https://gitlab.com/groupname/.../repo/-/issues/123
    // gitlab.com/groupname/.../repo/-/issues/123
    // https://gitlab.com/groupname/.../repo/-/work_items/123
    // gitlab.com/groupname/.../repo/-/work_items/123
    (
        Regex::new(
            r"^(?:https?://)?gitlab\.com/([^/]+(?:/[^/]+)*?)/-/(?:issues|work_items)/(\d+)$",
        )
        .unwrap(),
        Box::new(|caps: &regex::Captures<'_>| {
            let project = caps.get(1)?.as_str().to_string();
            // `groups/...` URLs are group-level; never treat them as projects.
            if project == "groups" || project.starts_with("groups/") {
                return None;
            }
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitLabIssue {
                    project: Some(project.clone()),
                    number,
                },
                recommended_format: Some(gitlab_issue_short_form(&project, number)),
            })
        }),
    )
}

fn github_issue_url_pattern() -> Pattern {
    // GitHub issues with optional schema:
    // https://github.com/owner/repo/issues/123
    // github.com/owner/repo/issues/123
    (
        Regex::new(r"^(?:https?://)?github\.com/([^/]+/[^/]+)/issues/(\d+)$").unwrap(),
        Box::new(|caps: &regex::Captures<'_>| {
            let repo = caps.get(1)?.as_str().to_string();
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitHubIssueOrPr {
                    repo: Some(repo.clone()),
                    number,
                },
                recommended_format: Some(format!("github.com/{repo}#{number}")),
            })
        }),
    )
}

fn github_issue_shorthand_pattern() -> Pattern {
    // GitHub issues in shorthand format: github.com/owner/repo#123
    (
        Regex::new(r"^github\.com/([^/]+/[^/]+)#(\d+)$").unwrap(),
        Box::new(|caps: &regex::Captures<'_>| {
            let repo = caps.get(1)?.as_str().to_string();
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitHubIssueOrPr {
                    repo: Some(repo),
                    number,
                },
                recommended_format: None,
            })
        }),
    )
}

fn project_issue_rendered_pattern() -> Pattern {
    // Two-segment project paths exist on both forges; longer paths are GitLab-only.
    (
        nested_path_regex("", "#"),
        Box::new(|caps: &regex::Captures<'_>| {
            let project = caps.get(1)?.as_str().to_string();
            if is_reserved_first_segment(&project) {
                return None;
            }
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                // GitHub projects are always two-segment paths,
                // but GitLab projects can have an arbitrary number of subgroups,
                // so a path that is exactly two segments is ambiguous.
                kind: if project.split('/').count() == 2 {
                    TodoReferenceKind::ForgeRelativeReference {
                        project: Some(project),
                        number,
                    }
                } else {
                    TodoReferenceKind::GitLabIssue {
                        project: Some(project),
                        number,
                    }
                },
                recommended_format: None,
            })
        }),
    )
}

fn gitlab_group_work_item_rendered_pattern() -> Pattern {
    // GitLab group-level work items in rendered format: groupname#123
    // Only a single path segment; `groupname/repo#123` is a project issue (above).
    (
        Regex::new(&format!(r"^({PATH_SEGMENT})#(\d+)$")).unwrap(),
        Box::new(|caps: &regex::Captures<'_>| {
            let group = caps.get(1)?.as_str().to_string();
            if is_reserved_first_segment(&group) {
                return None;
            }
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitLabWorkItem { group, number },
                recommended_format: None,
            })
        }),
    )
}

fn local_gitlab_mr_pattern() -> Pattern {
    // Local GitLab MRs: !123
    (
        Regex::new(r"^!(\d+)$").unwrap(),
        Box::new(|caps: &regex::Captures<'_>| {
            let number = caps.get(1)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitLabMr {
                    project: None,
                    number,
                },
                recommended_format: None,
            })
        }),
    )
}

fn gitlab_mr_url_pattern() -> Pattern {
    // GitLab MRs with optional schema:
    // https://gitlab.com/groupname/.../repo/-/merge_requests/123
    // gitlab.com/groupname/.../repo/-/merge_requests/123
    (
        Regex::new(r"^(?:https?://)?gitlab\.com/([^/]+(?:/[^/]+)*?)/-/merge_requests/(\d+)$")
            .unwrap(),
        Box::new(|caps: &regex::Captures<'_>| {
            let project = caps.get(1)?.as_str().to_string();
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitLabMr {
                    project: Some(project.clone()),
                    number,
                },
                recommended_format: Some(format!("{project}!{number}")),
            })
        }),
    )
}

fn gitlab_mr_rendered_pattern() -> Pattern {
    // GitLab MRs in rendered format: groupname/subgroup/repo!123
    (
        nested_path_regex("", "!"),
        Box::new(|caps: &regex::Captures<'_>| {
            let project = caps.get(1)?.as_str().to_string();
            if is_reserved_first_segment(&project) {
                return None;
            }
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitLabMr {
                    project: Some(project),
                    number,
                },
                recommended_format: None,
            })
        }),
    )
}

fn github_pr_url_pattern() -> Pattern {
    // GitHub PRs with optional schema:
    // https://github.com/owner/repo/pull/123
    // github.com/owner/repo/pull/123
    (
        Regex::new(r"^(?:https?://)?github\.com/([^/]+/[^/]+)/pull/(\d+)$").unwrap(),
        Box::new(|caps: &regex::Captures<'_>| {
            let repo = caps.get(1)?.as_str().to_string();
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitHubPr { repo, number },
                recommended_format: None,
            })
        }),
    )
}

fn github_pr_bang_pattern() -> Pattern {
    // GitHub PRs with GitLab-style `!` syntax; the github.com host makes it unambiguous:
    // https://github.com/owner/repo!123
    // github.com/owner/repo!123
    (
        Regex::new(r"^(?:https?://)?github\.com/([^/]+/[^/!]+)!(\d+)$").unwrap(),
        Box::new(|caps: &regex::Captures<'_>| {
            let repo = caps.get(1)?.as_str().to_string();
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitHubPr { repo, number },
                recommended_format: None,
            })
        }),
    )
}

fn local_gitlab_epic_pattern() -> Pattern {
    // Local GitLab epics: &123
    (
        Regex::new(r"^&(\d+)$").unwrap(),
        Box::new(|caps: &regex::Captures<'_>| {
            let number = caps.get(1)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitLabEpic {
                    group: None,
                    number,
                },
                recommended_format: None,
            })
        }),
    )
}

fn gitlab_epic_url_pattern() -> Pattern {
    // GitLab epics with optional schema:
    // https://gitlab.com/groups/groupname/.../path/-/epics/123
    // gitlab.com/groups/groupname/.../path/-/epics/123
    (
        Regex::new(r"^(?:https?://)?gitlab\.com/groups/([^/]+(?:/[^/]+)*?)/-/epics/(\d+)$")
            .unwrap(),
        Box::new(|caps: &regex::Captures<'_>| {
            let group = caps.get(1)?.as_str().to_string();
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitLabEpic {
                    group: Some(group.clone()),
                    number,
                },
                recommended_format: Some(format!("{group}&{number}")),
            })
        }),
    )
}

fn gitlab_epic_rendered_pattern() -> Pattern {
    // GitLab epics in rendered format: groupname/subgroup/path&123
    (
        nested_path_regex("", "&"),
        Box::new(|caps: &regex::Captures<'_>| {
            let group = caps.get(1)?.as_str().to_string();
            if is_reserved_first_segment(&group) {
                return None;
            }
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                kind: TodoReferenceKind::GitLabEpic {
                    group: Some(group),
                    number,
                },
                recommended_format: None,
            })
        }),
    )
}

fn gitlab_host_shorthand_patterns() -> Vec<Pattern> {
    // Host-prefixed shorthand, no schema: gitlab.com/groupname/repo#123, !123, and groupname/subgroup&123
    let issue: Pattern = (
        nested_path_regex(r"gitlab\.com/", "#"),
        Box::new(|caps: &regex::Captures<'_>| {
            let project = caps.get(1)?.as_str().to_string();
            if is_reserved_first_segment(&project) {
                return None;
            }
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                recommended_format: Some(gitlab_issue_short_form(&project, number)),
                kind: TodoReferenceKind::GitLabIssue {
                    project: Some(project),
                    number,
                },
            })
        }),
    );
    let mr: Pattern = (
        nested_path_regex(r"gitlab\.com/", "!"),
        Box::new(|caps: &regex::Captures<'_>| {
            let project = caps.get(1)?.as_str().to_string();
            if is_reserved_first_segment(&project) {
                return None;
            }
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                recommended_format: Some(format!("{project}!{number}")),
                kind: TodoReferenceKind::GitLabMr {
                    project: Some(project),
                    number,
                },
            })
        }),
    );
    let epic: Pattern = (
        nested_path_regex(r"gitlab\.com/", "&"),
        Box::new(|caps: &regex::Captures<'_>| {
            let group = caps.get(1)?.as_str().to_string();
            if is_reserved_first_segment(&group) {
                return None;
            }
            let number = caps.get(2)?.as_str().parse::<u32>().ok()?;
            Some(ParsedReference {
                recommended_format: Some(format!("{group}&{number}")),
                kind: TodoReferenceKind::GitLabEpic {
                    group: Some(group),
                    number,
                },
            })
        }),
    );
    vec![issue, mr, epic]
}

impl Default for TodoExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl TodoExtractor {
    #[must_use]
    pub fn new() -> Self {
        Self::with_exclude_file_regex("").expect("empty string is a valid regex")
    }

    pub fn with_exclude_file_regex(exclude_file_regex: &str) -> anyhow::Result<Self> {
        let exclude_file_regexes = if exclude_file_regex.trim().is_empty() {
            Vec::new()
        } else {
            vec![Regex::new(exclude_file_regex)?]
        };
        Ok(Self::with_exclude_file_regexes(exclude_file_regexes))
    }

    /// Whether to search hidden files and directories, other than `.git` and `.jj`.
    #[must_use]
    pub const fn include_hidden(mut self, include_hidden: bool) -> Self {
        self.include_hidden = include_hidden;
        self
    }

    /// Exclude files matching any of the compiled regexes, independently of the others.
    #[must_use]
    pub fn with_exclude_file_regexes(exclude_file_regexes: Vec<Regex>) -> Self {
        // Extract TODO reference candidates in two forms:
        // 1) TODO <single-ref>:
        // 2) TODO(<multiple-refs>) or TODO (<multiple-refs>)
        //
        // This is intentionally applied with captures_iter so multiple TODOs on one line are
        // each processed independently, e.g. "TODO (#7) TODO #18: TODO(#1,#2)".
        let todo_ref_pattern = Regex::new(
            r"(?x)
                \bTODO\b # TODO on a word boundary
                (?:
                    \s+
                    (?P<single_ref>
                        (?:https?://)?  # refs can start with a URL schema
                        [^\s():]+       # refs can't contain whitespace or parentheses, or colons after the URL schema
                    )
                    (?:
                        :?                # may be followed by a colon
                        (?:
                            \s+               # 'TODO <ref>:' with trailing text
                            |$                # 'TODO <ref>:' at end of line
                        )
                    )
                    |
                    \s*\(
                    (?P<multiple_refs>[^)]+?)
                    \)
                )
            ",
        )
        .unwrap();

        let mut patterns: Vec<Pattern> = vec![
            forge_relative_reference_pattern(),
            gitlab_group_work_item_url_pattern(),
            gitlab_issue_url_pattern(),
            github_issue_url_pattern(),
            github_issue_shorthand_pattern(),
            project_issue_rendered_pattern(),
            gitlab_group_work_item_rendered_pattern(),
            local_gitlab_mr_pattern(),
            gitlab_mr_url_pattern(),
            gitlab_mr_rendered_pattern(),
            github_pr_url_pattern(),
            github_pr_bang_pattern(),
            local_gitlab_epic_pattern(),
            gitlab_epic_url_pattern(),
            gitlab_epic_rendered_pattern(),
        ];
        patterns.extend(gitlab_host_shorthand_patterns());

        Self {
            todo_ref_pattern,
            patterns,
            exclude_file_regexes,
            include_hidden: false,
        }
    }

    /// Simplifies each reference token (such as a URL) outside of any source file.
    ///
    /// Returns the simplified references and the tokens that were not recognized.
    #[must_use]
    pub fn simplify_urls<'a>(
        &self,
        urls: &'a [String],
        project_detection: &ProjectDetection,
    ) -> (Vec<String>, Vec<&'a String>) {
        let mut simplified = Vec::with_capacity(urls.len());
        let mut unrecognized = Vec::new();
        for url in urls {
            match self.extract_token_reference(url, "", "", 0) {
                Some(reference) => simplified.push(
                    reference
                        .suggest_simplified_format(project_detection)
                        .map_or_else(|| url.clone(), |warning| warning.suggestion),
                ),
                None => unrecognized.push(url),
            }
        }
        (simplified, unrecognized)
    }

    /// Returns the expanded URLs and the tokens that were not recognized or could not be resolved.
    #[must_use]
    pub fn expand_refs<'a>(
        &self,
        references: &'a [String],
        project_detection: &ProjectDetection,
    ) -> (Vec<String>, Vec<&'a String>) {
        let mut expanded = Vec::with_capacity(references.len());
        let mut unresolved = Vec::new();
        for reference in references {
            match self
                .extract_token_reference(reference, "", "", 0)
                .and_then(|parsed| parsed.expand_url(project_detection))
            {
                Some(url) => expanded.push(url),
                None => unresolved.push(reference),
            }
        }
        (expanded, unresolved)
    }

    /// The item that `token` (a reference in any spelling) points at,
    /// or `None` if it is not a recognized, resolvable reference.
    #[must_use]
    pub fn resolve_token(
        &self,
        token: &str,
        project_detection: &ProjectDetection,
    ) -> Option<TodoReferenceKind> {
        self.parse_token(token)?.kind.resolve(project_detection)
    }

    fn parse_token(&self, token: &str) -> Option<ParsedReference> {
        let token = token.trim();
        if token.is_empty() {
            return None;
        }

        self.patterns.iter().find_map(|(pattern, extractor)| {
            pattern.captures(token).and_then(|caps| extractor(&caps))
        })
    }

    fn extract_token_reference(
        &self,
        token: &str,
        line: &str,
        file_path: &str,
        line_number: u64,
    ) -> Option<TodoReference> {
        let parsed = self.parse_token(token)?;
        Some(TodoReference::new(
            parsed.kind,
            line,
            file_path,
            line_number,
            token.trim(),
            parsed.recommended_format,
        ))
    }

    /// Records references found on `line`, or a lint violation if it has none.
    fn process_line(
        &self,
        line: &str,
        file_path: &str,
        lnum: u64,
        refs: &Mutex<HashSet<TodoReference>>,
        viols: &Mutex<LintViolations>,
    ) {
        let mut line_has_match = false;

        for todo_captures in self.todo_ref_pattern.captures_iter(line) {
            if let Some(single_ref) = todo_captures.name("single_ref") {
                let single_ref = single_ref.as_str();
                if single_ref.trim() == "performance" {
                    line_has_match = true;
                    continue;
                }

                if let Some(reference) =
                    self.extract_token_reference(single_ref, line, file_path, lnum)
                {
                    line_has_match = true;
                    refs.lock().unwrap().insert(reference);
                }
            }

            if let Some(multiple_refs) = todo_captures.name("multiple_refs") {
                for token in multiple_refs.as_str().split(',').map(str::trim) {
                    if token.is_empty() {
                        continue;
                    }

                    if token.trim() == "performance" {
                        line_has_match = true;
                        continue;
                    }

                    if let Some(reference) =
                        self.extract_token_reference(token, line, file_path, lnum)
                    {
                        line_has_match = true;
                        refs.lock().unwrap().insert(reference);
                    }
                }
            }
        }

        if !line_has_match {
            viols.lock().unwrap().push(LintViolation {
                source_line: line.trim().to_string(),
                file_path: file_path.to_string(),
                line_number: lnum,
            });
        }
    }

    pub fn extract_from_directory(&self, dir: &Path) -> anyhow::Result<ExtractionResult> {
        tracing::debug!(
            "Extracting TODO references from directory: {}",
            dir.display()
        );
        let all_references = Arc::new(Mutex::new(HashSet::new()));
        let lint_violations: Arc<Mutex<LintViolations>> = Arc::new(Mutex::new(Vec::new()));

        // Build a combined regex pattern that matches all tracked TODO-like markers.
        // Searcher only invokes the callback on matching lines,
        // so this must include all lint-triggering keywords (e.g. FIXME), not just TODO.
        // Lowercase `todo` and `temp` are ignored unless they are clearly part of a single-line code comment,
        // since common patterns such as `temp` as a variable and the `todo!` Rust macro would otherwise trigger false positives.
        // Uppercase `TEMP` and `TEMPORARY` always lint.
        // Lowercase `temporary` is intentionally permitted: it is a useful word in ordinary prose.
        let todo_pattern = r"\bTODO\b|(?i:\b(?:xxx|fixme|tbd|mvp)\b)|\bTEMP(?:ORARY)?\b|(?:#|//).*(?:\btemp\b|\btodo(?:\b$|\b[^-]))";
        let matcher = RegexMatcher::new(todo_pattern)?;

        for entry in walk_source_files(dir, self.include_hidden) {
            let path = entry.path();
            tracing::debug!("Processing file: {}", path.display());
            let relative_file_path_str = path
                .strip_prefix(dir)
                .unwrap_or(path)
                .to_string_lossy()
                .to_string();

            if self
                .exclude_file_regexes
                .iter()
                .any(|pattern| pattern.is_match(&relative_file_path_str))
            {
                continue;
            }

            let refs = Arc::clone(&all_references);
            let viols = Arc::clone(&lint_violations);
            let file_path_str = path.to_string_lossy().to_string();

            // Use grep-searcher to efficiently search the file
            let mut searcher = SearcherBuilder::new()
                .binary_detection(BinaryDetection::quit(b'\0'))
                .build();
            let result = searcher.search_path(
                &matcher,
                path,
                UTF8(|lnum, line| {
                    self.process_line(line, &file_path_str, lnum, &refs, &viols);
                    Ok(true)
                }),
            );

            // Log errors for individual files (e.g., binary files, permission issues)
            if let Err(e) = result {
                tracing::warn!("Failed to search file {}: {}", path.display(), e);
            }
        }

        let references = Arc::try_unwrap(all_references).map_or_else(
            |arc| arc.lock().unwrap().clone(),
            |mutex| mutex.into_inner().unwrap(),
        );
        let lint_violations = Arc::try_unwrap(lint_violations).map_or_else(
            |arc| arc.lock().unwrap().clone(),
            |mutex| mutex.into_inner().unwrap(),
        );
        let mut deduped_lint_violations: HashMap<(String, u64, String), LintViolation> =
            HashMap::new();
        for violation in lint_violations {
            deduped_lint_violations
                .entry((
                    violation.file_path.clone(),
                    violation.line_number,
                    violation.source_line.clone(),
                ))
                .or_insert(violation);
        }
        let mut lint_violations: Vec<LintViolation> =
            deduped_lint_violations.into_values().collect();
        lint_violations.sort_by(|a, b| {
            a.file_path
                .cmp(&b.file_path)
                .then(a.line_number.cmp(&b.line_number))
                .then(a.source_line.cmp(&b.source_line))
        });
        tracing::debug!(directory=%dir.display(), ?references, ?lint_violations, "Extracted TODO references");
        Ok(ExtractionResult {
            references,
            lint_violations,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_bare_reference_in_either_forge() {
        let kind = TodoReferenceKind::ForgeRelativeReference {
            project: None,
            number: 71,
        };

        assert_eq!(
            kind.resolve(&ProjectDetection::GitHub(
                "rigetti/todo-curator".to_string()
            )),
            Some(TodoReferenceKind::GitHubIssueOrPr {
                repo: Some("rigetti/todo-curator".to_string()),
                number: 71,
            })
        );
        assert_eq!(
            kind.resolve(&ProjectDetection::GitLab("group/project".to_string())),
            Some(TodoReferenceKind::GitLabIssue {
                project: Some("group/project".to_string()),
                number: 71,
            })
        );
        assert_eq!(kind.resolve(&ProjectDetection::None), None);
    }

    #[test]
    fn resolves_and_expands_qualified_references_using_the_detected_forge() {
        let extractor = TodoExtractor::new();
        let github = ProjectDetection::GitHub("other/repo".to_string());
        let gitlab = ProjectDetection::GitLab("other/repo".to_string());
        let qualified = TodoReferenceKind::ForgeRelativeReference {
            project: Some("Owner/Repo".to_string()),
            number: 7,
        };
        assert_eq!(
            extractor.parse_token("Owner/Repo#7").unwrap().kind,
            qualified
        );
        assert_eq!(
            qualified.resolve(&github),
            extractor.resolve_token("github.com/owner/repo#7", &github)
        );
        assert_eq!(
            qualified.resolve(&gitlab),
            extractor.resolve_token("gitlab.com/Owner/Repo#7", &gitlab)
        );
        assert_eq!(qualified.resolve(&ProjectDetection::None), None);

        let refs = vec!["#7".to_string(), "Owner/Repo#7".to_string()];
        assert_eq!(
            extractor.expand_refs(&refs, &github).0,
            [
                "https://github.com/other/repo/issues/7",
                "https://github.com/Owner/Repo/issues/7"
            ]
        );
        assert_eq!(
            extractor.expand_refs(&refs, &gitlab).0,
            [
                "https://gitlab.com/other/repo/-/work_items/7",
                "https://gitlab.com/Owner/Repo/-/work_items/7"
            ]
        );
        assert_eq!(
            extractor
                .expand_refs(&refs, &ProjectDetection::None)
                .1
                .len(),
            2
        );

        assert!(matches!(
            extractor.parse_token("group/sub/project#7").unwrap().kind,
            TodoReferenceKind::GitLabIssue { .. }
        ));
        assert!(matches!(
            extractor
                .parse_token("gitlab.com/Owner/Repo#7")
                .unwrap()
                .kind,
            TodoReferenceKind::GitLabIssue { .. }
        ));
    }

    #[test]
    fn gitlab_shortening_keeps_forge_when_context_is_not_gitlab() {
        let extractor = TodoExtractor::new();
        let input = "https://gitlab.com/owner/repo/-/issues/7".to_string();
        let refs = [input];
        for detection in [
            ProjectDetection::None,
            ProjectDetection::GitHub("other/repo".into()),
        ] {
            assert_eq!(
                extractor.simplify_urls(&refs, &detection).0,
                ["gitlab.com/owner/repo#7"]
            );
        }
        assert_eq!(
            extractor
                .simplify_urls(&refs, &ProjectDetection::GitLab("other/repo".into()))
                .0,
            ["owner/repo#7"]
        );
    }
}
