# TODO Curator

A Rust tool to check TODO comments against issue and change request (pull or merge request) status across GitHub and GitLab repositories.

## Authentication

To check for stale references, you need API tokens for GitHub and GitLab.

If you have `glab` and `gh` installed and authenticated,
you can use `scripts/autoauth-todo-curator.sh` to run `todo-curator` (if it's on the `PATH`),
which will automatically use `glab` and `gh` for authentication.

GitLab auth scheme is selected by `GITLAB_TOKEN_TYPE` (or `GL_TOKEN_TYPE`):

- `pat` (default): personal access token, sent as `PRIVATE-TOKEN`.
- `oauth2` (aliases `oauth`, `bearer`): OAuth2 token, sent as `Authorization: Bearer`.
- `job`: GitLab CI job token, sent as `JOB-TOKEN`.

Unknown values are an error.
Inside GitLab CI, set `GITLAB_TOKEN=$CI_JOB_TOKEN` and `GITLAB_TOKEN_TYPE=job`.
If neither `GITLAB_TOKEN` nor `GL_TOKEN` is set and `GITLAB_TOKEN_TYPE` is unset,
`CI_JOB_TOKEN` is used automatically in `job` mode.
A job token can only read what the CI job token allowlist permits.

For local development, you can source `auth-setup.sh` before running the API integration tests.
The tests for each forge are not run unless corresponding feature flag,
`test-integration-github` or `test-integration-gitlab`, is enabled.

## Supported TODO Formats

In each pattern, `#ref` must be a valid reference (see supported formats below).

- single reference: `TODO(#ref)`
  - a space after `TODO` is permitted.
- alternate: `TODO #ref:`
- multiple references: `TODO(#ref, #ref, #ref)`
  - multiple references are not supported without parentheses.

## Supported reference formats

### GitHub and GitLab

These are shortened formats that have the same format for multiple forges.
These forms use the detected forge.
Use `github.com/owner/repo#123` or `gitlab.com/groupname/project#123` to specify a forge explicitly.
Without a detected forge, such references are ambiguous and cannot be resolved.

- issue (or GitHub pull request) in the current repository: `#123`
- issue (or GitHub pull request) in another repository: `owner/repo#123`

### GitLab only

- work-item in a nested project: `groupname/subgroup/repo#123`
- merge request for the current repo: `!123`
- merge request in another repo: `groupname/subgroup/repo!123`
- epic under the current project's supgroup: `&123`
  - this uses the "most specific" path, i.e. for `groupname/sub1/sub2/project`,
    the short-form epic reference only checks for epics in `groupname/sub1/sub2`.
- full path to an epic: `groupname/subgroup&123`
- path segments may contain `.` and `-`, but must start and end with an alphanumeric character or `_`.
- group-level work-item: `groupname#123`
  - only a single-segment group is supported in this short form,
    since `groupname/subgroup#123` denotes a project item on the detected forge.
  - the full URL form `gitlab.com/groups/groupname/subgroup/-/work_items/123` supports nested groups.
  - checked via the GitLab GraphQL API.

### Explicit host formats

- Full URL: `https://gitlab.com/groupname/subgroup/repo/-/issues/123`
  - Schema is optional (the reference can start with `gitlab.com` or `github.com`).
  - This works for GitLab work-items (project and group level), merge-requests, and epics, and for GitHub issues and pull-requests.
- Shortened URL: `github.com/owner/repo#7`
- Host-prefixed GitLab short forms (the bare form is suggested when unambiguous):
  `gitlab.com/groupname/repo#123`, `gitlab.com/groupname/repo!123`, `gitlab.com/groupname/subgroup&123`.
  - At least two path segments are required.

## URL-shortening warnings

The "short" versions of references are generally preferred.

When `todo-curator` encounters full URLs,
it prints `TODO references that can be shortened` with a suggested shorter form.

## Shell completions

`todo-curator --usage-spec` prints a [usage](https://usage.jdx.dev) spec.
With the `usage` CLI installed, generate completions from it, e.g. for zsh:

```sh
usage generate completion zsh todo-curator --usage-cmd "todo-curator --usage-spec" --install
```

Supported shells include bash, zsh, fish, PowerShell, and nushell.

## Logging

Logs go to stderr.
The default level is `INFO` if the `CI` environment variable is set to a non-empty value, and `WARN` otherwise.
Set `RUST_LOG` (e.g. `RUST_LOG=debug`) to override the default.

## Integration with CI/CD

### GitHub Actions

This repository ships an action that installs `todo-curator` from its GitHub
releases with [ubi](https://github.com/houseabsolute/ubi) and runs a check:

```yaml
- uses: rigetti/todo-curator@v0.1.12
  with:
    github-token: ${{ secrets.GITHUB_TOKEN }}
    gitlab-token: ${{ secrets.MY_GITLAB_TOKEN }}  # only for GitLab references
    command: check-all        # or check-closed / check-invalid /
                              # check-closed-by-current / validate-auth
    args: --format json       # optional
    path: .                   # optional
    exclude-file-regex: ""    # optional; a single regex, not a list
```

`check-closed-by-current` must run in a change request (pull or merge
request) context and with a token for the forge; it fails if it cannot
determine the current change request.
On GitLab it uses `CI_MERGE_REQUEST_IID`, then
`CI_MERGE_REQUEST_SOURCE_BRANCH_NAME`, then the branch at `HEAD`.
`check-all` runs the same check but only warns, and continues, when the
current change request cannot be determined.

The `version` to install defaults to the ref the action was called with, so
`@v0.1.12` above installs v0.1.12 and there is only one version to pin.

`secrets.GITHUB_TOKEN` covers both the download and same-repository references.
References to other repositories, or to GitLab, need a token with access to
them. `check-invalid` needs no credentials at all. A token is also what keeps
the install off GitHub's unauthenticated API rate limit, which can be as low as
60 requests per hour per IP.

Like `ripgrep`, scanning commands (`check-*` and `search-ref`) skip hidden files and directories
(except for a top-level `.gitlab-ci.yml`).
Pass `-.`/`--hidden`, or set `TODO_CURATOR_HIDDEN=true`, to search them too,
e.g. to include `.github/workflows/`.
The `.git` and `.jj` directories are skipped even then,
unless one is passed as `--path`.
In the action, the flag can be passed via `args`.

Scanning commands also exclude files matching
`\.lock$|^(relint.*\.ya?ml|mermaid.*\.js)$|(^|/)CHANGELOG\.md$` by default.
Patterns match paths relative to the scanned directory. Repeat
`--exclude-file-regex` to add multiple independently matched regexes, for
example `--exclude-file-regex 'tests/' --exclude-file-regex 'docs/'`.
Alternatively, `TODO_CURATOR_EXCLUDE_FILE_REGEX` supplies a single regex when
the option is not passed; command-line values take precedence. The action's
`exclude-file-regex` input supplies one regex, and additional options can be
passed via `args`.

To disable the default exclusions, use `--exclude-file-defaults false` or set
`TODO_CURATOR_EXCLUDE_FILE_DEFAULTS=false`. A custom regex still applies when
defaults are disabled. In the action, the flag can be passed via `args`.

## Releasing

Releases go through a release PR, with [release-plz](https://release-plz.dev)
configured in `release-plz.toml`.
Merging the release PR creates a GitHub release; nothing else does.

1. Run the `Prepare release` workflow on `main`.
   It opens or updates a release PR (version bump and changelog) from the
   Conventional Commits since the last release, with release-plz's defaults:
   any commit that changes a packaged file counts, whatever its type.
   For example, a history of only `chore(deps)` lockfile bumps still opens a
   patch-bump PR, and no new commits opens none.
   In 0.x, a breaking change bumps the minor version, anything else the patch.
2. Approve the release PR's workflow runs.
   Because release-plz opens and updates the PR with `GITHUB_TOKEN`,
   its `pull_request` runs wait in `action_required`
   until a maintainer approves them in the Actions tab
   ("Approve and run" on the PR or the run).
   Each push by release-plz needs a new approval.
   If no runs appear, close and reopen the PR instead; `ci.yml` runs on `reopened`.
   The required-checks ruleset is strict, so after any later push to `main`,
   either click "Update branch" on the PR, or dispatch `Prepare release` again
   and approve the new runs.
   Then review and merge.
3. Merging starts the `Release` workflow (any merge method).
   It tags the merge commit, creates a draft release, builds the binaries,
   attaches them, and only then publishes the release.
   It runs for merged PRs labeled `release`, which release-plz adds.
   If the build or publish fails, use "Re-run failed jobs" on that run.
   If a release PR was merged without its `release` label, dispatch `Release`
   on `main`: it releases the version in `Cargo.toml` if it has no tag yet.

For a build of unmerged work, run `Prepare prerelease` on a branch.
It pushes a tag only; nothing lands on the branch.
