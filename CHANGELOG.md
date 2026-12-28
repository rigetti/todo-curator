# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.26](https://github.com/rigetti/todo-curator/compare/v0.1.25...v0.1.26) - 2026-12-28

### Added

- add -./--hidden to search hidden files ([#107](https://github.com/rigetti/todo-curator/pull/107))

### Fixed

- silently skip binary files during search ([#97](https://github.com/rigetti/todo-curator/pull/97))

### Other

- *(deps)* bump taiki-e/install-action from 2.91.3 to 2.91.7 ([#105](https://github.com/rigetti/todo-curator/pull/105))
- *(deps)* bump taiki-e/install-action from 2.90.19 to 2.91.3 ([#102](https://github.com/rigetti/todo-curator/pull/102))
- *(deps)* bump the rigetti group with 2 updates ([#101](https://github.com/rigetti/todo-curator/pull/101))
- *(deps)* bump taiki-e/install-action from 2.90.12 to 2.90.19 ([#100](https://github.com/rigetti/todo-curator/pull/100))
- *(deps)* bump release-plz/action from 0.5.148 to 0.5.149 ([#99](https://github.com/rigetti/todo-curator/pull/99))
- *(deps)* bump the rigetti group with 2 updates ([#98](https://github.com/rigetti/todo-curator/pull/98))
- remove vestigial bit of autoauth script ([#95](https://github.com/rigetti/todo-curator/pull/95))

## [0.1.25](https://github.com/rigetti/todo-curator/compare/v0.1.24...v0.1.25) - 2026-12-06

### Added

- add default file exclusions and make custom regex additive ([#91](https://github.com/rigetti/todo-curator/pull/91))
- check issues closed by the current GitHub PR ([#82](https://github.com/rigetti/todo-curator/pull/82))

### Fixed

- fail when the current merge or pull request cannot be determined; handle multiple change-requests closing different issues ([#86](https://github.com/rigetti/todo-curator/pull/86))

## [0.1.24](https://github.com/rigetti/todo-curator/compare/v0.1.23...v0.1.24) - 2026-12-05

### Added

- accept host-prefixed 'gitlab.com/<path>#N' shorthand ([#80](https://github.com/rigetti/todo-curator/pull/80))

### Fixed

- write logs to stderr and honor RUST_LOG ([#44](https://github.com/rigetti/todo-curator/pull/44))

## [0.1.23](https://github.com/rigetti/todo-curator/compare/v0.1.22...v0.1.23) - 2026-12-03

### Added

- 'search-ref' command ([#78](https://github.com/rigetti/todo-curator/pull/78))

### Other

- *(deps)* bump the rigetti group with 2 updates ([#76](https://github.com/rigetti/todo-curator/pull/76))
- *(deps)* bump taiki-e/install-action from 2.90.10 to 2.90.12 ([#77](https://github.com/rigetti/todo-curator/pull/77))

## [0.1.22](https://github.com/rigetti/todo-curator/compare/v0.1.21...v0.1.22) - 2026-12-02

### Added

- 'expand-refs' command, inverse of 'simplify-urls' ([#74](https://github.com/rigetti/todo-curator/pull/74))
- fail when a TODO references the MR or PR under check ([#70](https://github.com/rigetti/todo-curator/pull/70))
- command to simplify URLs without running the full curator ([#68](https://github.com/rigetti/todo-curator/pull/68))

### Other

- *(deps)* bump taiki-e/install-action from 2.90.6 to 2.90.10 ([#69](https://github.com/rigetti/todo-curator/pull/69))
- *(deps)* bump taiki-e/install-action from 2.89.1 to 2.90.6 ([#67](https://github.com/rigetti/todo-curator/pull/67))
- *(deps)* bump the rigetti group with 2 updates ([#66](https://github.com/rigetti/todo-curator/pull/66))

## [0.1.21](https://github.com/rigetti/todo-curator/compare/v0.1.20...v0.1.21) - 2026-11-17

### Fixed

- prohibit 'TEMPORARY' (not just 'TEMP') ([#59](https://github.com/rigetti/todo-curator/pull/59))

### Other

- turn on all the lints we meant to turn on ([#63](https://github.com/rigetti/todo-curator/pull/63))

## [0.1.20](https://github.com/rigetti/todo-curator/compare/v0.1.19...v0.1.20) - 2026-11-13

### Other

- use unreleased qcs gha infra ([#61](https://github.com/rigetti/todo-curator/pull/61))

## [0.1.19](https://github.com/rigetti/todo-curator/compare/v0.1.18...v0.1.19) - 2026-11-13

### Added

- support GitLab job-token; don't require GitLab auth for CI ([#54](https://github.com/rigetti/todo-curator/pull/54))

### Other

- replace knope with release-plz ([#57](https://github.com/rigetti/todo-curator/pull/57))
- *(deps)* bump the rigetti group with 5 updates ([#53](https://github.com/rigetti/todo-curator/pull/53))

## 0.1.18 (2026-11-01)

### Features

- support GitLab group-level work items (#52)

## 0.1.17 (2026-10-29)

### Features

- add a `usage` spec for shell completions (#51)

## 0.1.16 (2026-10-06)

### Features

- permit gitlab-style PR syntax shorthand (#46)

## 0.1.15 (2026-08-24)

### Features

- split the release into draft and publish halves

### Fixes

- self-test against the newest release that has binaries
- publish a release only once its binaries exist
- mark prereleases as prereleases
- prereleases build and publish their own artifacts

## 0.1.15-rc.1 (2026-08-24)

### Features

- split the release into draft and publish halves

### Fixes

- self-test against the newest release that has binaries
- publish a release only once its binaries exist
- mark prereleases as prereleases
- prereleases build and publish their own artifacts

## 0.1.15-rc.0 (2026-08-24)

### Features

- split the release into draft and publish halves

### Fixes

- self-test against the newest release that has binaries
- publish a release only once its binaries exist
- mark prereleases as prereleases

## 0.1.14 (2026-08-23)

### Fixes

- keep an unset token unset, and stop pinning a stale release

## 0.1.13 (2026-08-23)

### Features

- ship a GitHub Action that installs todo-curator with ubi

### Fixes

- treat an empty environment variable as unset
- push the release commit before publishing the release

## 0.1.12 (2026-08-21)

### Features

- migrate CI from GitLab CI to GitHub Actions

### Fixes

- silence needless-borrow lints on current stable clippy

## 0.1.11 (2026-07-08)

### Fixes

- exclude-files must be a single string, not a list

## 0.1.10 (2026-07-07)

### Fixes

- auth not required for check-invalid; FIXMEs (and similar) are prohibited

## 0.1.9 (2026-06-29)

### Fixes

- tests should work with auth script

## 0.1.8 (2026-06-25)

### Fixes

- more logging

## 0.1.8-dev.0 (2026-06-24)

### Fixes

- more logging

## 0.1.7 (2026-06-23)

### Features

- permitting multiple refs within parens, suggesting "simplified" references, and refactoring

## 0.1.7-dev.0 (2026-06-19)

### Features

- simplifying logic and permitting multiple refs within parens

## 0.1.6 (2026-06-06)

### Features

- env var for each flag; adds ignore-files flag/var

## 0.1.6-dev.0 (2026-06-06)

### Features

- env var flags; add ignore-files option

## 0.1.5 (2026-06-05)

### Features

- changes for local use, support `work_items` URLs

## 0.1.4 (2026-06-04)

### Features

- replace 'invalid TODO' relint rules
- permit 'TODO(ref)' pattern
- split commands up better

### Fixes

- nicer formatting
- cli-release image

## 0.1.4-dev.3 (2026-06-04)

### Features

- replace 'invalid TODO' relint rules
- permit 'TODO(ref)' pattern
- split commands up better

### Fixes

- nicer formatting
- cli-release image

## 0.1.3 (2026-04-08)

### Fixes

- explicitly include gitlab-ci config

## 0.1.2 (2026-01-17)

### Features

- support GitLab epics

## 0.1.1 (2026-01-15)

### Fixes

- add versioning and artifacts, use gix, misc improvements
