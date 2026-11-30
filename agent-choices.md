# Agent choices

- Self-references are reported as a `SelfReference` variant of `MergeRequestItem` (renamed from `MrIssue`).
  Closing issues are the `ClosingIssue` variant.
  The JSON key `issues_closing` became `items`, and each item has a `kind` tag.
- GitLab: the current MR is found via the source branch, as before.
  Its `iid` now comes back alongside the closing issues.
  A `!N` reference matches when `N` is the `iid` and the project is unset or equals the current project.
- GitHub: the current PR number comes from `GITHUB_REF` (`refs/pull/N/merge`).
  There is no branch-lookup fallback; without that ref, nothing is checked.
- GitHub closing issues come from the GraphQL field `closingIssuesReferences`.
  Only issues in the same repository are considered.
- On GitHub, `GitHubPr` and `GitHubIssueOrPr` references match the PR on number, with repo unset or equal to the current repo.
  A bare `#N` is treated as the PR, since it cannot be distinguished from an issue.
- Permanently open draft PR #72 (branch `test-fixture-closes-issue-1`, "Closes #1") backs the GitHub integration test.
