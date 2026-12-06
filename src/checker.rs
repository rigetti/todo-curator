use crate::todo::{TodoReference, TodoReferenceKind};
use anyhow::{Context, Result};
use gitlab::api::projects::{issues, merge_requests};
use gitlab::api::{AsyncClient, AsyncQuery, RestClient};
use gitlab::AsyncGitlab;
use gix::bstr::ByteSlice;
use octocrab::Octocrab;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use std::env;

#[derive(Debug, Clone)]
pub enum ProjectDetection {
    None,
    GitHub(String),
    GitLab(String),
}

impl ProjectDetection {
    /// Return true when this detection is GitLab and the project path matches exactly.
    #[must_use]
    pub fn matches_gitlab(&self, project_path: &str) -> bool {
        match self {
            Self::GitLab(project) => project == project_path,
            _ => false,
        }
    }

    /// Return true when this detection is GitLab and its parent group matches the expected group.
    #[must_use]
    pub fn parent_group_matches(&self, group_path: &str) -> bool {
        match self {
            Self::GitLab(project) => project
                .rsplit_once('/')
                .is_some_and(|(parent, _)| parent == group_path),
            _ => false,
        }
    }
}

/// Issue state as returned by the GitLab REST API.
///
/// `gitlab` only offers query-filter enums for this, which do not implement `Deserialize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum IssueState {
    Opened,
    Closed,
}

/// Merge request state as returned by the GitLab REST API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum MergeRequestState {
    Opened,
    Closed,
    Locked,
    Merged,
}

#[derive(Debug, Deserialize)]
struct GitLabIssue {
    title: String,
    state: IssueState,
}

#[derive(Debug, Deserialize)]
struct GitLabMergeRequest {
    iid: u32,
    title: String,
    state: MergeRequestState,
    description: Option<String>,
}

const GITHUB_OPEN_PRS_FOR_BRANCH_QUERY: &str =
    "query($owner: String!, $name: String!, $branch: String!) { \
    repository(owner: $owner, name: $name) { \
        pullRequests(headRefName: $branch, states: OPEN, first: 20) { \
            nodes { number headRepository { nameWithOwner } } \
        } \
    } \
}";

const GITHUB_CLOSING_ISSUES_QUERY: &str =
    "query($owner: String!, $name: String!, $number: Int!) { \
    repository(owner: $owner, name: $name) { \
        pullRequest(number: $number) { \
            closingIssuesReferences(first: 100) { nodes { number repository { nameWithOwner } } } \
        } \
    } \
}";

/// How to find the GitLab merge request under check.
#[derive(Debug, Clone, PartialEq, Eq)]
enum GitLabMrSelector {
    Iid(u32),
    SourceBranch(String),
}

/// The change request (merge request or pull request) under check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentChangeRequestInfo {
    pub iid: u32,
    pub closing_issues: Vec<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ClosedReference {
    pub reference: TodoReference,
    pub title: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct NotFoundReference {
    pub reference: TodoReference,
    pub error: String,
}

pub struct CheckResult {
    pub closed: Vec<ClosedReference>,
    pub not_found: Vec<NotFoundReference>,
}

/// How a GitLab token is presented to the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GitlabAuthKind {
    /// `PRIVATE-TOKEN` header.
    Pat,
    /// `Authorization: Bearer` header.
    OAuth2,
    /// `JOB-TOKEN` header (CI job token).
    Job,
}

impl std::str::FromStr for GitlabAuthKind {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pat" => Ok(Self::Pat),
            "oauth" | "oauth2" | "bearer" => Ok(Self::OAuth2),
            "job" => Ok(Self::Job),
            other => anyhow::bail!(
                "Unknown Gitlab token type {other:?}; expected one of: pat, oauth2 (oauth, bearer), job"
            ),
        }
    }
}

/// GitLab credentials read from the environment.
#[derive(Debug, Clone)]
struct GitlabAuth {
    kind: GitlabAuthKind,
    token: SecretString,
}

impl GitlabAuth {
    /// Read the GitLab token and auth scheme from the environment,
    /// or `None` if no token is set.
    ///
    /// The token is `GITLAB_TOKEN`, else `GL_TOKEN`, else `CI_JOB_TOKEN`.
    /// The scheme is `GITLAB_TOKEN_TYPE` (or `GL_TOKEN_TYPE`).
    /// A missing type means `pat`,
    /// except when the only token is `CI_JOB_TOKEN`, which means `job`.
    /// An unrecognized type is an error,
    /// as is an explicit non-`job` type with `CI_JOB_TOKEN` as the only token:
    /// an explicit type means a token of that type was expected but is missing.
    fn from_env() -> Result<Option<Self>> {
        let env_var = StatusChecker::env_var;

        let (token, only_ci_job_token) =
            match env_var("GITLAB_TOKEN").or_else(|| env_var("GL_TOKEN")) {
                Some(token) => (token, false),
                None => match env_var("CI_JOB_TOKEN") {
                    Some(token) => (token, true),
                    None => return Ok(None),
                },
            };

        let kind = match env_var("GITLAB_TOKEN_TYPE").or_else(|| env_var("GL_TOKEN_TYPE")) {
            Some(value) => {
                let kind: GitlabAuthKind = value.parse()?;
                if only_ci_job_token && kind != GitlabAuthKind::Job {
                    anyhow::bail!(
                        "Explicit GitLab token type is {value:?}, but GITLAB_TOKEN (or GL_TOKEN) is not set or is empty \
                         and only CI_JOB_TOKEN is available. \
                         Set GITLAB_TOKEN, or set GITLAB_TOKEN_TYPE=job to use the CI job token."
                    );
                }
                kind
            }
            None if only_ci_job_token => GitlabAuthKind::Job,
            None => GitlabAuthKind::Pat,
        };

        Ok(Some(Self {
            kind,
            token: token.into(),
        }))
    }

    /// Build a GitLab client for `host` that authenticates with this token and scheme.
    async fn build(self, host: &str) -> Result<AsyncGitlab> {
        // `gitlab` takes the token only as a plain `String`.
        let mut builder = gitlab::GitlabBuilder::new(host, self.token.expose_secret());
        match self.kind {
            GitlabAuthKind::Pat => {}
            GitlabAuthKind::OAuth2 => {
                builder.oauth2_token();
            }
            GitlabAuthKind::Job => {
                builder.job_token();
            }
        }

        builder
            .build_async()
            .await
            .context("Failed to initialize GitLab client")
    }
}

pub struct StatusChecker {
    github_client: Option<Octocrab>,
    gitlab_client: Option<AsyncGitlab>,
    github_token_present: bool,
    gitlab_token_present: bool,
}

impl StatusChecker {
    fn normalize_project_path(path: &str) -> String {
        path.trim_start_matches('/')
            .trim_end_matches(".git")
            .to_string()
    }

    /// Detect project from git remote origin URL
    /// Returns `ProjectDetection` enum indicating GitHub, GitLab, or no project
    pub fn detect_project(path: &std::path::Path) -> ProjectDetection {
        // Check for CI_PROJECT_PATH first (GitLab CI)
        if let Some(ci_project_path) = Self::env_var("CI_PROJECT_PATH") {
            return ProjectDetection::GitLab(Self::normalize_project_path(&ci_project_path));
        }

        // GitHub Actions exposes the exact repository even when the checked-out
        // origin remote belongs to a fork.
        if let Some(github_repository) = Self::env_var("GITHUB_REPOSITORY") {
            return ProjectDetection::GitHub(Self::normalize_project_path(&github_repository));
        }

        // Try to discover git repository
        let repo = match gix::discover(path) {
            Ok(repo) => repo,
            Err(e) => {
                tracing::warn!(error=%e, "not in a valid git repository");
                return ProjectDetection::None;
            }
        };

        let remote = match repo.find_remote("origin") {
            Ok(remote) => remote,
            Err(e) => {
                tracing::warn!(error=%e, "failed to find origin remote");
                return ProjectDetection::None;
            }
        };

        let Some(url) = remote.url(gix::remote::Direction::Fetch) else {
            tracing::warn!("origin remote has no fetch URL");
            return ProjectDetection::None;
        };

        // Check host to determine GitHub vs GitLab
        match (
            url.host(),
            url.path_argument_safe().map(|bstr| bstr.to_str()),
        ) {
            (Some("github.com"), Some(Ok(path))) => {
                ProjectDetection::GitHub(Self::normalize_project_path(path))
            }
            (Some("gitlab.com"), Some(Ok(path))) => {
                ProjectDetection::GitLab(Self::normalize_project_path(path))
            }
            (host, path) => {
                tracing::warn!(?host, ?path, "unrecognized or invalid git remote URL");
                ProjectDetection::None
            }
        }
    }

    pub async fn new() -> Result<Self> {
        let (github_client, gitlab_client, github_token_present, gitlab_token_present) =
            Self::init_clients().await?;

        Ok(Self {
            github_client,
            gitlab_client,
            github_token_present,
            gitlab_token_present,
        })
    }

    async fn init_clients() -> Result<(Option<Octocrab>, Option<AsyncGitlab>, bool, bool)> {
        let github_token = Self::github_token();
        let gitlab_auth = GitlabAuth::from_env()?;

        let github_token_present = github_token.is_some();
        let gitlab_token_present = gitlab_auth.is_some();

        let github_client = Self::init_github_client(github_token)?;
        let gitlab_client = Self::init_gitlab_client(gitlab_auth).await?;

        Ok((
            github_client,
            gitlab_client,
            github_token_present,
            gitlab_token_present,
        ))
    }

    pub async fn validate_auth() -> Result<()> {
        let github_token = Self::github_token();
        if github_token.is_none() {
            anyhow::bail!("GitHub auth not configured: set GH_TOKEN or GITHUB_TOKEN");
        }

        let github_client =
            Self::init_github_client(github_token).context("Failed to initialize GitHub client")?;
        if github_client.is_none() {
            anyhow::bail!("Failed to initialize GitHub client");
        }

        let gitlab_auth = GitlabAuth::from_env().context("Failed to initialize GitLab client")?;
        if gitlab_auth.is_none() {
            anyhow::bail!("GitLab auth not configured: set GITLAB_TOKEN or GL_TOKEN");
        }

        let gitlab_client = Self::init_gitlab_client(gitlab_auth)
            .await
            .context("Failed to initialize GitLab client")?;
        if gitlab_client.is_none() {
            anyhow::bail!("Failed to initialize GitLab client");
        }

        Ok(())
    }

    /// Read an environment variable, treating a value that is empty or entirely
    /// whitespace as if the variable were unset.
    ///
    /// CI systems routinely expand an unset secret to an empty string, and an
    /// empty token is never usable: taking it at face value turns "no
    /// credentials for this forge" into a 401 from that forge.
    fn env_var(name: &str) -> Option<String> {
        let value = env::var(name).ok()?;
        let trimmed = value.trim();
        if trimmed.is_empty() {
            tracing::debug!(name, "ignoring environment variable set to an empty value");
            return None;
        }
        Some(trimmed.to_string())
    }

    fn github_token() -> Option<SecretString> {
        Self::env_var("GITHUB_TOKEN")
            .or_else(|| Self::env_var("GH_TOKEN"))
            .map(SecretString::from)
    }

    fn init_github_client(token: Option<SecretString>) -> Result<Option<Octocrab>> {
        let Some(token) = token else {
            return Ok(None);
        };

        let octocrab = Octocrab::builder()
            .personal_token(token)
            .build()
            .context("Failed to initialize GitHub client")?;

        Ok(Some(octocrab))
    }

    fn normalized_gitlab_host() -> String {
        let gitlab_host = Self::env_var("GITLAB_URL").unwrap_or_else(|| "gitlab.com".to_string());

        let mut cleaned = gitlab_host
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_start_matches("ssh://")
            .trim_start_matches("git@");

        // Handle generic ssh://user@host/path form.
        if let Some((user, rest)) = cleaned.split_once('@') {
            if !user.contains('/') {
                cleaned = rest;
            }
        }

        // Handle scp-like SSH remotes: host:path/to/repo.git.
        if let Some(colon_idx) = cleaned.find(':') {
            let slash_idx = cleaned.find('/');

            if slash_idx.is_none_or(|idx| colon_idx < idx) {
                if let Some(idx) = slash_idx {
                    let from_colon = &cleaned[colon_idx..idx];
                    if from_colon.chars().skip(1).all(|c| c.is_ascii_digit()) {
                        // host:port/path
                        cleaned = &cleaned[..idx];
                    } else {
                        // host:path
                        cleaned = &cleaned[..colon_idx];
                    }
                }
            }
        }

        cleaned
            .split('/')
            .next()
            .unwrap_or(cleaned)
            .trim_end_matches('/')
            .to_string()
    }

    async fn init_gitlab_client(auth: Option<GitlabAuth>) -> Result<Option<AsyncGitlab>> {
        let Some(auth) = auth else {
            return Ok(None);
        };

        Ok(Some(auth.build(&Self::normalized_gitlab_host()).await?))
    }

    pub fn check_auth(&self) -> Result<()> {
        if self.github_client.is_none() && self.gitlab_client.is_none() {
            anyhow::bail!(
                "No authentication configured.\n\
                Set GH_TOKEN (or GITHUB_TOKEN) and/or GITLAB_TOKEN (or GL_TOKEN) environment variables with your personal access tokens.\n\
                - GitHub: https://github.com/settings/tokens (requires 'repo' scope)\n\
                - GitLab: https://gitlab.com/-/user_settings/personal_access_tokens (requires 'api' scope)\n\
                Optionally set GITLAB_URL for self-hosted GitLab (defaults to gitlab.com)."
            );
        }

        if self.github_client.is_none() && !self.github_token_present {
            tracing::warn!("GitHub token not set; GitHub TODO checking will be skipped.");
        }
        if self.gitlab_client.is_none() && !self.gitlab_token_present {
            tracing::warn!("GitLab token not set; GitLab TODO checking will be skipped.");
        }

        Ok(())
    }

    pub async fn check_references(
        &self,
        default_project: &ProjectDetection,
        references: &[TodoReference],
    ) -> Result<CheckResult> {
        let mut closed = Vec::new();
        let mut not_found = Vec::new();

        for reference in references {
            match self
                .check_single_reference(default_project, reference)
                .await
            {
                Ok(Some(closed_ref)) => {
                    tracing::info!("Reference closed: {:?}", closed_ref.reference);
                    closed.push(closed_ref);
                }
                Ok(None) => {
                    tracing::info!("Reference exists but is not closed: {:?}", reference);
                }
                Err(e) => {
                    tracing::warn!(
                        "Reference not found or inaccessible: {:?}, error: {}",
                        reference,
                        e
                    );
                    not_found.push(NotFoundReference {
                        reference: reference.clone(),
                        error: e.to_string(),
                    });
                }
            }
        }

        Ok(CheckResult { closed, not_found })
    }

    async fn check_single_reference(
        &self,
        default_project: &ProjectDetection,
        reference: &TodoReference,
    ) -> Result<Option<ClosedReference>> {
        match &reference.kind {
            TodoReferenceKind::ForgeRelativeReference { project, number } => {
                match default_project {
                    ProjectDetection::GitHub(_) => {
                        self.check_github_issue(
                            default_project,
                            reference,
                            project.as_deref(),
                            *number,
                        )
                        .await
                    }
                    ProjectDetection::GitLab(_) => {
                        self.check_gitlab_issue(
                            default_project,
                            reference,
                            project.as_deref(),
                            *number,
                        )
                        .await
                    }
                    ProjectDetection::None => {
                        anyhow::bail!(
                            "Cannot resolve {} without a detected forge",
                            reference.display()
                        )
                    }
                }
            }
            TodoReferenceKind::GitLabIssue {
                project, number, ..
            } => {
                self.check_gitlab_issue(default_project, reference, project.as_deref(), *number)
                    .await
            }
            TodoReferenceKind::GitHubIssueOrPr { repo, number, .. } => {
                self.check_github_issue(default_project, reference, repo.as_deref(), *number)
                    .await
            }
            TodoReferenceKind::GitLabMr {
                project, number, ..
            } => {
                self.check_gitlab_mr(default_project, reference, project.as_deref(), *number)
                    .await
            }
            TodoReferenceKind::GitHubPr { repo, number, .. } => {
                self.check_github_pr(reference, repo, *number).await
            }
            TodoReferenceKind::GitLabEpic { group, number, .. } => {
                self.check_gitlab_epic(default_project, reference, group.as_deref(), *number)
                    .await
            }
            TodoReferenceKind::GitLabWorkItem { group, number } => {
                self.check_gitlab_work_item(reference, group, *number).await
            }
        }
    }

    async fn check_gitlab_issue(
        &self,
        default_project: &ProjectDetection,
        reference: &TodoReference,
        project: Option<&str>,
        number: u32,
    ) -> Result<Option<ClosedReference>> {
        let Some(client) = self.gitlab_client.as_ref() else {
            return Ok(None);
        };

        let project_path = match project {
            Some(p) => p,
            None => match default_project {
                ProjectDetection::GitLab(p) => p.as_str(),
                _ => anyhow::bail!("GitLab issue requires project path"),
            },
        };

        let endpoint = issues::Issue::builder()
            .project(project_path)
            .issue(u64::from(number))
            .build()
            .context("Failed to build GitLab issue query")?;

        let issue: GitLabIssue = match endpoint.query_async(client).await {
            Ok(issue) => issue,
            Err(e) => {
                anyhow::bail!(
                    "GitLab issue not found or inaccessible (project {project_path}): {e}"
                );
            }
        };

        if issue.state == IssueState::Closed {
            Ok(Some(ClosedReference {
                reference: reference.clone(), // Preserves file_path and line_number from original
                title: issue.title,
            }))
        } else {
            Ok(None)
        }
    }

    async fn check_github_issue(
        &self,
        default_project: &ProjectDetection,
        reference: &TodoReference,
        repo: Option<&str>,
        number: u32,
    ) -> Result<Option<ClosedReference>> {
        let Some(client) = self.github_client.as_ref() else {
            return Ok(None);
        };

        let repo_path = match repo {
            Some(r) => r,
            None => match default_project {
                ProjectDetection::GitHub(r) => r.as_str(),
                _ => anyhow::bail!("GitHub issue requires repository path"),
            },
        };

        let parts: Vec<&str> = repo_path.split('/').collect();
        if parts.len() != 2 {
            anyhow::bail!("Invalid GitHub repo format: {repo_path}");
        }
        let (owner, repo_name) = (parts[0], parts[1]);

        let issue = match client.issues(owner, repo_name).get(u64::from(number)).await {
            Ok(issue) => issue,
            Err(e) => {
                anyhow::bail!("GitHub issue not found or inaccessible: {e}");
            }
        };

        if issue.state == octocrab::models::IssueState::Closed {
            Ok(Some(ClosedReference {
                reference: reference.clone(),
                title: issue.title,
            }))
        } else {
            Ok(None)
        }
    }

    async fn check_gitlab_mr(
        &self,
        default_project: &ProjectDetection,
        reference: &TodoReference,
        project: Option<&str>,
        number: u32,
    ) -> Result<Option<ClosedReference>> {
        let Some(client) = self.gitlab_client.as_ref() else {
            return Ok(None);
        };

        let project_path = match project {
            Some(p) => p,
            None => match default_project {
                ProjectDetection::GitLab(p) => p.as_str(),
                _ => anyhow::bail!("GitLab MR requires project path"),
            },
        };

        let endpoint = merge_requests::MergeRequest::builder()
            .project(project_path)
            .merge_request(u64::from(number))
            .build()
            .context("Failed to build GitLab MR query")?;

        let mr: GitLabMergeRequest = match endpoint.query_async(client).await {
            Ok(mr) => mr,
            Err(_) => return Ok(None),
        };

        if mr.state != MergeRequestState::Opened {
            Ok(Some(ClosedReference {
                reference: reference.clone(),
                title: mr.title,
            }))
        } else {
            Ok(None)
        }
    }

    async fn check_github_pr(
        &self,
        reference: &TodoReference,
        repo: &str,
        number: u32,
    ) -> Result<Option<ClosedReference>> {
        let Some(client) = self.github_client.as_ref() else {
            return Ok(None);
        };

        let parts: Vec<&str> = repo.split('/').collect();
        if parts.len() != 2 {
            anyhow::bail!("Invalid GitHub repo format: {repo}");
        }
        let (owner, repo_name) = (parts[0], parts[1]);

        let Ok(pr) = client.pulls(owner, repo_name).get(u64::from(number)).await else {
            return Ok(None);
        };

        if pr.state != Some(octocrab::models::IssueState::Open) {
            Ok(Some(ClosedReference {
                reference: reference.clone(),
                title: pr.title.unwrap_or_else(|| "(no title)".to_string()),
            }))
        } else {
            Ok(None)
        }
    }

    async fn check_gitlab_epic(
        &self,
        default_project: &ProjectDetection,
        reference: &TodoReference,
        group: Option<&str>,
        number: u32,
    ) -> Result<Option<ClosedReference>> {
        let Some(client) = self.gitlab_client.as_ref() else {
            return Ok(None);
        };

        // Determine the group path - for epics, we need to extract the group from the project path
        let group_path = match group {
            Some(g) => g.to_string(),
            None => {
                // For local epic references, we need to extract the group from the default project
                match default_project {
                    ProjectDetection::GitLab(project_path) => {
                        // Extract group from project path (e.g., "rigetti/qcs/services/myproject" -> "rigetti/qcs/services")
                        // Epics belong to groups, not projects, so we need to find the parent group
                        // For now, we'll try the full path minus the last component
                        let Some((parent, _)) = project_path.rsplit_once('/') else {
                            anyhow::bail!(
                                "Cannot determine group from project path: {project_path}"
                            )
                        };
                        parent.to_string()
                    }
                    _ => anyhow::bail!("GitLab epic requires group path"),
                }
            }
        };

        // Use a custom endpoint to query the GitLab epics API
        // The endpoint is: GET /groups/:id/epics/:epic_iid
        let endpoint = format!(
            "groups/{}/epics/{}",
            urlencoding::encode(&group_path),
            number
        );

        // Build HTTP request manually
        let url = client
            .rest_endpoint(&endpoint)
            .context("Failed to build epic endpoint URL")?;

        let request = http::Request::builder()
            .method(http::Method::GET)
            .uri(url.as_str());

        let response = client
            .rest_async(request, vec![])
            .await
            .context("Failed to query GitLab epic")?;

        // Parse the response body
        let body = response.into_body();
        let epic: serde_json::Value =
            serde_json::from_slice(&body).context("Failed to parse GitLab epic response")?;

        // Check if the response contains an error message (404, 403, etc.)
        if let Some(message) = epic.get("message").and_then(|v| v.as_str()) {
            anyhow::bail!("GitLab API error: {message}");
        }

        // Parse the epic state
        let state = epic
            .get("state")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Epic response missing 'state' field"))?;

        let title = epic
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("(no title)")
            .to_string();

        // Epics can be in states: opened, closed
        if state == "closed" {
            Ok(Some(ClosedReference {
                reference: reference.clone(),
                title,
            }))
        } else {
            Ok(None)
        }
    }

    /// Check a group-level work item via GraphQL.
    ///
    /// GitLab has no REST endpoint for group work items,
    /// so this queries `namespace(fullPath:) { workItem(iid:) { title state } }`.
    async fn check_gitlab_work_item(
        &self,
        reference: &TodoReference,
        group: &str,
        number: u32,
    ) -> Result<Option<ClosedReference>> {
        let Some(client) = self.gitlab_client.as_ref() else {
            return Ok(None);
        };

        let url = client
            .instance_endpoint("api/graphql")
            .context("Failed to build GraphQL endpoint URL")?;
        let body = serde_json::to_vec(&Self::work_item_query(group, number))?;
        let request = http::Request::builder()
            .method(http::Method::POST)
            .uri(url.as_str())
            .header(http::header::CONTENT_TYPE, "application/json");

        let response = client
            .rest_async(request, body)
            .await
            .context("Failed to query GitLab work item")?;
        let status = response.status();
        let payload: serde_json::Value =
            serde_json::from_slice(response.body()).with_context(|| {
                format!("Failed to parse GitLab work item response (HTTP {status})")
            })?;

        let (state, title) = Self::parse_work_item_response(&payload, group, number)?;
        if state == "CLOSED" {
            Ok(Some(ClosedReference {
                reference: reference.clone(),
                title,
            }))
        } else {
            Ok(None)
        }
    }

    fn work_item_query(group: &str, number: u32) -> serde_json::Value {
        serde_json::json!({
            "query": "query($fullPath: ID!, $iid: String!) { namespace(fullPath: $fullPath) { workItem(iid: $iid) { title state } } }",
            "variables": { "fullPath": group, "iid": number.to_string() },
        })
    }

    /// Extract `(state, title)` from a GraphQL work item response.
    ///
    /// A missing namespace or work item, or any GraphQL error, is an error (not found).
    fn parse_work_item_response(
        payload: &serde_json::Value,
        group: &str,
        number: u32,
    ) -> Result<(String, String)> {
        if let Some(errors) = payload.get("errors").and_then(|e| e.as_array()) {
            if !errors.is_empty() {
                let messages: Vec<&str> = errors
                    .iter()
                    .filter_map(|e| e.get("message").and_then(|m| m.as_str()))
                    .collect();
                anyhow::bail!("GitLab GraphQL error: {}", messages.join("; "));
            }
        }
        if let Some(message) = payload.get("message").and_then(|m| m.as_str()) {
            anyhow::bail!("GitLab API error: {message}");
        }

        let work_item = payload
            .pointer("/data/namespace/workItem")
            .filter(|v| !v.is_null())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "GitLab work item not found or inaccessible (group {group}, #{number})"
                )
            })?;
        let state = work_item
            .get("state")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Work item response missing 'state' field"))?;
        let title = work_item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("(no title)");
        Ok((state.to_string(), title.to_string()))
    }

    fn gitlab_mr_selector(
        lookup: impl Fn(&str) -> Option<String>,
        head_branch: impl FnOnce() -> Option<String>,
    ) -> Option<GitLabMrSelector> {
        if let Some(iid) = lookup("CI_MERGE_REQUEST_IID").and_then(|value| value.parse().ok()) {
            return Some(GitLabMrSelector::Iid(iid));
        }
        if let Some(branch) = lookup("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME") {
            if !branch.is_empty() {
                return Some(GitLabMrSelector::SourceBranch(branch));
            }
        }
        head_branch().map(GitLabMrSelector::SourceBranch)
    }

    /// Name of the branch that `HEAD` refers to.
    ///
    /// Synchronous so that the non-`Send` `gix::Repository` is never held across an `.await`.
    fn current_branch_name() -> Option<String> {
        let repo = match gix::discover(".") {
            Ok(repo) => repo,
            Err(e) => {
                tracing::warn!(error=%e, "not in a valid git repository");
                return None;
            }
        };

        let head = match repo.head() {
            Ok(head) => head,
            Err(e) => {
                tracing::warn!(error=%e, "failed to get HEAD reference");
                return None;
            }
        };

        let branch = match head.referent_name() {
            Some(name) => name.shorten().to_string(),
            None => match Self::find_branch_pointing_at_head(&repo) {
                Ok(Some(branch)) => {
                    tracing::debug!(
                        "HEAD detached; selected branch pointing at HEAD: {}",
                        branch
                    );
                    branch
                }
                Ok(None) => {
                    tracing::warn!("HEAD is detached and no non-jj/keep branch points at HEAD");
                    return None;
                }
                Err(e) => {
                    tracing::warn!(error=%e, "failed to resolve branch name for detached HEAD");
                    return None;
                }
            },
        };

        Some(branch)
    }

    /// Gets the current MRs and the issues marked for closure when each is merged.
    ///
    /// The MR comes from `CI_MERGE_REQUEST_IID`, else every open MR whose source branch is
    /// `CI_MERGE_REQUEST_SOURCE_BRANCH_NAME` or, outside GitLab CI, the branch at `HEAD`.
    /// Warns if several MRs share the source branch.
    /// Fails if no MR can be determined or the lookup fails.
    pub async fn get_current_gitlab_mrs(
        &self,
        project: &str,
    ) -> Result<Vec<CurrentChangeRequestInfo>> {
        let client = self
            .gitlab_client
            .as_ref()
            .context("cannot determine the current merge request: no GitLab token is configured")?;

        let selector = Self::gitlab_mr_selector(Self::env_var, Self::current_branch_name).context(
            "cannot determine the current merge request: \
                 CI_MERGE_REQUEST_IID and CI_MERGE_REQUEST_SOURCE_BRANCH_NAME are unset \
                 and HEAD is not on a branch",
        )?;

        let mrs: Vec<GitLabMergeRequest> = match selector {
            GitLabMrSelector::Iid(iid) => {
                let mr_project = Self::env_var("CI_MERGE_REQUEST_PROJECT_PATH");
                let endpoint = merge_requests::MergeRequest::builder()
                    .project(mr_project.as_deref().unwrap_or(project))
                    .merge_request(u64::from(iid))
                    .build()
                    .context("Failed to build GitLab MR query")?;
                let mr: GitLabMergeRequest = endpoint
                    .query_async(client)
                    .await
                    .with_context(|| format!("failed to query GitLab merge request !{iid}"))?;
                vec![mr]
            }
            GitLabMrSelector::SourceBranch(branch) => {
                let endpoint = merge_requests::MergeRequests::builder()
                    .project(project)
                    .source_branch(&branch)
                    .state(merge_requests::MergeRequestState::Opened)
                    .build()
                    .context("Failed to build GitLab MR query")?;
                let mrs: Vec<GitLabMergeRequest> =
                    endpoint.query_async(client).await.with_context(|| {
                        format!("failed to query GitLab merge requests for branch `{branch}`")
                    })?;
                if mrs.is_empty() {
                    anyhow::bail!(
                        "cannot determine the current merge request: \
                         no open merge request has source branch `{branch}`"
                    );
                }
                if mrs.len() > 1 {
                    let iids: Vec<String> = mrs.iter().map(|mr| format!("!{}", mr.iid)).collect();
                    tracing::warn!(
                        "several open merge requests have source branch `{branch}`: {}; checking all of them",
                        iids.join(", ")
                    );
                }
                mrs
            }
        };

        // Parse "Closes #123" or "Fixes #456" patterns
        let issue_regex =
            regex::Regex::new(r"(?i)(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s+#(\d+)").unwrap();
        Ok(mrs
            .iter()
            .map(|mr| CurrentChangeRequestInfo {
                iid: mr.iid,
                closing_issues: issue_regex
                    .captures_iter(mr.description.as_deref().unwrap_or(""))
                    .filter_map(|caps| caps.get(1))
                    .filter_map(|m| m.as_str().parse::<u32>().ok())
                    .collect(),
            })
            .collect())
    }

    /// Numbers of the open pull requests in `repo` whose head branch is in `repo` itself.
    fn parse_github_open_pr_numbers_for_branch(
        response: &serde_json::Value,
        repo: &str,
    ) -> Vec<u32> {
        let Some(nodes) = response
            .pointer("/data/repository/pullRequests/nodes")
            .and_then(serde_json::Value::as_array)
        else {
            return Vec::new();
        };
        nodes
            .iter()
            .filter(|node| {
                node.pointer("/headRepository/nameWithOwner")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|name| name.eq_ignore_ascii_case(repo))
            })
            .filter_map(|node| node.get("number")?.as_u64()?.try_into().ok())
            .collect()
    }

    fn require_github_prs_for_branch(
        numbers: Vec<u32>,
        repo: &str,
        branch: &str,
    ) -> Result<Vec<u32>> {
        if numbers.is_empty() {
            anyhow::bail!(
                "cannot determine the current pull request: \
                 no open pull request in {repo} has head branch `{branch}`"
            );
        }
        Ok(numbers)
    }

    /// Gets the current PRs and the issues marked for closure when each is merged.
    ///
    /// The PR comes from `GITHUB_REF` or the `GITHUB_EVENT_PATH` payload, else every open PR
    /// in `repo` whose head branch is the branch at `HEAD`.
    /// Warns if several PRs share the head branch.
    /// Fails if no PR can be determined or the lookup fails.
    pub async fn get_current_github_prs(
        &self,
        repo: &str,
    ) -> Result<Vec<CurrentChangeRequestInfo>> {
        let numbers = if let Some(number) = Self::current_github_pr_number() {
            vec![number]
        } else {
            let branch = Self::current_branch_name().context(
                "cannot determine the current pull request: \
                 GITHUB_REF is not `refs/pull/<number>/...`, \
                 GITHUB_EVENT_PATH is unset or has no readable `pull_request.number`, \
                 and HEAD is not on a branch",
            )?;
            let numbers = self
                .find_github_pr_numbers_for_branch(repo, &branch)
                .await?;
            if numbers.len() > 1 {
                let list: Vec<String> = numbers.iter().map(|n| format!("#{n}")).collect();
                tracing::warn!(
                    "several open pull requests have head branch `{branch}`: {}; checking all of them",
                    list.join(", ")
                );
            }
            numbers
        };

        let mut prs = Vec::with_capacity(numbers.len());
        for number in numbers {
            prs.push(self.get_github_pr(repo, number).await?);
        }
        Ok(prs)
    }

    /// Numbers of the open pull requests in `repo` whose head branch is `branch`, also in `repo`.
    ///
    /// Fails if there are none.
    pub async fn find_github_pr_numbers_for_branch(
        &self,
        repo: &str,
        branch: &str,
    ) -> Result<Vec<u32>> {
        let client = self
            .github_client
            .as_ref()
            .context("cannot determine the current pull request: no GitHub token is configured")?;
        let (owner, name) = repo
            .split_once('/')
            .with_context(|| format!("invalid GitHub repository `{repo}`"))?;

        let query = serde_json::json!({
            "query": GITHUB_OPEN_PRS_FOR_BRANCH_QUERY,
            "variables": { "owner": owner, "name": name, "branch": branch },
        });
        let response: serde_json::Value = client
            .graphql(&query)
            .await
            .context("GitHub GraphQL request failed")?;
        if let Some(errors) = response.get("errors") {
            anyhow::bail!(
                "GitHub GraphQL query for open pull requests with head branch `{branch}` failed: {errors}"
            );
        }

        Self::require_github_prs_for_branch(
            Self::parse_github_open_pr_numbers_for_branch(&response, repo),
            repo,
            branch,
        )
    }

    /// Number of the pull request that triggered the current GitHub Actions run, if any.
    #[must_use]
    pub fn current_github_pr_number() -> Option<u32> {
        if let Some(github_ref) = Self::env_var("GITHUB_REF") {
            if let Some(number) = Self::parse_github_pr_ref(&github_ref) {
                return Some(number);
            }
        }

        let event_path = Self::env_var("GITHUB_EVENT_PATH")?;
        let event = std::fs::read_to_string(event_path).ok()?;
        Self::parse_github_event_payload(&event)
    }

    fn parse_github_pr_ref(github_ref: &str) -> Option<u32> {
        github_ref
            .strip_prefix("refs/pull/")?
            .split('/')
            .next()?
            .parse()
            .ok()
    }

    fn parse_github_event_payload(event: &str) -> Option<u32> {
        let payload: serde_json::Value = serde_json::from_str(event).ok()?;
        payload
            .pointer("/pull_request/number")?
            .as_u64()?
            .try_into()
            .ok()
    }

    /// Issues in `repo` that pull request `number` will close, per GitHub's `closingIssuesReferences`.
    pub async fn get_github_pr(&self, repo: &str, number: u32) -> Result<CurrentChangeRequestInfo> {
        let client = self
            .github_client
            .as_ref()
            .context("cannot determine the current pull request: no GitHub token is configured")?;
        let (owner, name) = repo
            .split_once('/')
            .with_context(|| format!("invalid GitHub repository `{repo}`"))?;

        let query = serde_json::json!({
            "query": GITHUB_CLOSING_ISSUES_QUERY,
            "variables": { "owner": owner, "name": name, "number": number },
        });
        let response: serde_json::Value = client
            .graphql(&query)
            .await
            .context("GitHub GraphQL request failed")?;

        if let Some(errors) = response.get("errors") {
            anyhow::bail!("GitHub GraphQL query for pull request {repo}#{number} failed: {errors}");
        }
        Self::parse_github_closing_issues(&response, repo, number).with_context(|| {
            format!("pull request {repo}#{number} not found, or the response was malformed")
        })
    }

    fn parse_github_closing_issues(
        response: &serde_json::Value,
        repo: &str,
        number: u32,
    ) -> Option<CurrentChangeRequestInfo> {
        let pr = response.pointer("/data/repository/pullRequest")?;
        let nodes = pr.pointer("/closingIssuesReferences/nodes")?.as_array()?;
        let closing_issues = nodes
            .iter()
            .filter(|node| {
                node.pointer("/repository/nameWithOwner")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|name| name.eq_ignore_ascii_case(repo))
            })
            .filter_map(|node| node.get("number")?.as_u64()?.try_into().ok())
            .collect();
        Some(CurrentChangeRequestInfo {
            iid: number,
            closing_issues,
        })
    }

    /// Helper function for the common case when using `jj`:
    /// `git` is in headless mode, but the `HEAD` reference points to the branch we care about.
    fn find_branch_pointing_at_head(repo: &gix::Repository) -> Result<Option<String>> {
        let head_id = repo.head_id().context("failed to resolve HEAD id")?;
        let references = repo
            .references()
            .context("failed to initialize reference iteration")?;
        let mut branches = references
            .local_branches()
            .context("failed to iterate local branches")?;

        for reference in &mut branches {
            let reference =
                reference.map_err(|e| anyhow::anyhow!("failed to read branch reference: {e}"))?;
            let Some(reference_id) = reference.try_id() else {
                continue;
            };

            if reference_id != head_id {
                continue;
            }

            let branch_name = reference.name().shorten().to_string();
            if branch_name.starts_with("jj/keep") {
                continue;
            }

            return Ok(Some(branch_name));
        }

        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Run `f` with exactly the given environment variables set.
    #[expect(clippy::result_large_err)] // `figment::Error` is dictated by `Jail`'s API.
    fn with_env<R>(vars: &[(&str, &str)], f: impl FnOnce() -> R) -> R {
        let mut out = None;
        figment::Jail::expect_with(|jail| {
            jail.clear_env();
            for (k, v) in vars {
                jail.set_env(k, v);
            }
            out = Some(f());
            Ok(())
        });
        out.unwrap()
    }

    fn auth(vars: &[(&str, &str)]) -> Option<GitlabAuth> {
        with_env(vars, GitlabAuth::from_env).unwrap()
    }

    fn kind(vars: &[(&str, &str)]) -> GitlabAuthKind {
        auth(vars).expect("a GitLab token").kind
    }

    fn token(vars: &[(&str, &str)]) -> Option<String> {
        auth(vars).map(|auth| auth.token.expose_secret().to_owned())
    }

    #[test]
    fn auth_debug_output_hides_token() {
        let auth = auth(&[("GITLAB_TOKEN", "glpat-very-secret")]).expect("a GitLab token");
        let debug = format!("{auth:?}");
        assert!(!debug.contains("glpat-very-secret"), "{debug}");
    }

    #[test]
    fn kind_parses_known_names_case_insensitively() {
        for (name, kind) in [
            ("pat", GitlabAuthKind::Pat),
            ("PAT", GitlabAuthKind::Pat),
            ("oauth", GitlabAuthKind::OAuth2),
            ("oauth2", GitlabAuthKind::OAuth2),
            ("Bearer", GitlabAuthKind::OAuth2),
            ("job", GitlabAuthKind::Job),
        ] {
            assert_eq!(name.parse::<GitlabAuthKind>().unwrap(), kind, "{name}");
        }
    }

    #[test]
    fn kind_rejects_unknown_names() {
        assert!("jbo".parse::<GitlabAuthKind>().is_err());
    }

    #[test]
    fn env_token_type_job_selects_job() {
        let vars = [("GITLAB_TOKEN", "t"), ("GITLAB_TOKEN_TYPE", "job")];
        assert_eq!(kind(&vars), GitlabAuthKind::Job);
    }

    #[test]
    fn env_token_type_is_case_insensitive_and_has_gl_alias() {
        let vars = [("GL_TOKEN", "t"), ("GL_TOKEN_TYPE", "JOB")];
        assert_eq!(kind(&vars), GitlabAuthKind::Job);
    }

    #[test]
    fn env_missing_or_blank_type_means_pat() {
        assert_eq!(kind(&[("GITLAB_TOKEN", "t")]), GitlabAuthKind::Pat);
        let vars = [("GITLAB_TOKEN", "t"), ("GITLAB_TOKEN_TYPE", " ")];
        assert_eq!(kind(&vars), GitlabAuthKind::Pat);
    }

    #[test]
    fn env_oauth_aliases_select_oauth2() {
        for ty in ["oauth", "oauth2", "bearer"] {
            let vars = [("GITLAB_TOKEN", "t"), ("GITLAB_TOKEN_TYPE", ty)];
            assert_eq!(kind(&vars), GitlabAuthKind::OAuth2, "{ty}");
        }
    }

    #[test]
    fn env_unknown_token_type_is_an_error() {
        let vars = [("GITLAB_TOKEN", "t"), ("GITLAB_TOKEN_TYPE", "jbo")];
        assert!(with_env(&vars, GitlabAuth::from_env).is_err());
    }

    #[test]
    fn env_explicit_non_job_type_with_only_ci_job_token_is_an_error() {
        for ty in ["pat", "oauth2"] {
            let vars = [("GITLAB_TOKEN_TYPE", ty), ("CI_JOB_TOKEN", "j")];
            let err = with_env(&vars, GitlabAuth::from_env)
                .expect_err(ty)
                .to_string();
            assert!(err.contains("CI_JOB_TOKEN"), "{ty}: {err}");
            assert!(err.contains("GITLAB_TOKEN"), "{ty}: {err}");
        }
    }

    #[test]
    fn env_explicit_non_job_type_with_explicit_token_ignores_ci_job_token() {
        let vars = [
            ("GITLAB_TOKEN", "t"),
            ("GITLAB_TOKEN_TYPE", "pat"),
            ("CI_JOB_TOKEN", "j"),
        ];
        assert_eq!(kind(&vars), GitlabAuthKind::Pat);
    }

    #[test]
    fn env_ci_job_token_alone_selects_job() {
        assert_eq!(kind(&[("CI_JOB_TOKEN", "j")]), GitlabAuthKind::Job);
    }

    #[test]
    fn env_explicit_token_keeps_pat_even_with_ci_job_token() {
        let vars = [("GITLAB_TOKEN", "t"), ("CI_JOB_TOKEN", "j")];
        assert_eq!(kind(&vars), GitlabAuthKind::Pat);
    }

    #[test]
    fn env_blank_token_with_ci_job_token_selects_job() {
        let vars = [("GITLAB_TOKEN", "  "), ("CI_JOB_TOKEN", "j")];
        assert_eq!(kind(&vars), GitlabAuthKind::Job);
    }

    #[test]
    fn env_token_prefers_explicit_over_ci_job_token() {
        let vars = [("GITLAB_TOKEN", "t"), ("CI_JOB_TOKEN", "j")];
        assert_eq!(token(&vars).as_deref(), Some("t"));
        let vars = [("GL_TOKEN", "g"), ("CI_JOB_TOKEN", "j")];
        assert_eq!(token(&vars).as_deref(), Some("g"));
    }

    #[test]
    fn env_token_falls_back_to_ci_job_token() {
        assert_eq!(token(&[("CI_JOB_TOKEN", "j")]).as_deref(), Some("j"));
        let vars = [("GITLAB_TOKEN", "  "), ("CI_JOB_TOKEN", "j")];
        assert_eq!(token(&vars).as_deref(), Some("j"));
    }

    #[test]
    fn env_token_absent_without_any_token_var() {
        assert_eq!(token(&[]), None);
        assert_eq!(token(&[("GITLAB_TOKEN_TYPE", "job")]), None);
    }

    fn selector(vars: &[(&str, &str)], head_branch: Option<&str>) -> Option<GitLabMrSelector> {
        StatusChecker::gitlab_mr_selector(
            |name| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_string())
            },
            || head_branch.map(str::to_string),
        )
    }

    #[test]
    fn gitlab_ci_merge_request_iid_takes_priority() {
        assert_eq!(
            selector(
                &[
                    ("CI_MERGE_REQUEST_IID", "42"),
                    ("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", "feature"),
                ],
                Some("local"),
            ),
            Some(GitLabMrSelector::Iid(42))
        );
    }

    #[test]
    fn gitlab_ci_source_branch_takes_priority_over_head() {
        assert_eq!(
            selector(
                &[("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", "feature")],
                Some("local"),
            ),
            Some(GitLabMrSelector::SourceBranch("feature".to_string()))
        );
    }

    #[test]
    fn gitlab_selector_falls_back_to_head_branch() {
        assert_eq!(
            selector(&[], Some("local")),
            Some(GitLabMrSelector::SourceBranch("local".to_string()))
        );
    }

    #[test]
    fn gitlab_selector_ignores_unusable_iid() {
        assert_eq!(
            selector(&[("CI_MERGE_REQUEST_IID", "not-a-number")], Some("local")),
            Some(GitLabMrSelector::SourceBranch("local".to_string()))
        );
    }

    #[test]
    fn gitlab_selector_falls_through_unusable_iids_to_source_branch() {
        for iid in ["not-a-number", "-1", "4294967296", ""] {
            assert_eq!(
                selector(
                    &[
                        ("CI_MERGE_REQUEST_IID", iid),
                        ("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", "feature"),
                    ],
                    Some("local"),
                ),
                Some(GitLabMrSelector::SourceBranch("feature".to_string())),
                "iid {iid:?}"
            );
        }
    }

    #[test]
    fn gitlab_selector_does_not_read_head_when_ci_variables_suffice() {
        let selector = StatusChecker::gitlab_mr_selector(
            |name| (name == "CI_MERGE_REQUEST_IID").then(|| "7".to_string()),
            || panic!("HEAD must not be consulted"),
        );
        assert_eq!(selector, Some(GitLabMrSelector::Iid(7)));
    }

    #[test]
    fn gitlab_selector_is_none_without_any_source() {
        assert_eq!(selector(&[], None), None);
    }

    fn open_prs_response(nodes: &serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "data": { "repository": { "pullRequests": { "nodes": nodes } } } })
    }

    #[test]
    fn open_prs_for_branch_keeps_only_prs_headed_in_the_same_repo() {
        let response = open_prs_response(&serde_json::json!([
            { "number": 3, "headRepository": { "nameWithOwner": "Owner/Repo" } },
            { "number": 4, "headRepository": { "nameWithOwner": "someone/repo" } },
            { "number": 5, "headRepository": null },
            { "number": 6, "headRepository": { "nameWithOwner": "owner/repo" } },
        ]));
        assert_eq!(
            StatusChecker::parse_github_open_pr_numbers_for_branch(&response, "owner/repo"),
            vec![3, 6]
        );
    }

    #[test]
    fn open_prs_for_branch_is_empty_without_nodes_or_data() {
        assert!(StatusChecker::parse_github_open_pr_numbers_for_branch(
            &open_prs_response(&serde_json::json!([])),
            "owner/repo"
        )
        .is_empty());
        assert!(StatusChecker::parse_github_open_pr_numbers_for_branch(
            &serde_json::json!({ "data": null }),
            "owner/repo"
        )
        .is_empty());
    }

    #[test]
    fn prs_for_branch_keeps_every_candidate_but_requires_at_least_one() {
        assert_eq!(
            StatusChecker::require_github_prs_for_branch(vec![7], "owner/repo", "feature").unwrap(),
            vec![7]
        );
        assert_eq!(
            StatusChecker::require_github_prs_for_branch(vec![7, 9], "owner/repo", "feature")
                .unwrap(),
            vec![7, 9]
        );

        let none = StatusChecker::require_github_prs_for_branch(vec![], "owner/repo", "feature")
            .unwrap_err()
            .to_string();
        assert!(
            none.contains("no open pull request") && none.contains("feature"),
            "{none}"
        );
    }

    #[test]
    fn parses_pr_number_from_github_ref() {
        assert_eq!(
            StatusChecker::parse_github_pr_ref("refs/pull/12/merge"),
            Some(12)
        );
        assert_eq!(StatusChecker::parse_github_pr_ref("refs/heads/main"), None);
    }

    #[test]
    fn parses_pr_number_from_github_event_payload() {
        assert_eq!(
            StatusChecker::parse_github_event_payload(r#"{"pull_request":{"number":72}}"#),
            Some(72)
        );
        assert_eq!(
            StatusChecker::parse_github_event_payload(r#"{"number":72}"#),
            None
        );
    }

    #[tokio::test]
    async fn forge_relative_reference_without_detected_forge_is_reported() {
        let checker = StatusChecker {
            github_client: None,
            gitlab_client: None,
            github_token_present: false,
            gitlab_token_present: false,
        };
        let reference = TodoReference::new(
            TodoReferenceKind::ForgeRelativeReference {
                project: Some("owner/repo".into()),
                number: 7,
            },
            "// TODO owner/repo#7: test",
            "test.rs",
            1,
            "owner/repo#7",
            None,
        );
        let result = checker
            .check_references(&ProjectDetection::None, &[reference])
            .await
            .unwrap();
        assert_eq!(result.not_found.len(), 1);
        assert!(result.not_found[0]
            .error
            .contains("without a detected forge"));
    }

    #[test]
    fn parses_closing_issues_in_the_same_repo_only() {
        let response = json!({"data": {"repository": {"pullRequest": {
            "closingIssuesReferences": {"nodes": [
                {"number": 1, "repository": {"nameWithOwner": "Rigetti/Todo-Curator"}},
                {"number": 7, "repository": {"nameWithOwner": "rigetti/other"}},
            ]}
        }}}});
        assert_eq!(
            StatusChecker::parse_github_closing_issues(&response, "rigetti/todo-curator", 72),
            Some(CurrentChangeRequestInfo {
                iid: 72,
                closing_issues: vec![1]
            })
        );
    }

    #[test]
    fn work_item_query_targets_group_and_iid() {
        let q = StatusChecker::work_item_query("rigetti/qcs", 146);
        assert_eq!(q["variables"]["fullPath"], "rigetti/qcs");
        assert_eq!(q["variables"]["iid"], "146");
    }

    #[test]
    fn parses_open_and_closed_work_items() {
        let open = json!({"data": {"namespace": {"workItem": {"title": "t", "state": "OPEN"}}}});
        assert_eq!(
            StatusChecker::parse_work_item_response(&open, "g", 1).unwrap(),
            ("OPEN".to_string(), "t".to_string())
        );
        let closed =
            json!({"data": {"namespace": {"workItem": {"title": "t", "state": "CLOSED"}}}});
        assert_eq!(
            StatusChecker::parse_work_item_response(&closed, "g", 1)
                .unwrap()
                .0,
            "CLOSED"
        );
    }

    #[test]
    fn missing_namespace_or_work_item_or_errors_are_not_found() {
        for payload in [
            json!({"data": {"namespace": null}}),
            json!({"data": {"namespace": {"workItem": null}}}),
            json!({"data": null, "errors": [{"message": "boom"}]}),
            json!({"message": "401 Unauthorized"}),
            json!({}),
        ] {
            assert!(
                StatusChecker::parse_work_item_response(&payload, "g", 1).is_err(),
                "{payload}"
            );
        }
    }
}
