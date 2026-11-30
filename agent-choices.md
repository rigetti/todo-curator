# Agent choices

- Self-references are reported as a `SelfReference` variant of `MergeRequestItem` (renamed from `MrIssue`).
  Closing issues are the `ClosingIssue` variant.
  The JSON key `issues_closing` became `items`, and each item has a `kind` tag.
- GitLab: the current MR is found via the source branch, as before.
  Its `iid` now comes back alongside the closing issues.
  A `!N` reference matches when `N` is the `iid` and the project is unset or equals the current project.
- GitHub support is deferred: `check-mr-todos` still reports "not yet implemented" for GitHub.
