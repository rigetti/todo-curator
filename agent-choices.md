# Agent choices for #73

## Decisions from the user

- The standalone `check-change-request-closes` command always fails (exit 1) when it cannot determine the current merge or pull request.
  This includes local runs and non-MR pipelines.
- Lookup errors propagate instead of being swallowed.
- GitLab resolution prefers `CI_MERGE_REQUEST_IID`, then `CI_MERGE_REQUEST_SOURCE_BRANCH_NAME`, then the branch at `HEAD`.
- This change was developed in the main workspace, as a one-off exception to the usual `~/workspace/alt` workflow.

## Assumptions made

- `check-all` keeps its change request step best-effort.
  An unresolved request logs a warning and the step is skipped; it does not fail the run.
  Otherwise `check-all` would fail on every push pipeline.
- On the `CI_MERGE_REQUEST_IID` path the merge request state is not checked.
  The old `opened` filter existed to disambiguate branch lookups.
- `CI_MERGE_REQUEST_PROJECT_PATH` (the target project) is preferred over `CI_PROJECT_PATH` for the IID lookup, so fork pipelines query the right project.
- An unparseable or empty `CI_MERGE_REQUEST_IID`, or an empty source branch variable, is treated as unset.
- A GraphQL `errors` array from GitHub is reported as such.
  Any other malformed or empty response reports the pull request as not found.
- `get_current_mr` and `get_github_pr` now return `Result<CurrentMrInfo>` instead of `Result<Option<_>>`, since "no request" is now an error.
- This branch is stacked on two refactor commits: the move into `change_request_todos` and the rename to `check-change-request-closes`.
  The new tests use the new command name.

## Not done

- No offline integration test for the GitLab failure paths: the GitLab client initialization contacts the network with any token, and with no token the auth check fails first.
  The GitLab selection logic is covered by unit tests on `gitlab_mr_selector`.
- Several open merge requests with the same source branch: the first is still used, as before.
