# Agent choices

- Self-references are reported as a `SelfReference` variant of `MergeRequestItem` (renamed from `MrIssue`).
  Closing issues are the `ClosingIssue` variant.
  The JSON key `issues_closing` became `items`, and each item has a `kind` tag.
- GitLab: the current MR is found via the source branch, as before.
  Its `iid` now comes back alongside the closing issues.
  A `!N` reference matches when `N` is the `iid` and the project is unset or equals the current project.
- GitHub: the current PR number comes from `GITHUB_REF` (`refs/pull/N/merge`).
  There is no branch-lookup fallback.
  `GitHubPr` and `GitHubIssueOrPr` references match on number, with repo unset or equal to the current repo.
  A bare `#N` is treated as the PR, since it cannot be distinguished from an issue.
- GitHub has no "closes #N" parsing; only self-references are checked there.
- No adversarial subagent review was run before opening this draft.
