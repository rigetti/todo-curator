//! Integration tests for todo-curator
//!
//! These tests run the compiled binary against test data in the `data/` directory
//! to verify end-to-end functionality. Tests work both with and without authentication.
//!
//! To run with GitHub authentication:
//! ```bash
//! # Prefer using the helper to populate auth env vars
//! source scripts/auth-setup.sh
//! cargo test --test integration_test
//! ```

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use todo_curator::todo::{TodoExtractor, TodoReference, TodoReferenceKind};
use todo_curator::{
    check_closed_from_extraction, check_closed_references, check_invalid_from_extraction,
    checker::{ProjectDetection, StatusChecker},
    extract_todos, CheckOutput,
};

async fn run_closed_reference_check(path: PathBuf) -> CheckOutput {
    run_closed_reference_check_with_excludes(path, "").await
}

async fn run_closed_reference_check_with_excludes(
    path: PathBuf,
    exclude_file_regex: &str,
) -> CheckOutput {
    let checker = StatusChecker::new()
        .await
        .expect("Failed to initialize status checker");
    let project_detection = ProjectDetection::None;

    check_closed_references(path, &project_detection, &checker, exclude_file_regex)
        .await
        .expect("Failed to check closed references")
}

/// Integration test that runs the todo-curator binary against the test data
#[test_log::test]
fn test_example_todos_file() {
    // Get the path to the compiled binary
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let data_path = PathBuf::from(manifest_dir)
        .join("data")
        .join("example_todos.txt");

    // Ensure the test data file exists
    assert!(
        data_path.exists(),
        "Test data file should exist at {data_path:?}"
    );

    // Run the binary with the test data
    // Note: This will fail if GITHUB_TOKEN is not set, which is expected behavior
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_todo-curator"));
    cmd.arg("check-closed").arg("-p").arg(&data_path);

    // Pass through GITHUB_TOKEN if it exists
    if let Ok(token) = std::env::var("GITHUB_TOKEN") {
        cmd.env("GITHUB_TOKEN", token);
    }

    // Remove RUST_LOG to avoid tracing output interfering with tests
    cmd.env_remove("RUST_LOG");

    let output = cmd.output().expect("Failed to execute todo-curator");

    // Convert output to string for easier debugging
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    // The command should either succeed or fail based on authentication
    // If GITHUB_TOKEN is not set, it should fail with an auth error
    // If it is set, it should find some closed issues

    if std::env::var("GITHUB_TOKEN").is_ok() {
        // With authentication, we expect to find closed issues
        assert!(
            stdout.contains("TODO comments referencing closed issues/MRs:")
                || stdout.contains("All TODO references are valid.")
                || stdout.contains("TODO comments referencing non-existent"),
            "Expected to find TODO analysis in stdout. Got:\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}"
        );

        // Should find the known closed issues from rust-lang/rust#1 and microsoft/vscode#1
        if stdout.contains("TODO comments referencing closed issues/MRs:") {
            assert!(
                stdout.contains("rust-lang/rust#1") || stdout.contains("microsoft/vscode#1"),
                "Expected to find known closed issues. Got:\n{stdout}"
            );
        }
    } else {
        // Without authentication, should get an auth error or warning
        assert!(
            stderr.contains("auth") || stderr.contains("token") || stderr.contains("Warning"),
            "Expected authentication error or warning. Got:\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}"
        );
    }
}

/// Test that the extractor correctly parses various TODO formats
#[test_log::test]
fn test_todo_extraction_from_data_file() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let data_path = PathBuf::from(manifest_dir)
        .join("data")
        .join("example_todos.txt");

    // Read the file content
    let content = fs::read_to_string(&data_path).expect("Failed to read test data file");

    // Verify the file contains various TODO formats we want to test
    assert!(
        content.contains("TODO #4949:"),
        "Should contain local GitLab issue format"
    );
    assert!(
        content.contains("TODO github.com/knope-dev/knope#1686:"),
        "Should contain GitHub shorthand format"
    );
    assert!(
        content.contains("TODO github.com/rust-lang/rust/issues/1"),
        "Should contain GitHub full URL format"
    );
    assert!(
        content.contains("TODO rigetti/qcs/magneto#229:"),
        "Should contain GitLab rendered format"
    );
    assert!(
        content.contains("TODO github.com/doesnotexist/knope#1:"),
        "Should contain non-existent GitHub issue"
    );
}

/// Test that the extractor correctly parses GitLab epic formats
#[test_log::test]
fn test_epic_extraction() {
    let temp_dir = std::env::temp_dir();
    let test_file = temp_dir.join("test_epic_extraction.rs");

    // Create a test file with various epic formats
    let content = r"
// TODO &17: local epic reference
// TODO rigetti/qcs/services&42: epic with group path
// TODO https://gitlab.com/groups/rigetti/qcs/services/-/epics/123: full URL
// TODO gitlab.com/groups/rigetti/qcs/services/-/epics/456: URL without schema
";

    fs::write(&test_file, content).expect("Failed to write test file");

    let extractor = TodoExtractor::new();
    let extraction = extractor
        .extract_from_directory(&temp_dir)
        .expect("Failed to extract references");
    let references = extraction.references;

    // Clean up
    let _ = fs::remove_file(&test_file);

    // Filter to only epic references from our test file
    let epic_refs: Vec<_> = references
        .iter()
        .filter(|r| {
            matches!(
                r,
                TodoReference {
                    kind: TodoReferenceKind::GitLabEpic { .. },
                    ..
                }
            )
        })
        .collect();

    // Should find all 4 epic references
    assert!(
        epic_refs.len() >= 4,
        "Should extract at least 4 epic references. Found: {}",
        epic_refs.len()
    );

    // Verify local epic reference
    let has_local = epic_refs.iter().any(|r| {
        matches!(
            r,
            TodoReference {
                kind: TodoReferenceKind::GitLabEpic {
                    group: None,
                    number: 17,
                    ..
                },
                ..
            }
        )
    });
    assert!(has_local, "Should find local epic &17");

    // Verify epic with group path
    let has_group_path = epic_refs.iter().any(|r| {
        matches!(
            r,
            TodoReference {
                kind: TodoReferenceKind::GitLabEpic {
                    group: Some(g),
                    number: 42,
                    ..
                },
                ..
            }
            if g == "rigetti/qcs/services"
        )
    });
    assert!(has_group_path, "Should find epic rigetti/qcs/services&42");

    // Verify full URL epic
    let has_full_url = epic_refs.iter().any(|r| {
        matches!(
            r,
            TodoReference {
                kind: TodoReferenceKind::GitLabEpic {
                    group: Some(g),
                    number: 123,
                    ..
                },
                ..
            }
            if g == "rigetti/qcs/services"
        )
    });
    assert!(has_full_url, "Should find epic from full URL");

    // Verify URL without schema
    let has_no_schema = epic_refs.iter().any(|r| {
        matches!(
            r,
            TodoReference {
                kind: TodoReferenceKind::GitLabEpic {
                    group: Some(g),
                    number: 456,
                    ..
                },
                ..
            }
            if g == "rigetti/qcs/services"
        )
    });
    assert!(has_no_schema, "Should find epic from URL without schema");
}

/// Test that the binary can handle a directory path
#[test_log::test]
fn test_directory_scanning() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let data_dir = PathBuf::from(manifest_dir).join("data");

    // Run the binary with the data directory
    let output = Command::new(env!("CARGO_BIN_EXE_todo-curator"))
        .arg("check-closed")
        .arg("-p")
        .arg(&data_dir)
        .env_remove("RUST_LOG")
        .output()
        .expect("Failed to execute todo-curator");

    let stderr = String::from_utf8_lossy(&output.stderr);

    // Should process the directory without crashing
    // The exact output depends on authentication, but it shouldn't panic
    assert!(
        !stderr.contains("panic") && !stderr.contains("thread 'main' panicked"),
        "Should not panic when scanning directory. Got:\n{stderr}"
    );
}

/// Test that check-invalid does not require GitHub/GitLab auth.
#[test_log::test]
fn test_check_invalid_skips_auth_validation() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let temp_dir = std::env::temp_dir().join("todo_curator_check_invalid_no_auth");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let test_file = temp_dir.join("bad.rs");
    fs::write(&test_file, "// TODO without a reference\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_todo-curator"))
        .arg("check-invalid")
        .arg("-p")
        .arg(&temp_dir)
        .env_remove("GITHUB_TOKEN")
        .env_remove("GITLAB_TOKEN")
        .env("GL_TOKEN", "invalid_token")
        .env_remove("RUST_LOG")
        .current_dir(manifest_dir)
        .output()
        .expect("Failed to execute todo-curator");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let _ = fs::remove_dir_all(&temp_dir);

    for message in [
        "auth not configured",
        "Failed to initialize",
        "token not set",
    ] {
        assert!(
            !stderr.contains(message),
            "check-invalid should not require auth (found {message:?}). Got:\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}"
        );
    }
    assert!(
        stdout.contains("Invalid TODO-like comments:")
            || stdout.contains("TODO comments referencing"),
        "Expected invalid TODO output. Got:\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}"
    );
}

/// Test that an empty GitLab token is treated as no token at all, rather than
/// as a token that fails to build a client. CI systems routinely pass unset
/// secrets through as empty strings.
#[test_log::test]
fn test_empty_gitlab_token_is_not_configured_auth() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let temp_dir = std::env::temp_dir().join("todo_curator_empty_gitlab_token");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    // A GitHub reference, in a directory with no GitLab references at all.
    let test_file = temp_dir.join("todo.rs");
    fs::write(&test_file, "// TODO github.com/rust-lang/rust#1:\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_todo-curator"))
        .arg("check-closed")
        .arg("-p")
        .arg(&temp_dir)
        .env("GITHUB_TOKEN", "invalid_token")
        .env("GITLAB_TOKEN", "")
        .env("GL_TOKEN", "")
        .env_remove("RUST_LOG")
        .current_dir(manifest_dir)
        .output()
        .expect("Failed to execute todo-curator");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let _ = fs::remove_dir_all(&temp_dir);

    assert!(
        !stderr.contains("Failed to initialize GitLab client"),
        "An empty GITLAB_TOKEN should be ignored, not used to build a client. Got:\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}"
    );
}

fn run_change_request_check(
    command: &str,
    name: &str,
    envs: &[(&str, &str)],
) -> std::process::Output {
    let temp_dir = std::env::temp_dir().join(format!("todo_curator_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();
    fs::write(temp_dir.join("todo.rs"), "// no references here\n").unwrap();

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_todo-curator"));
    cmd.arg(command)
        .arg("-p")
        .arg(&temp_dir)
        .current_dir(&temp_dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &temp_dir)
        .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir());
    for (key, value) in envs {
        cmd.env(key, value);
    }
    let output = cmd.output().expect("Failed to execute todo-curator");
    let _ = fs::remove_dir_all(&temp_dir);
    output
}

const GITHUB_NON_PR_ENV: &[(&str, &str)] = &[
    ("GITHUB_REPOSITORY", "owner/repo"),
    ("GITHUB_TOKEN", "invalid_token"),
    ("GITHUB_REF", "refs/heads/main"),
];

/// A GitHub run that is not for a pull request must not report success.
#[test]
fn test_change_request_check_fails_when_github_pr_is_unknown() {
    let output = run_change_request_check(
        "check-change-request-closes",
        "github_no_pr",
        GITHUB_NON_PR_ENV,
    );
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(
        output.status.code(),
        Some(1),
        "Unresolved pull request should fail. Got stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("current pull request") && stderr.contains("GITHUB_REF"),
        "Error should explain how the pull request is determined. Got:\n{stderr}"
    );
    assert!(
        stderr.contains("HEAD is not on a branch"),
        "Error should say that the branch fallback was tried. Got:\n{stderr}"
    );
    assert!(
        !stderr.contains("401"),
        "The failure should not be an authentication error. Got:\n{stderr}"
    );
}

/// The old command names remain aliases of the canonical one.
#[test]
fn test_change_request_check_aliases_behave_like_the_canonical_name() {
    for alias in [
        "check-mr-todos",
        "check-pr-todos",
        "check-closed-by-current",
    ] {
        let output = run_change_request_check(alias, "alias_no_pr", GITHUB_NON_PR_ENV);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{alias}: {stderr}");
        assert!(stderr.contains("current pull request"), "{alias}: {stderr}");
    }
}

/// `check-all` keeps its change request step best-effort: outside a pull request it still succeeds.
#[test]
fn test_check_all_succeeds_when_github_pr_is_unknown() {
    let output = run_change_request_check("check-all", "check_all_no_pr", GITHUB_NON_PR_ENV);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "check-all should not fail only because no pull request is current.\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}"
    );
    assert!(
        stderr.contains("current pull request"),
        "check-all should warn that the change request check was skipped. Got:\n{stderr}"
    );
}

/// Test that FIXME markers are reported as improper TODO-like violations.
#[test_log::test]
fn test_extractor_reports_fixme_as_invalid_todo_like() {
    let temp_dir = std::env::temp_dir().join("todo_curator_extractor_fixme");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    fs::write(
        temp_dir.join("fixme.rs"),
        "// FIXME: remove this workaround\n",
    )
    .unwrap();

    let extractor = TodoExtractor::new();
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();

    let _ = fs::remove_dir_all(&temp_dir);

    assert_eq!(
        extraction.lint_violations.len(),
        1,
        "Expected one invalid TODO-like violation from FIXME. Found: {:#?}",
        extraction.lint_violations
    );
}

#[test_log::test]
fn test_invalid_projection_includes_simplification_warnings() {
    let temp_dir = std::env::temp_dir().join("todo_curator_invalid_projection_warnings");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).expect("Failed to create temp dir");
    let test_file = temp_dir.join("sample.rs");
    fs::write(
        &test_file,
        "// TODO https://github.com/foo/bar/issues/123:\n",
    )
    .expect("Failed to write test file");

    let extraction = extract_todos(&temp_dir, "").expect("Failed to extract TODOs");
    let _ = fs::remove_dir_all(&temp_dir);

    let output = check_invalid_from_extraction(&extraction, &ProjectDetection::None)
        .expect("Failed to project invalid check");

    assert!(
        output.lint_violations.is_empty(),
        "Should have no lint violations"
    );
    assert!(
        !output.warnings.is_empty(),
        "check-invalid projection should include simplification warnings"
    );
}

#[tokio::test]
#[test_log::test]
async fn test_closed_check_ignores_lint_only_todos() {
    let temp_dir = std::env::temp_dir();
    let test_file = temp_dir.join("test_closed_check_ignores_lints.rs");
    fs::write(&test_file, "// TODO without a reference\n").expect("Failed to write test file");

    let result = run_closed_reference_check(test_file.clone()).await;

    let _ = fs::remove_file(&test_file);

    assert!(result.closed.is_empty(), "No closed refs expected");
    assert!(result.not_found.is_empty(), "No not-found refs expected");
    assert!(
        result.lint_violations.is_empty(),
        "check-closed should ignore lint-only TODOs"
    );
    assert_eq!(
        result.status, "success",
        "check-closed should succeed for lint-only TODOs"
    );
}

#[tokio::test]
#[test_log::test]
async fn test_check_all_projection_merges_closed_and_lint_errors() {
    let temp_dir = std::env::temp_dir();
    let test_file = temp_dir.join("test_check_all_projection.rs");
    let has_remote_auth =
        std::env::var("GITHUB_TOKEN").is_ok() || std::env::var("GITLAB_TOKEN").is_ok();
    let file_content = if has_remote_auth {
        "// TODO github.com/nonexistent-user-12345/nonexistent-repo-67890#99999:\n// TODO without a reference\n"
    } else {
        "// TODO without a reference\n"
    };
    fs::write(&test_file, file_content).expect("Failed to write test file");

    let extraction = extract_todos(&test_file, "").expect("Failed to extract TODOs");
    let checker = match StatusChecker::new().await {
        Ok(checker) => checker,
        Err(e) => {
            eprintln!("Skipping due to auth/client init issue: {e}");
            let _ = fs::remove_file(&test_file);
            return;
        }
    };
    let project_detection = ProjectDetection::None;

    let mut closed = check_closed_from_extraction(&extraction, &project_detection, &checker)
        .await
        .expect("Failed to project closed check");
    let invalid = check_invalid_from_extraction(&extraction, &project_detection)
        .expect("Failed to project invalid check");

    let _ = fs::remove_file(&test_file);

    closed.lint_violations.extend(invalid.lint_violations);

    if closed.has_errors() {
        closed.status = "failure".to_string();
    }

    if has_remote_auth {
        assert!(
            !closed.not_found.is_empty(),
            "check-all should include stale/nonexistent refs"
        );
    } else {
        assert!(
            closed.not_found.is_empty(),
            "No remote auth means no stale-ref lookup"
        );
    }
    assert!(
        !closed.lint_violations.is_empty(),
        "check-all should include lint violations"
    );
    assert_eq!(
        closed.status, "failure",
        "check-all should fail when either slice has errors"
    );
}

#[tokio::test]
#[test_log::test]
async fn test_excluded_file_regex_skips_closed_reference_checks() {
    let temp_root = std::env::temp_dir().join("todo_curator_closed_exclude_test");
    let docs_dir = temp_root.join("docs");
    let _ = fs::remove_dir_all(&temp_root);
    fs::create_dir_all(&docs_dir).expect("Failed to create temp docs dir");

    let test_file = docs_dir.join("todo-comments.md");
    fs::write(
        &test_file,
        "TODO github.com/nonexistent-user-12345/nonexistent-repo-67890#99999:\n",
    )
    .expect("Failed to write test file");

    let result =
        run_closed_reference_check_with_excludes(temp_root.clone(), "todo-comments.md").await;

    let _ = fs::remove_dir_all(&temp_root);

    assert!(
        result.closed.is_empty(),
        "Excluded file should not contribute closed references. Got: {:?}",
        result.closed
    );
    assert!(
        result.not_found.is_empty(),
        "Excluded file should not trigger remote checks. Got: {:?}",
        result.not_found
    );
    assert_eq!(
        result.status, "success",
        "Excluded file content should not affect closed-check status"
    );
}

/// Test that `performance` TODOs are treated as valid and never sent to remote APIs.
#[tokio::test]
#[test_log::test]
async fn test_performance_reference_skips_remote_checks() {
    let temp_dir = std::env::temp_dir();
    let test_file = temp_dir.join("test_performance_reference.rs");
    fs::write(&test_file, "// TODO performance: local-only marker\n")
        .expect("Failed to write test file");

    let result = run_closed_reference_check(test_file.clone()).await;

    let _ = fs::remove_file(&test_file);

    assert!(
        result.closed.is_empty(),
        "`performance` should not be checked as a closed remote reference. Got: {:?}",
        result.closed
    );
    assert!(
        result.not_found.is_empty(),
        "`performance` should not be checked against remote APIs. Got: {:?}",
        result.not_found
    );
    assert!(
        result.lint_violations.is_empty(),
        "`performance` should not create lint violations. Got: {:?}",
        result.lint_violations
    );
    assert_eq!(
        result.status, "success",
        "`performance` TODO should produce success status"
    );
}

/// Test that valid TODO patterns produce no syntax errors during extraction
#[test_log::test]
fn test_lint_valid_patterns() {
    let temp_dir = std::env::temp_dir().join("todo_curator_lint_test_valid");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let content = r"
// TODO #123:
// TODO rigetti/qcs/magneto#229:
// TODO github.com/owner/repo#456:
// TODO !789:
// TODO rigetti/qcs/magneto!100:
// TODO &17:
// TODO rigetti/qcs/services&42:
// TODO performance: allowed exception
// TODO(#123) parenthesized local issue
// TODO(rigetti/qcs/magneto#229) parenthesized GitLab issue
// TODO(github.com/owner/repo#456) parenthesized GitHub issue
// TODO(!789) parenthesized MR
// TODO(&17) parenthesized epic
// TODO (#321) parenthesized local issue with spacing
// TODO (rigetti/qcs/magneto#654) parenthesized GitLab issue with spacing
// TODO (github.com/owner/repo#987) parenthesized GitHub issue with spacing
// TODO (!222) parenthesized MR with spacing
// TODO (&333) parenthesized epic with spacing
// TODO(#7, #8, github.com/foo/bar#1) parenthesized comma-delimited refs
// TODO( #9 , rigetti/qcs/magneto#10 , github.com/owner/repo#11 ) parenthesized comma-delimited refs with spacing
// using todo-curator in a comment is fine
";

    fs::write(temp_dir.join("good.rs"), content).unwrap();

    let extractor = TodoExtractor::new();
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();

    // Clean up
    let _ = fs::remove_dir_all(&temp_dir);

    // All lines should pass - no syntax violations expected
    assert!(
        extraction.lint_violations.is_empty(),
        "Valid TODO patterns should not produce extraction violations. Got: {:#?}",
        extraction.lint_violations
    );
}

/// Test that exclude file regexes skip matching files during extraction
#[test_log::test]
fn test_lint_exclude_file_regexes() {
    let temp_dir = std::env::temp_dir().join("todo_curator_lint_test_exclude");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    fs::create_dir_all(temp_dir.join("skip_dir")).unwrap();
    fs::write(temp_dir.join("skip_me.rs"), "// TODO without a reference\n").unwrap();
    fs::write(
        temp_dir.join("include_me.rs"),
        "// TODO without a reference\n",
    )
    .unwrap();

    let extractor = TodoExtractor::with_exclude_file_regex("skip_me\\.rs$").unwrap();
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();

    // Clean up
    let _ = fs::remove_dir_all(&temp_dir);

    assert_eq!(
        extraction.lint_violations.len(),
        1,
        "Expected one extraction violation from include_me.rs only. Found: {:#?}",
        extraction.lint_violations
    );
    assert!(
        extraction.lint_violations[0]
            .file_path
            .contains("include_me.rs"),
        "Expected violation to come from include_me.rs. Got: {:#?}",
        extraction.lint_violations
    );
}

#[test_log::test]
fn test_independent_exclude_file_regexes() {
    let temp_dir = std::env::temp_dir().join(format!(
        "todo_curator_independent_exclusions_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();
    for name in ["A.rs", "B.rs", "b.rs", "keep.rs"] {
        fs::write(temp_dir.join(name), "// FIXME\n").unwrap();
    }

    let extractor = TodoExtractor::with_exclude_file_regexes(vec![
        regex::Regex::new(r"(?i)^(?P<file>a\.rs)$").unwrap(),
        regex::Regex::new(r"(?x) ^ (?P<file>B) \.rs $ # comment").unwrap(),
    ]);
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();
    let files: std::collections::BTreeSet<_> = extraction
        .lint_violations
        .iter()
        .map(|violation| {
            PathBuf::from(&violation.file_path)
                .strip_prefix(&temp_dir)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(files, ["b.rs".to_string(), "keep.rs".to_string()].into());
    assert!(TodoExtractor::with_exclude_file_regex("(").is_err());
    let _ = fs::remove_dir_all(&temp_dir);
}

#[test_log::test]
fn test_cli_default_and_additional_file_exclusions() {
    let temp_dir = std::env::temp_dir().join(format!(
        "todo_curator_cli_exclusions_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(temp_dir.join("nested")).unwrap();
    for name in [
        "CHANGELOG.md",
        "nested/CHANGELOG.md",
        "nested/package.lock",
        "relint-config.yaml",
        "relint.yml",
        "mermaid-diagram.js",
        "nested/relint.yml",
        "nested/mermaid.js",
        "CHANGELOG.md.bak",
        "custom.rs",
    ] {
        fs::write(temp_dir.join(name), "// FIXME\n").unwrap();
    }

    let run = |args: &[&str], envs: &[(&str, &str)]| {
        let output = Command::new(env!("CARGO_BIN_EXE_todo-curator"))
            .arg("check-invalid")
            .arg("--path")
            .arg(&temp_dir)
            .args(["--format", "json"])
            .args(args)
            .env_remove("TODO_CURATOR_EXCLUDE_FILE_REGEX")
            .env_remove("TODO_CURATOR_EXCLUDE_FILE_DEFAULTS")
            .envs(envs.iter().copied())
            .output()
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        json["lint_violations"]
            .as_array()
            .map(|violations| {
                violations
                    .iter()
                    .map(|violation| {
                        PathBuf::from(violation["file_path"].as_str().unwrap())
                            .strip_prefix(&temp_dir)
                            .unwrap()
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect::<std::collections::BTreeSet<_>>()
            })
            .unwrap_or_default()
    };

    let names = |files: &[&str]| {
        files
            .iter()
            .map(|name| (*name).to_string())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let included = [
        "nested/relint.yml",
        "nested/mermaid.js",
        "CHANGELOG.md.bak",
        "custom.rs",
    ];
    assert_eq!(run(&[], &[]), names(&included));
    assert_eq!(
        run(
            &["--exclude-file-regex", "(?x) custom\\.rs$ # comment"],
            &[]
        ),
        names(&included[..3])
    );
    assert_eq!(
        run(&[], &[("TODO_CURATOR_EXCLUDE_FILE_REGEX", "custom\\.rs$")]),
        names(&included[..3])
    );
    assert_eq!(
        run(
            &[
                "--exclude-file-regex",
                r"(?i)^(?P<file>CUSTOM)\.rs$",
                "--exclude-file-regex",
                r"(?x) ^ nested/ (?P<file>relint) \.yml$ # comment",
            ],
            &[],
        ),
        names(&included[1..3])
    );
    assert_eq!(
        run(
            &[
                "--exclude-file-regex",
                "custom\\.rs$",
                "--exclude-file-regex",
                "nested/relint",
            ],
            &[("TODO_CURATOR_EXCLUDE_FILE_REGEX", "mermaid")],
        ),
        names(&included[1..3])
    );

    let all = [
        "CHANGELOG.md",
        "nested/CHANGELOG.md",
        "nested/package.lock",
        "relint-config.yaml",
        "relint.yml",
        "mermaid-diagram.js",
        "nested/relint.yml",
        "nested/mermaid.js",
        "CHANGELOG.md.bak",
    ];
    assert_eq!(
        run(
            &[
                "--exclude-file-defaults",
                "false",
                "--exclude-file-regex",
                "custom\\.rs$"
            ],
            &[]
        ),
        names(&all)
    );
    assert_eq!(
        run(
            &[
                "--exclude-file-defaults",
                "false",
                "--exclude-file-regex",
                "custom\\.rs$",
                "--exclude-file-regex",
                "CHANGELOG",
            ],
            &[],
        ),
        names(&[
            "nested/package.lock",
            "relint-config.yaml",
            "relint.yml",
            "mermaid-diagram.js",
            "nested/relint.yml",
            "nested/mermaid.js",
        ])
    );
    assert_eq!(
        run(&[], &[("TODO_CURATOR_EXCLUDE_FILE_DEFAULTS", "false")]),
        names(&[&all[..], &["custom.rs"]].concat())
    );
    assert_eq!(
        run(
            &["--exclude-file-defaults", "true"],
            &[("TODO_CURATOR_EXCLUDE_FILE_DEFAULTS", "false")]
        ),
        names(&included)
    );
    let _ = fs::remove_dir_all(&temp_dir);
}

#[test_log::test]
fn test_check_invalid_rejects_invalid_exclusion_regex() {
    for defaults in ["true", "false"] {
        let output = Command::new(env!("CARGO_BIN_EXE_todo-curator"))
            .arg("check-invalid")
            .args(["--exclude-file-defaults", defaults])
            .env("TODO_CURATOR_EXCLUDE_FILE_REGEX", "(")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr)
            .contains("Invalid --exclude-file-regex value '('"));
    }
    let output = Command::new(env!("CARGO_BIN_EXE_todo-curator"))
        .arg("check-invalid")
        .args(["--exclude-file-regex", "valid", "--exclude-file-regex", "("])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Invalid --exclude-file-regex value '('")
    );
}

#[test]
fn test_check_all_applies_multiple_file_exclusions() {
    let temp_dir = std::env::temp_dir().join(format!(
        "todo_curator_check_all_exclusions_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();
    for name in ["CHANGELOG.md", "first.rs", "second.rs"] {
        fs::write(temp_dir.join(name), "// FIXME\n").unwrap();
    }

    let output = Command::new(env!("CARGO_BIN_EXE_todo-curator"))
        .arg("check-all")
        .arg("-p")
        .arg(&temp_dir)
        .args([
            "--exclude-file-regex",
            "first",
            "--exclude-file-regex",
            "second",
        ])
        .current_dir(&temp_dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &temp_dir)
        .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
        .envs(GITHUB_NON_PR_ENV.iter().copied())
        .output()
        .unwrap();
    let _ = fs::remove_dir_all(&temp_dir);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn test_check_closed_by_current_validates_multiple_exclusions() {
    let output = Command::new(env!("CARGO_BIN_EXE_todo-curator"))
        .arg("check-closed-by-current")
        .args(["--exclude-file-regex", "valid", "--exclude-file-regex", "("])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .envs(GITHUB_NON_PR_ENV.iter().copied())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Invalid --exclude-file-regex value '('")
    );
}

/// Test that duplicate walk entries (e.g. .gitlab-ci.yml) do not duplicate violations.
#[test_log::test]
fn test_lint_violations_are_deduplicated() {
    let temp_dir = std::env::temp_dir().join("todo_curator_lint_dedup");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    // walk_source_files explicitly adds this file; it may also be discovered by normal walk.
    fs::write(temp_dir.join(".gitlab-ci.yml"), "# FIXME\n").unwrap();

    let extractor = TodoExtractor::new();
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();

    let _ = fs::remove_dir_all(&temp_dir);

    assert_eq!(
        extraction.lint_violations.len(),
        1,
        "Expected deduplicated lint violations. Found: {:#?}",
        extraction.lint_violations
    );
}

/// Test that lowercase `todo`/`temp` require comment markers to be linted.
#[test_log::test]
fn test_lowercase_todo_temp_require_comment_indicator() {
    let temp_dir = std::env::temp_dir().join("todo_curator_lowercase_comment_gated");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let content = r"
temp
todo
todo-item
# temp
// todo
# todo-curator
";

    fs::write(temp_dir.join("note.txt"), content).unwrap();

    let extractor = TodoExtractor::new();
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();

    let _ = fs::remove_dir_all(&temp_dir);

    assert_eq!(
        extraction.lint_violations.len(),
        2,
        "Expected only comment-marked lowercase todo/temp (excluding todo-) to lint. Found: {:#?}",
        extraction.lint_violations
    );

    assert!(
        extraction
            .lint_violations
            .iter()
            .any(|v| v.source_line == "# temp"),
        "Expected '# temp' to be linted. Found: {:#?}",
        extraction.lint_violations
    );
    assert!(
        extraction
            .lint_violations
            .iter()
            .any(|v| v.source_line == "// todo"),
        "Expected '// todo' to be linted. Found: {:#?}",
        extraction.lint_violations
    );
}

/// Test that uppercase `TEMP` and `TEMPORARY` are both linted, regardless of comment markers.
#[test_log::test]
fn test_uppercase_temp_and_temporary_are_linted() {
    use std::fs;
    use todo_curator::todo::TodoExtractor;

    let temp_dir = std::env::temp_dir().join("todo_curator_uppercase_temp_temporary");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let content = r#"
TEMP
TEMPORARY
TEMPORARILY
"#;

    fs::write(temp_dir.join("note.txt"), content).unwrap();

    let extractor = TodoExtractor::new();
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();

    let _ = fs::remove_dir_all(&temp_dir);

    let linted: Vec<&str> = extraction
        .lint_violations
        .iter()
        .map(|v| v.source_line.as_str())
        .collect();
    assert!(
        linted.contains(&"TEMP"),
        "Expected 'TEMP' to be linted. Found: {linted:#?}"
    );
    assert!(
        linted.contains(&"TEMPORARY"),
        "Expected 'TEMPORARY' to be linted. Found: {linted:#?}"
    );
    assert!(
        !linted.contains(&"TEMPORARILY"),
        "Expected 'TEMPORARILY' not to be linted. Found: {linted:#?}"
    );
}

/// Test that extractor reports TODO lines that do not match any extraction rule.
#[test_log::test]
fn test_extractor_reports_incorrect_todo_syntax() {
    let temp_dir = std::env::temp_dir().join("todo_curator_extractor_invalid_todo");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let content = r"
// TODO without a ticket reference
// TODO: still no ticket
// TODO #123: valid
";

    fs::write(temp_dir.join("bad_todos.rs"), content).unwrap();

    let extractor = TodoExtractor::new();
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();

    // Clean up
    let _ = fs::remove_dir_all(&temp_dir);

    assert_eq!(
        extraction.lint_violations.len(),
        2,
        "Expected two extraction violations from extractor. Found: {:#?}",
        extraction.lint_violations
    );
}

/// Test that multiple TODO matches on a single line are all extracted.
#[test_log::test]
fn test_extractor_multiple_todos_on_one_line() {
    let temp_dir = std::env::temp_dir().join("todo_curator_multiple_todos_one_line");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let content = r"
// TODO (#7) TODO #18: TODO(#1,#2)
";

    fs::write(temp_dir.join("multi_todo.rs"), content).unwrap();

    let extractor = TodoExtractor::new();
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();

    // Clean up
    let _ = fs::remove_dir_all(&temp_dir);

    let refs: Vec<_> = extraction
        .references
        .iter()
        .filter(|r| r.file_path().contains("multi_todo.rs"))
        .collect();

    for number in [7_u32, 18_u32, 1_u32, 2_u32] {
        assert!(
            refs.iter().any(|r| matches!(
                r,
                TodoReference {
                    kind: TodoReferenceKind::ForgeRelativeReference { project: None, number: n },
                    ..
                } if *n == number
            )),
            "Should extract local issue #{number} from multiple TODOs on one line. Got: {refs:#?}"
        );
    }
}

fn gitlab_issue(project: Option<&str>, number: u32) -> TodoReferenceKind {
    TodoReferenceKind::GitLabIssue {
        project: project.map(str::to_string),
        number,
    }
}

fn github_issue(repo: Option<&str>, number: u32) -> TodoReferenceKind {
    TodoReferenceKind::GitHubIssueOrPr {
        repo: repo.map(str::to_string),
        number,
    }
}

fn gitlab_mr(project: Option<&str>, number: u32) -> TodoReferenceKind {
    TodoReferenceKind::GitLabMr {
        project: project.map(str::to_string),
        number,
    }
}

fn gitlab_epic(group: Option<&str>, number: u32) -> TodoReferenceKind {
    TodoReferenceKind::GitLabEpic {
        group: group.map(str::to_string),
        number,
    }
}

/// Test that TODO(<ref>) form is correctly extracted as references
#[test_log::test]
fn test_parenthesized_todo_extraction() {
    let temp_dir = std::env::temp_dir().join("todo_curator_paren_test");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let content = r"
// TODO(#100) local GitLab issue
// TODO(rigetti/qcs/magneto#200) cross-project GitLab issue
// TODO(github.com/owner/repo#300) GitHub issue
// TODO(!400) local MR
// TODO(rigetti/qcs/magneto!500) cross-project MR
// TODO(&600) local epic
// TODO(rigetti/qcs/services&700) epic with group
// TODO (#800) local GitLab issue with spacing
// TODO (rigetti/qcs/magneto#810) cross-project GitLab issue with spacing
// TODO (github.com/owner/repo#820) GitHub issue with spacing
// TODO (!830) local MR with spacing
// TODO (&840) local epic with spacing
// TODO(#7, #8, github.com/foo/bar#1) comma-delimited refs
// TODO( #9 , rigetti/qcs/magneto#10 , github.com/owner/repo#11 ) comma-delimited refs with spacing
";

    fs::write(temp_dir.join("parens.rs"), content).unwrap();

    let extractor = TodoExtractor::new();
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();
    let references = extraction.references;

    // Clean up
    let _ = fs::remove_dir_all(&temp_dir);

    // Filter to references from our test file
    let refs: Vec<_> = references
        .iter()
        .filter(|r| r.file_path().contains("parens.rs"))
        .collect();

    let expected = [
        (
            "TODO(#100)",
            TodoReferenceKind::ForgeRelativeReference {
                project: None,
                number: 100,
            },
        ),
        (
            "TODO(rigetti/qcs/magneto#200)",
            gitlab_issue(Some("rigetti/qcs/magneto"), 200),
        ),
        (
            "TODO(github.com/owner/repo#300)",
            github_issue(Some("owner/repo"), 300),
        ),
        ("TODO(!400)", gitlab_mr(None, 400)),
        (
            "TODO(rigetti/qcs/magneto!500)",
            gitlab_mr(Some("rigetti/qcs/magneto"), 500),
        ),
        ("TODO(&600)", gitlab_epic(None, 600)),
        (
            "TODO(rigetti/qcs/services&700)",
            gitlab_epic(Some("rigetti/qcs/services"), 700),
        ),
        (
            "TODO (#800)",
            TodoReferenceKind::ForgeRelativeReference {
                project: None,
                number: 800,
            },
        ),
        (
            "TODO (rigetti/qcs/magneto#810)",
            gitlab_issue(Some("rigetti/qcs/magneto"), 810),
        ),
        (
            "TODO (github.com/owner/repo#820)",
            github_issue(Some("owner/repo"), 820),
        ),
        ("TODO (!830)", gitlab_mr(None, 830)),
        ("TODO (&840)", gitlab_epic(None, 840)),
        (
            "#7 from comma-delimited TODO list",
            TodoReferenceKind::ForgeRelativeReference {
                project: None,
                number: 7,
            },
        ),
        (
            "#8 from comma-delimited TODO list",
            TodoReferenceKind::ForgeRelativeReference {
                project: None,
                number: 8,
            },
        ),
        (
            "#9 from comma-delimited TODO list",
            TodoReferenceKind::ForgeRelativeReference {
                project: None,
                number: 9,
            },
        ),
        (
            "rigetti/qcs/magneto#10 from comma-delimited TODO list",
            gitlab_issue(Some("rigetti/qcs/magneto"), 10),
        ),
        (
            "github.com/foo/bar#1 from comma-delimited TODO list",
            github_issue(Some("foo/bar"), 1),
        ),
        (
            "github.com/owner/repo#11 from comma-delimited TODO list",
            github_issue(Some("owner/repo"), 11),
        ),
    ];
    for (label, kind) in expected {
        assert!(
            refs.iter().any(|r| r.kind == kind),
            "Should extract {label}. Got: {refs:#?}"
        );
    }
}

/// Test that GitLab work item URL forms are parsed as GitLab issues.
#[test_log::test]
fn test_gitlab_work_item_url_extraction() {
    let temp_dir = std::env::temp_dir().join("todo_curator_work_items_test");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let content = r"
// TODO https://gitlab.com/rigetti/qcs/services/compute-v2/-/work_items/123:
// TODO gitlab.com/rigetti/qcs/services/compute-v2/-/work_items/456:
";

    fs::write(temp_dir.join("work_items.rs"), content).unwrap();

    let extractor = TodoExtractor::new();
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();
    let references = extraction.references;

    // Clean up
    let _ = fs::remove_dir_all(&temp_dir);

    let refs: Vec<_> = references
        .iter()
        .filter(|r| r.file_path().contains("work_items.rs"))
        .collect();

    assert!(
        refs.iter().any(|r| matches!(
            r,
            TodoReference {
                kind: TodoReferenceKind::GitLabIssue {
                    project: Some(p),
                    number: 123,
                    ..
                },
                ..
            }
            if p == "rigetti/qcs/services/compute-v2"
        )),
        "Should extract full-schema work_items URL as GitLab issue. Got: {refs:#?}"
    );

    assert!(
        refs.iter().any(|r| matches!(
            r,
            TodoReference {
                kind: TodoReferenceKind::GitLabIssue {
                    project: Some(p),
                    number: 456,
                    ..
                },
                ..
            }
            if p == "rigetti/qcs/services/compute-v2"
        )),
        "Should extract no-schema work_items URL as GitLab issue. Got: {refs:#?}"
    );
}

/// Two-segment shorthand is ambiguous; host-prefixed shorthand is not.
#[test_log::test]
fn test_cross_project_shorthand_disambiguation() {
    let temp_dir = std::env::temp_dir().join("todo_curator_cross_project_shorthand_test");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let content = r"
// TODO owner/repo#7: forge-ambiguous shorthand
// TODO github.com/owner/repo#7: explicit GitHub shorthand
";

    fs::write(temp_dir.join("shorthand.rs"), content).unwrap();

    let extractor = TodoExtractor::new();
    let extraction = extractor.extract_from_directory(&temp_dir).unwrap();

    // Clean up
    let _ = fs::remove_dir_all(&temp_dir);

    assert!(
        extraction.lint_violations.is_empty(),
        "Expected no lint violations. Got: {:#?}",
        extraction.lint_violations
    );

    let refs: Vec<_> = extraction
        .references
        .iter()
        .filter(|r| r.file_path().contains("shorthand.rs"))
        .collect();

    assert!(
        refs.iter().any(|r| matches!(
            r,
            TodoReference {
                kind: TodoReferenceKind::ForgeRelativeReference {
                    project: Some(p),
                    number: 7,
                    ..
                },
                ..
            }
            if p == "owner/repo"
        )),
        "owner/repo#7 should be ambiguous. Got: {refs:#?}"
    );

    assert!(
        refs.iter().any(|r| matches!(
            r,
            TodoReference {
                kind: TodoReferenceKind::GitHubIssueOrPr {
                    repo: Some(p),
                    number: 7,
                    ..
                },
                ..
            }
            if p == "owner/repo"
        )),
        "github.com/owner/repo#7 should parse as GitHubIssueOrPr. Got: {refs:#?}"
    );
}

#[test_log::test]
fn test_github_bang_reference_is_pull_request() {
    let temp_dir = std::env::temp_dir().join("todo_curator_github_bang_test");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let content = r"
// TODO(https://github.com/owner/repo!1) schema form
// TODO(github.com/owner/other!2) bare-host form
";
    fs::write(temp_dir.join("bang.rs"), content).unwrap();

    let extraction = TodoExtractor::new()
        .extract_from_directory(&temp_dir)
        .unwrap();
    let _ = fs::remove_dir_all(&temp_dir);

    let refs: Vec<_> = extraction
        .references
        .iter()
        .filter(|r| r.file_path().contains("bang.rs"))
        .collect();

    for (expected_repo, expected_number) in [("owner/repo", 1), ("owner/other", 2)] {
        assert!(
            refs.iter().any(|r| matches!(
                r,
                TodoReference {
                    kind: TodoReferenceKind::GitHubPr { repo, number },
                    ..
                }
                if repo == expected_repo && *number == expected_number
            )),
            "Should extract {expected_repo}!{expected_number} as a GitHub PR. Got: {refs:#?}"
        );
    }
    assert!(
        extraction.lint_violations.is_empty(),
        "Should not lint. Got: {:#?}",
        extraction.lint_violations
    );
}

/// Test that the hidden `--usage-spec` flag prints a usage spec covering every subcommand.
#[test_log::test]
fn test_usage_spec_flag_prints_spec() {
    let output = Command::new(env!("CARGO_BIN_EXE_todo-curator"))
        .arg("--usage-spec")
        .env_remove("RUST_LOG")
        .output()
        .expect("Failed to execute todo-curator");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "--usage-spec should exit 0. Got:\n{stderr}"
    );
    assert!(
        stdout.contains("bin todo-curator\n"),
        "Spec should name the binary. Got:\n{stdout}"
    );
    for subcommand in [
        "check-closed",
        "check-invalid",
        "check-all",
        "check-closed-by-current",
        "validate-auth",
    ] {
        assert!(
            stdout.contains(&format!("cmd {subcommand} ")),
            "Spec should include subcommand {subcommand}. Got:\n{stdout}"
        );
    }
}

/// Extract references from `content` written to a fresh temp directory named after `name`.
fn extract_refs_from_content(name: &str, content: &str) -> todo_curator::todo::ExtractionResult {
    let temp_dir = std::env::temp_dir().join(format!("todo_curator_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();
    fs::write(temp_dir.join("refs.rs"), content).unwrap();
    let extraction = TodoExtractor::new()
        .extract_from_directory(&temp_dir)
        .unwrap();
    let _ = fs::remove_dir_all(&temp_dir);
    extraction
}

/// Find the single reference whose `original_reference` equals `original`.
fn find_ref<'a>(
    extraction: &'a todo_curator::todo::ExtractionResult,
    original: &str,
) -> &'a TodoReference {
    extraction
        .references
        .iter()
        .find(|r| r.original_reference == original)
        .unwrap_or_else(|| panic!("no reference {original:?} in {:#?}", extraction.references))
}

/// Host-prefixed references retain an unambiguous recommended form.
#[test_log::test]
fn test_gitlab_host_prefixed_shorthand() {
    let extraction = extract_refs_from_content(
        "gitlab_host_shorthand",
        r"
// TODO gitlab.com/rigetti/qcs/services/compute-v2#173: nested project
// TODO(gitlab.com/rigetti/qcs#174) two segments
// TODO gitlab.com/rigetti/my.repo#175: dotted project
// TODO gitlab.com/rigetti/qcs/services/compute-v2!176: MR
// TODO gitlab.com/rigetti/qcs&177: epic
// TODO gitlab.com/rigetti/my.repo!178: dotted MR
// TODO gitlab.com/my.group/sub&179: dotted epic group
",
    );
    assert!(
        extraction.lint_violations.is_empty(),
        "Expected no lint violations. Got: {:#?}",
        extraction.lint_violations
    );

    let cases = [
        (
            "gitlab.com/rigetti/qcs/services/compute-v2#173",
            gitlab_issue(Some("rigetti/qcs/services/compute-v2"), 173),
            "rigetti/qcs/services/compute-v2#173",
        ),
        (
            "gitlab.com/rigetti/qcs#174",
            gitlab_issue(Some("rigetti/qcs"), 174),
            "gitlab.com/rigetti/qcs#174",
        ),
        (
            "gitlab.com/rigetti/my.repo#175",
            gitlab_issue(Some("rigetti/my.repo"), 175),
            "gitlab.com/rigetti/my.repo#175",
        ),
        (
            "gitlab.com/rigetti/qcs/services/compute-v2!176",
            gitlab_mr(Some("rigetti/qcs/services/compute-v2"), 176),
            "rigetti/qcs/services/compute-v2!176",
        ),
        (
            "gitlab.com/rigetti/qcs&177",
            gitlab_epic(Some("rigetti/qcs"), 177),
            "rigetti/qcs&177",
        ),
        (
            "gitlab.com/rigetti/my.repo!178",
            gitlab_mr(Some("rigetti/my.repo"), 178),
            "rigetti/my.repo!178",
        ),
        (
            "gitlab.com/my.group/sub&179",
            gitlab_epic(Some("my.group/sub"), 179),
            "my.group/sub&179",
        ),
    ];
    for (original, kind, recommended) in cases {
        let r = find_ref(&extraction, original);
        assert_eq!(r.kind, kind, "kind for {original}");
        assert_eq!(
            r.recommended_format.as_deref(),
            Some(recommended),
            "recommended format for {original}"
        );

        let round_trip = extract_refs_from_content(
            "gitlab_host_shorthand_round_trip",
            &format!("// TODO {recommended}:\n"),
        );
        let detection = ProjectDetection::GitLab("other/project".to_string());
        assert_eq!(
            find_ref(&round_trip, recommended).resolve(&detection),
            kind.resolve(&detection),
            "recommended format {recommended} must resolve to the same kind"
        );
    }
}

/// Dots are valid in GitLab project names, so the bare rendered forms accept them too.
#[test_log::test]
fn test_bare_shorthand_accepts_dotted_project() {
    let extraction = extract_refs_from_content(
        "bare_dotted_project",
        r"
// TODO rigetti/my.repo#180: issue
// TODO rigetti/my.repo!181: MR
// TODO rigetti/my.group&182: epic
",
    );
    assert_eq!(
        find_ref(&extraction, "rigetti/my.repo#180").kind,
        TodoReferenceKind::ForgeRelativeReference {
            project: Some("rigetti/my.repo".to_string()),
            number: 180,
        }
    );
    assert_eq!(
        find_ref(&extraction, "rigetti/my.repo!181").kind,
        gitlab_mr(Some("rigetti/my.repo"), 181)
    );
    assert_eq!(
        find_ref(&extraction, "rigetti/my.group&182").kind,
        gitlab_epic(Some("rigetti/my.group"), 182)
    );
}

/// Host-prefixed shorthand that is ambiguous, malformed, or not a GitLab reference extracts nothing as GitLab.
#[test_log::test]
fn test_gitlab_host_prefixed_shorthand_rejections() {
    let rejected = [
        "gitlab.com/rigetti#190",
        "gitlab.com/rigetti&191",
        "https://gitlab.com/rigetti/qcs#192",
        "gitlab.com/groups/rigetti/qcs#193",
        "groups/rigetti/qcs#202",
        "gitlab.com/rigetti/qcs#",
        "gitlab.com//qcs#194",
        "gitlab.com/rigetti/qcs#195x",
        "gitlab.com/rigetti/qcs#99999999999",
        "./foo#196",
        "../foo#197",
        "foo/.bar#198",
        "foo/bar.#199",
        "github.com/o/r/x#200",
        "github.com/o/r&201",
    ];
    for token in rejected {
        let extraction =
            extract_refs_from_content("gitlab_host_rejections", &format!("// TODO {token}:\n"));
        assert!(
            !extraction
                .references
                .iter()
                .any(|r| r.original_reference == token),
            "{token} must not parse. Got: {:#?}",
            extraction.references
        );
    }

    let github = extract_refs_from_content("gitlab_host_github", "// TODO github.com/o/r#9:\n");
    assert_eq!(
        find_ref(&github, "github.com/o/r#9").kind,
        github_issue(Some("o/r"), 9)
    );
}

/// Dots are valid in GitLab group names, so `my.group#N` is a group work item.
#[test_log::test]
fn test_dotted_group_shorthand_is_work_item() {
    let extraction = extract_refs_from_content(
        "dotted_group_work_item",
        "// TODO my.group#147: dotted group\n// TODO gitlab.com#148:\n// TODO groups#149:\n",
    );
    assert_eq!(
        find_ref(&extraction, "my.group#147").kind,
        TodoReferenceKind::GitLabWorkItem {
            group: "my.group".to_string(),
            number: 147
        }
    );
    for token in ["gitlab.com#148", "groups#149"] {
        assert!(
            !extraction
                .references
                .iter()
                .any(|r| r.original_reference == token),
            "{token} must not parse"
        );
    }
}

/// `group#N` (a single path segment) is a group-level work item, not a project issue.
#[test_log::test]
fn test_bare_group_shorthand_is_work_item() {
    let extraction = extract_refs_from_content(
        "bare_group_work_item",
        "// TODO rigetti#146: group-level work item\n",
    );
    assert!(
        extraction.lint_violations.is_empty(),
        "Expected no lint violations. Got: {:#?}",
        extraction.lint_violations
    );
    let r = find_ref(&extraction, "rigetti#146");
    assert_eq!(
        r.kind,
        TodoReferenceKind::GitLabWorkItem {
            group: "rigetti".to_string(),
            number: 146
        }
    );
    assert_eq!(r.recommended_format, None, "already in preferred form");
    assert_eq!(r.display(), "rigetti#146");
}

/// Work item URLs under `/groups/` parse as group work items, with or without scheme, nested or not.
#[test_log::test]
fn test_group_work_item_urls() {
    let extraction = extract_refs_from_content(
        "group_work_item_urls",
        r"
// TODO https://gitlab.com/groups/rigetti/-/work_items/146: with scheme
// TODO gitlab.com/groups/rigetti/-/work_items/147: without scheme
// TODO https://gitlab.com/groups/rigetti/qcs/services/-/work_items/148: nested group
// TODO(gitlab.com/groups/rigetti/qcs/-/work_items/149)
",
    );
    assert!(
        extraction.lint_violations.is_empty(),
        "Expected no lint violations. Got: {:#?}",
        extraction.lint_violations
    );

    let cases = [
        (
            "https://gitlab.com/groups/rigetti/-/work_items/146",
            "rigetti",
            146,
            Some("rigetti#146"),
        ),
        (
            "gitlab.com/groups/rigetti/-/work_items/147",
            "rigetti",
            147,
            Some("rigetti#147"),
        ),
        (
            "https://gitlab.com/groups/rigetti/qcs/services/-/work_items/148",
            "rigetti/qcs/services",
            148,
            // `a/b#N` would re-parse as a project issue, so no short form exists.
            None,
        ),
        (
            "gitlab.com/groups/rigetti/qcs/-/work_items/149",
            "rigetti/qcs",
            149,
            None,
        ),
    ];
    for (original, group, number, recommended) in cases {
        let r = find_ref(&extraction, original);
        assert_eq!(
            r.kind,
            TodoReferenceKind::GitLabWorkItem {
                group: group.to_string(),
                number
            },
            "for {original}"
        );
        assert_eq!(
            r.recommended_format.as_deref(),
            recommended,
            "recommended format for {original}"
        );
    }
}

/// The recommended short form of a work item URL parses back to the same reference kind.
#[test_log::test]
fn test_group_work_item_recommended_format_round_trips() {
    let extraction = extract_refs_from_content(
        "group_work_item_round_trip",
        "// TODO gitlab.com/groups/rigetti/-/work_items/146: x\n",
    );
    let url_ref = find_ref(&extraction, "gitlab.com/groups/rigetti/-/work_items/146");
    assert!(
        matches!(url_ref.kind, TodoReferenceKind::GitLabWorkItem { .. }),
        "URL should be a work item. Got: {:?}",
        url_ref.kind
    );
    let short = url_ref.recommended_format.clone().expect("has short form");
    assert_eq!(short, "rigetti#146");

    let round_trip = extract_refs_from_content(
        "group_work_item_round_trip_2",
        &format!("// TODO {short}: x\n"),
    );
    assert_eq!(find_ref(&round_trip, &short).kind, url_ref.kind);
}

/// Project-level URLs keep their old meaning, and epics are unaffected.
#[test_log::test]
fn test_work_item_parsing_does_not_regress_issues_and_epics() {
    let extraction = extract_refs_from_content(
        "work_item_no_regression",
        r"
// TODO https://gitlab.com/group/proj/-/work_items/1: project work item URL
// TODO gitlab.com/group/sub/proj/-/issues/2: project issue URL
// TODO gitlab.com/groups/x/-/epics/3: epic URL
// TODO group/proj#4: rendered project issue
// TODO x/y&5: rendered epic
",
    );
    assert!(
        extraction.lint_violations.is_empty(),
        "{:#?}",
        extraction.lint_violations
    );

    let issue = |project: &str, number| TodoReferenceKind::GitLabIssue {
        project: Some(project.to_string()),
        number,
    };
    assert_eq!(
        find_ref(&extraction, "https://gitlab.com/group/proj/-/work_items/1").kind,
        issue("group/proj", 1)
    );
    assert_eq!(
        find_ref(&extraction, "gitlab.com/group/sub/proj/-/issues/2").kind,
        issue("group/sub/proj", 2)
    );
    assert_eq!(
        find_ref(&extraction, "gitlab.com/groups/x/-/epics/3").kind,
        TodoReferenceKind::GitLabEpic {
            group: Some("x".to_string()),
            number: 3
        }
    );
    assert_eq!(
        find_ref(&extraction, "group/proj#4").kind,
        TodoReferenceKind::ForgeRelativeReference {
            project: Some("group/proj".to_string()),
            number: 4
        }
    );
    assert_eq!(
        find_ref(&extraction, "x/y&5").kind,
        TodoReferenceKind::GitLabEpic {
            group: Some("x/y".to_string()),
            number: 5
        }
    );
}

/// A group work item URL yields exactly one reference, of kind work item.
#[test_log::test]
fn test_groups_url_is_exactly_one_work_item() {
    let extraction = extract_refs_from_content(
        "groups_not_issue",
        "// TODO gitlab.com/groups/rigetti/-/work_items/146: x\n",
    );
    assert_eq!(
        extraction.references.len(),
        1,
        "{:#?}",
        extraction.references
    );
    assert!(matches!(
        extraction.references.iter().next().unwrap().kind,
        TodoReferenceKind::GitLabWorkItem { .. }
    ));
}

/// Several references on one line each keep their own kind.
#[test_log::test]
fn test_work_item_with_other_refs_on_one_line() {
    let extraction = extract_refs_from_content(
        "work_item_multi",
        "// TODO(rigetti#146, group/proj#4, x/y&5, #7, github.com/o/r#8)\n",
    );
    assert_eq!(
        find_ref(&extraction, "rigetti#146").kind,
        TodoReferenceKind::GitLabWorkItem {
            group: "rigetti".into(),
            number: 146
        }
    );
    assert!(matches!(
        find_ref(&extraction, "group/proj#4").kind,
        TodoReferenceKind::ForgeRelativeReference {
            project: Some(_),
            number: 4
        }
    ));
    assert!(matches!(
        find_ref(&extraction, "x/y&5").kind,
        TodoReferenceKind::GitLabEpic { .. }
    ));
    assert!(matches!(
        find_ref(&extraction, "#7").kind,
        TodoReferenceKind::ForgeRelativeReference {
            project: None,
            number: 7
        }
    ));
    assert!(matches!(
        find_ref(&extraction, "github.com/o/r#8").kind,
        TodoReferenceKind::GitHubIssueOrPr { .. }
    ));
    assert_eq!(extraction.references.len(), 5);
}

/// Malformed work item references are not references (and do not panic).
#[test_log::test]
fn test_malformed_work_item_references_are_rejected() {
    for bad in [
        "gitlab.com/groups/-/work_items/1",
        "gitlab.com/groups//-/work_items/1",
        "gitlab.com/groups/rigetti/-/work_items/abc",
        "gitlab.com/groups/rigetti/-/work_items/",
        "github.com/groups/x/-/work_items/1",
        "rigetti#99999999999",
        "rigetti#",
        "#",
    ] {
        let extraction = extract_refs_from_content("work_item_bad", &format!("// TODO {bad}: x\n"));
        assert!(
            !extraction
                .references
                .iter()
                .any(|r| matches!(r.kind, TodoReferenceKind::GitLabWorkItem { .. })),
            "{bad} must not be a work item. Got: {:#?}",
            extraction.references
        );
    }
}

/// Short-form suggestions for a work item URL use the work item short form,
/// independent of the detected project (`#N` would mean a project issue).
#[test_log::test]
fn test_work_item_url_suggestion() {
    let extraction = extract_refs_from_content(
        "work_item_suggestion",
        r"
// TODO gitlab.com/groups/rigetti/-/work_items/146: x
// TODO gitlab.com/groups/rigetti/qcs/-/work_items/147: nested
",
    );
    let r = find_ref(&extraction, "gitlab.com/groups/rigetti/-/work_items/146");
    assert!(matches!(r.kind, TodoReferenceKind::GitLabWorkItem { .. }));
    for detection in [
        ProjectDetection::None,
        ProjectDetection::GitHub("rigetti/proj".to_string()),
        ProjectDetection::GitLab("rigetti/proj".to_string()),
        ProjectDetection::GitLab("rigetti".to_string()),
    ] {
        let warning = r.suggest_simplified_format(&detection).expect("suggestion");
        assert_eq!(warning.suggestion, "rigetti#146");
    }

    let nested = find_ref(
        &extraction,
        "gitlab.com/groups/rigetti/qcs/-/work_items/147",
    );
    assert!(matches!(
        nested.kind,
        TodoReferenceKind::GitLabWorkItem { .. }
    ));
    assert!(nested
        .suggest_simplified_format(&ProjectDetection::None)
        .is_none());
}

fn run_url_command(
    subcommand: &str,
    args: &[&str],
    project_path: Option<&str>,
) -> std::process::Output {
    let dir =
        std::env::temp_dir().join(format!("todo_curator_{subcommand}_{}", std::process::id()));
    fs::create_dir_all(&dir).expect("Failed to create temp dir");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_todo-curator"));
    cmd.arg(subcommand).arg("-p").arg(&dir).args(args);
    cmd.env_remove("CI_PROJECT_PATH")
        .env_remove("GITHUB_REPOSITORY");
    if let Some(project_path) = project_path {
        cmd.env("CI_PROJECT_PATH", project_path);
    }
    let output = cmd.output().expect("Failed to run todo-curator");
    let _ = fs::remove_dir_all(&dir);
    output
}

fn run_simplify_url(urls: &[&str], project_path: Option<&str>) -> std::process::Output {
    run_url_command("simplify-urls", urls, project_path)
}

fn run_expand_refs(refs: &[&str], project_path: Option<&str>) -> std::process::Output {
    run_url_command("expand-refs", refs, project_path)
}

fn stdout_of(output: &std::process::Output) -> String {
    assert!(
        output.status.success(),
        "STDERR:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test_log::test]
fn test_simplify_url_prints_one_line_per_url_in_order() {
    let output = run_simplify_url(
        &[
            "https://github.com/foo/bar/issues/123",
            "https://gitlab.com/foo/bar/-/merge_requests/5",
        ],
        None,
    );
    assert_eq!(stdout_of(&output), "github.com/foo/bar#123\nfoo/bar!5\n");
}

#[test_log::test]
fn test_simplify_url_without_simplification_prints_input_unchanged() {
    let output = run_simplify_url(&["https://github.com/foo/bar/pull/7"], None);
    assert_eq!(stdout_of(&output), "https://github.com/foo/bar/pull/7\n");
}

#[test_log::test]
fn test_simplify_url_accepts_scheme_less_url() {
    let output = run_simplify_url(&["gitlab.com/foo/bar/-/merge_requests/5"], None);
    assert_eq!(stdout_of(&output), "foo/bar!5\n");
}

#[test_log::test]
fn test_simplify_url_uses_detected_project() {
    let output = run_simplify_url(
        &[
            "https://gitlab.com/foo/bar/-/issues/9",
            "https://gitlab.com/foo/bar/-/merge_requests/5",
            "https://gitlab.com/groups/foo/-/epics/3",
            "https://gitlab.com/other/proj/-/issues/9",
        ],
        Some("foo/bar"),
    );
    assert_eq!(stdout_of(&output), "#9\n!5\n&3\nother/proj#9\n");
}

#[test_log::test]
fn test_simplify_url_without_detected_project_keeps_project_path() {
    let output = run_simplify_url(&["https://gitlab.com/foo/bar/-/issues/9"], None);
    assert_eq!(stdout_of(&output), "gitlab.com/foo/bar#9\n");
}

#[test_log::test]
fn test_simplify_url_reports_unrecognized_urls_but_prints_the_rest() {
    let output = run_simplify_url(
        &[
            "https://gitlab.com/foo/bar/-/issues/9",
            "https://example.com/not/a/reference",
            "https://github.com/foo/bar/pull/7/files",
        ],
        None,
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "STDERR:\n{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "gitlab.com/foo/bar#9\n"
    );
    assert!(stderr.contains("https://example.com/not/a/reference"));
    assert!(stderr.contains("https://github.com/foo/bar/pull/7/files"));
    assert!(!stderr.contains("unrecognized subcommand"));
}

#[test_log::test]
fn test_simplify_url_rejects_empty_argument() {
    let output = run_simplify_url(&[""], None);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"");
}

#[test_log::test]
fn test_simplify_url_requires_at_least_one_url() {
    let output = run_simplify_url(&[], None);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("<URLS>"));
}

#[test_log::test]
fn test_expand_refs_expands_qualified_references_in_order() {
    let output = run_expand_refs(
        &[
            "gitlab.com/foo/bar#9",
            "foo/bar!5",
            "foo/sub&3",
            "foo#146",
            "github.com/foo/bar#123",
            "github.com/foo/bar!7",
        ],
        None,
    );
    assert_eq!(
        stdout_of(&output),
        "https://gitlab.com/foo/bar/-/work_items/9\n\
         https://gitlab.com/foo/bar/-/merge_requests/5\n\
         https://gitlab.com/groups/foo/sub/-/epics/3\n\
         https://gitlab.com/groups/foo/-/work_items/146\n\
         https://github.com/foo/bar/issues/123\n\
         https://github.com/foo/bar/pull/7\n"
    );
}

#[test_log::test]
fn test_expand_refs_resolves_local_references_from_detected_project() {
    let output = run_expand_refs(&["#9", "!5", "&3"], Some("foo/bar"));
    assert_eq!(
        stdout_of(&output),
        "https://gitlab.com/foo/bar/-/work_items/9\n\
         https://gitlab.com/foo/bar/-/merge_requests/5\n\
         https://gitlab.com/groups/foo/-/epics/3\n"
    );
}

#[test_log::test]
fn test_expand_refs_reports_local_references_without_detected_project() {
    let output = run_expand_refs(&["gitlab.com/foo/bar#9", "#9", "!5"], None);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "STDERR:\n{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "https://gitlab.com/foo/bar/-/work_items/9\n"
    );
    assert!(stderr.contains("\"#9\""));
    assert!(stderr.contains("\"!5\""));
    assert!(!stderr.contains("unrecognized subcommand"));
}

#[test_log::test]
fn test_expand_refs_normalizes_existing_urls() {
    let output = run_expand_refs(
        &[
            "gitlab.com/foo/bar/-/issues/9",
            "https://github.com/foo/bar/pull/7",
            "https://github.com/foo/bar/issues/123",
        ],
        None,
    );
    assert_eq!(
        stdout_of(&output),
        "https://gitlab.com/foo/bar/-/work_items/9\n\
         https://github.com/foo/bar/pull/7\n\
         https://github.com/foo/bar/issues/123\n"
    );
}

#[test_log::test]
fn test_expand_refs_reports_unrecognized_references_but_prints_the_rest() {
    let output = run_expand_refs(&["gitlab.com/foo/bar#9", "not a ref", ""], None);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "STDERR:\n{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "https://gitlab.com/foo/bar/-/work_items/9\n"
    );
    assert!(stderr.contains("\"not a ref\""));
}

#[test_log::test]
fn test_expand_refs_requires_at_least_one_reference() {
    let output = run_expand_refs(&[], None);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("<REFS>"));
}

#[test_log::test]
fn test_expand_refs_inverts_simplify_url() {
    let urls = [
        "https://gitlab.com/foo/bar/-/work_items/9",
        "https://gitlab.com/foo/bar/-/merge_requests/5",
        "https://gitlab.com/groups/foo/sub/-/epics/3",
        "https://gitlab.com/groups/foo/-/work_items/146",
        "https://github.com/foo/bar/issues/123",
    ];
    let simplified = stdout_of(&run_simplify_url(&urls, None));
    let simplified: Vec<&str> = simplified.lines().collect();
    let expanded = stdout_of(&run_expand_refs(&simplified, None));
    assert_eq!(expanded.lines().collect::<Vec<_>>(), urls);
}

#[test_log::test]
fn test_simplify_url_is_an_alias_of_simplify_urls() {
    let args = [
        "https://gitlab.com/foo/bar/-/issues/9",
        "https://example.com/x",
    ];
    let canonical = run_url_command("simplify-urls", &args, Some("foo/bar"));
    let alias = run_url_command("simplify-url", &args, Some("foo/bar"));
    assert_eq!(String::from_utf8_lossy(&canonical.stdout), "#9\n");
    assert_eq!(alias.status.code(), canonical.status.code());
    assert_eq!(alias.stdout, canonical.stdout);
}

#[test_log::test]
fn test_expand_ref_is_an_alias_of_expand_refs() {
    let args = ["#9", "not a ref"];
    let canonical = run_url_command("expand-refs", &args, Some("foo/bar"));
    let alias = run_url_command("expand-ref", &args, Some("foo/bar"));
    assert_eq!(
        String::from_utf8_lossy(&canonical.stdout),
        "https://gitlab.com/foo/bar/-/work_items/9\n"
    );
    assert_eq!(alias.status.code(), canonical.status.code());
    assert_eq!(alias.stdout, canonical.stdout);
}

#[test_log::test]
fn test_help_lists_only_the_plural_commands() {
    let output = Command::new(env!("CARGO_BIN_EXE_todo-curator"))
        .arg("--help")
        .output()
        .expect("Failed to run todo-curator");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let commands: Vec<&str> = stdout
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert!(commands.contains(&"simplify-urls"), "{stdout}");
    assert!(commands.contains(&"expand-refs"), "{stdout}");
    assert!(!commands.contains(&"simplify-url"), "{stdout}");
    assert!(!commands.contains(&"expand-ref"), "{stdout}");
}

const SEARCH_REFS_FILE: &str = "\
fn a() {}
// TODO #73: local
fn b() {}
// see #73 for details
// TODO foo/bar/baz#73: qualified
fn c() {}
fn d() {}
// TODO https://gitlab.com/foo/bar/baz/-/work_items/73: url
// TODO #74: other issue
// TODO foo/bar/other#73: other project
// TODO https://gitlab.com/foo/bar/baz/-/issues/73: issues url
";

fn run_search_ref(
    files: &[(&str, &str)],
    args: &[&str],
    project_path: Option<&str>,
) -> std::process::Output {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "todo_curator_search_ref_{}_{id}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("Failed to create temp dir");
    for (name, content) in files {
        let file = dir.join(name);
        fs::create_dir_all(file.parent().expect("fixture has a parent"))
            .expect("Failed to create fixture dir");
        fs::write(file, content).expect("Failed to write fixture");
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_todo-curator"));
    cmd.arg("search-ref").args(args).current_dir(&dir);
    cmd.env("GIT_CEILING_DIRECTORIES", std::env::temp_dir());
    cmd.env_remove("CI_PROJECT_PATH")
        .env_remove("GITHUB_REPOSITORY")
        .env_remove("TODO_CURATOR_PATH")
        .env_remove("TODO_CURATOR_EXCLUDE_FILE_REGEX")
        .env_remove("TODO_CURATOR_EXCLUDE_FILE_DEFAULTS")
        .env_remove("RUST_LOG");
    if let Some(project_path) = project_path {
        cmd.env("CI_PROJECT_PATH", project_path);
    }
    let output = cmd.output().expect("Failed to run todo-curator");
    let _ = fs::remove_dir_all(&dir);
    output
}

const SEARCH_REFS_ALL_MATCHES: &str = "\
./refs.rs:2:// TODO #73: local
./refs.rs:5:// TODO foo/bar/baz#73: qualified
./refs.rs:8:// TODO https://gitlab.com/foo/bar/baz/-/work_items/73: url
./refs.rs:11:// TODO https://gitlab.com/foo/bar/baz/-/issues/73: issues url
";

#[test_log::test]
fn test_search_ref_finds_every_spelling_of_the_reference() {
    let files = [("refs.rs", SEARCH_REFS_FILE)];
    for spelling in [
        "#73",
        "foo/bar/baz#73",
        "https://gitlab.com/foo/bar/baz/-/work_items/73",
        "gitlab.com/foo/bar/baz/-/issues/73",
    ] {
        let output = run_search_ref(&files, &[spelling], Some("foo/bar/baz"));
        assert_eq!(stdout_of(&output), SEARCH_REFS_ALL_MATCHES, "{spelling}");
    }
}

#[test_log::test]
fn test_search_ref_after_context() {
    let output = run_search_ref(
        &[("refs.rs", SEARCH_REFS_FILE)],
        &["-A1", "#73"],
        Some("foo/bar/baz"),
    );
    assert_eq!(
        stdout_of(&output),
        "\
./refs.rs:2:// TODO #73: local
./refs.rs-3-fn b() {}
--
./refs.rs:5:// TODO foo/bar/baz#73: qualified
./refs.rs-6-fn c() {}
--
./refs.rs:8:// TODO https://gitlab.com/foo/bar/baz/-/work_items/73: url
./refs.rs-9-// TODO #74: other issue
--
./refs.rs:11:// TODO https://gitlab.com/foo/bar/baz/-/issues/73: issues url
"
    );
}

#[test_log::test]
fn test_search_ref_before_context() {
    let output = run_search_ref(
        &[("refs.rs", SEARCH_REFS_FILE)],
        &["-B1", "#73"],
        Some("foo/bar/baz"),
    );
    assert_eq!(
        stdout_of(&output),
        "\
./refs.rs-1-fn a() {}
./refs.rs:2:// TODO #73: local
--
./refs.rs-4-// see #73 for details
./refs.rs:5:// TODO foo/bar/baz#73: qualified
--
./refs.rs-7-fn d() {}
./refs.rs:8:// TODO https://gitlab.com/foo/bar/baz/-/work_items/73: url
--
./refs.rs-10-// TODO foo/bar/other#73: other project
./refs.rs:11:// TODO https://gitlab.com/foo/bar/baz/-/issues/73: issues url
"
    );
}

#[test_log::test]
fn test_search_ref_context_merges_adjacent_groups() {
    let output = run_search_ref(
        &[("refs.rs", SEARCH_REFS_FILE)],
        &["-C1", "#73"],
        Some("foo/bar/baz"),
    );
    assert_eq!(
        stdout_of(&output),
        "\
./refs.rs-1-fn a() {}
./refs.rs:2:// TODO #73: local
./refs.rs-3-fn b() {}
./refs.rs-4-// see #73 for details
./refs.rs:5:// TODO foo/bar/baz#73: qualified
./refs.rs-6-fn c() {}
./refs.rs-7-fn d() {}
./refs.rs:8:// TODO https://gitlab.com/foo/bar/baz/-/work_items/73: url
./refs.rs-9-// TODO #74: other issue
./refs.rs-10-// TODO foo/bar/other#73: other project
./refs.rs:11:// TODO https://gitlab.com/foo/bar/baz/-/issues/73: issues url
"
    );
}

#[test_log::test]
fn test_search_ref_explicit_after_or_before_overrides_context_in_any_order() {
    let files = [("refs.rs", SEARCH_REFS_FILE)];
    let run = |args: &[&str]| stdout_of(&run_search_ref(&files, args, Some("foo/bar/baz")));
    let before_only = run(&["-B1", "#73"]);
    let after_only = run(&["-A1", "#73"]);
    assert_eq!(run(&["-C1", "-A0", "#73"]), before_only);
    assert_eq!(run(&["-A0", "-C1", "#73"]), before_only);
    assert_eq!(run(&["-C1", "-B0", "#73"]), after_only);
    assert_eq!(run(&["-B0", "-C1", "#73"]), after_only);
}

#[test_log::test]
fn test_search_ref_unions_references_and_prints_each_line_once_in_path_order() {
    let output = run_search_ref(
        &[
            ("refs.rs", SEARCH_REFS_FILE),
            (
                "a.rs",
                "// TODO !5: mr\n// TODO(#73, !5): both\n// TODO #99: x\n",
            ),
        ],
        &["#73", "!5"],
        Some("foo/bar/baz"),
    );
    assert_eq!(
        stdout_of(&output),
        format!(
            "./a.rs:1:// TODO !5: mr\n./a.rs:2:// TODO(#73, !5): both\n{SEARCH_REFS_ALL_MATCHES}"
        )
    );
}

#[test_log::test]
fn test_search_ref_treats_github_issue_and_pull_urls_as_the_same_item() {
    let output = run_search_ref(
        &[(
            "gh.rs",
            "\
// TODO https://github.com/foo/bar/pull/7: pr
// TODO https://github.com/foo/bar/issues/7: issue
// TODO github.com/foo/bar#7: short
// TODO https://github.com/foo/bar/pull/8: other
",
        )],
        &["github.com/foo/bar!7"],
        None,
    );
    assert_eq!(
        stdout_of(&output),
        "\
./gh.rs:1:// TODO https://github.com/foo/bar/pull/7: pr
./gh.rs:2:// TODO https://github.com/foo/bar/issues/7: issue
./gh.rs:3:// TODO github.com/foo/bar#7: short
"
    );
}

#[test_log::test]
fn test_search_ref_resolves_forge_relative_forms_by_forge() {
    let dir = std::env::temp_dir().join(format!(
        "todo_curator_search_ambiguous_{}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    let file = dir.join("refs.rs");
    fs::write(
        &file,
        "// TODO #7: local\n\
         // TODO owner/repo#7: qualified\n\
         // TODO github.com/owner/repo#7: github\n\
         // TODO gitlab.com/owner/repo#7: gitlab\n",
    )
    .unwrap();

    for (detection, expected, excluded) in [
        (
            ProjectDetection::GitHub("OWNER/REPO".into()),
            "github",
            "gitlab",
        ),
        (
            ProjectDetection::GitLab("owner/repo".into()),
            "gitlab",
            "github",
        ),
    ] {
        let result = todo_curator::search::search_refs(
            &dir,
            &["owner/repo#7".into()],
            &detection,
            "",
            todo_curator::search::Context::default(),
        )
        .unwrap();
        assert!(result.unresolved.is_empty());
        assert!(result.output.contains("local"));
        assert!(result.output.contains("qualified"));
        assert!(result.output.contains(expected));
        assert!(!result.output.contains(excluded));
    }
    fs::remove_file(file).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test_log::test]
fn test_search_ref_exits_1_without_matches() {
    let output = run_search_ref(
        &[("refs.rs", SEARCH_REFS_FILE)],
        &["#999"],
        Some("foo/bar/baz"),
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("Usage:"), "{stderr}");
}

#[test_log::test]
fn test_search_ref_reports_unresolvable_refs_but_searches_the_rest() {
    let output = run_search_ref(
        &[("refs.rs", SEARCH_REFS_FILE)],
        &["#73", "foo/bar/baz#73"],
        None,
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "STDERR:\n{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "\
./refs.rs:5:// TODO foo/bar/baz#73: qualified
./refs.rs:8:// TODO https://gitlab.com/foo/bar/baz/-/work_items/73: url
./refs.rs:11:// TODO https://gitlab.com/foo/bar/baz/-/issues/73: issues url
"
    );
    assert!(stderr.contains("\"#73\""));
    assert!(!stderr.contains("unrecognized subcommand"));
}

#[test_log::test]
fn test_search_ref_requires_at_least_one_reference() {
    let output = run_search_ref(&[("refs.rs", SEARCH_REFS_FILE)], &[], None);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("<REFS>"));
}

#[test_log::test]
fn test_search_ref_matches_local_epic_and_merge_request_refs() {
    let files = [
        (
            "e.rs",
            "\
// TODO #3: issue
// TODO &3: local epic
// TODO https://gitlab.com/groups/foo/bar/-/epics/3: url
// TODO foo/bar&3: qualified
// TODO https://gitlab.com/groups/foo/-/epics/3: other group
",
        ),
        (
            "m.rs",
            "\
// TODO !5: local
// TODO foo/bar/baz!5: qualified
// TODO https://gitlab.com/foo/bar/baz/-/merge_requests/5: url
// TODO #5: issue
",
        ),
    ];
    let epics = run_search_ref(&files, &["&3"], Some("foo/bar/baz"));
    assert_eq!(
        stdout_of(&epics),
        "\
./e.rs:2:// TODO &3: local epic
./e.rs:3:// TODO https://gitlab.com/groups/foo/bar/-/epics/3: url
./e.rs:4:// TODO foo/bar&3: qualified
"
    );
    let mrs = run_search_ref(&files, &["!5"], Some("foo/bar/baz"));
    assert_eq!(
        stdout_of(&mrs),
        "\
./m.rs:1:// TODO !5: local
./m.rs:2:// TODO foo/bar/baz!5: qualified
./m.rs:3:// TODO https://gitlab.com/foo/bar/baz/-/merge_requests/5: url
"
    );
}

#[test_log::test]
fn test_search_ref_prints_raw_lines_and_clamps_context_at_file_ends() {
    let output = run_search_ref(
        &[("ind.rs", "fn x() {}\n    // TODO #73: indented")],
        &["-A5", "-B5", "#73"],
        Some("foo/bar/baz"),
    );
    assert_eq!(
        stdout_of(&output),
        "./ind.rs-1-fn x() {}\n./ind.rs:2:    // TODO #73: indented\n"
    );
}

#[test_log::test]
fn test_search_ref_separates_groups_from_different_files() {
    let output = run_search_ref(
        &[
            ("a.rs", "// TODO #73: a\nfn a() {}\n"),
            ("b.rs", "fn b() {}\n// TODO #73: b\n"),
        ],
        &["-C5", "#73"],
        Some("foo/bar/baz"),
    );
    assert_eq!(
        stdout_of(&output),
        "\
./a.rs:1:// TODO #73: a
./a.rs-2-fn a() {}
--
./b.rs-1-fn b() {}
./b.rs:2:// TODO #73: b
"
    );
}

#[test_log::test]
fn test_search_ref_prints_a_line_once_when_it_has_several_matching_markers() {
    let output = run_search_ref(
        &[("x.rs", "// TODO #73: a TODO #73: b\n")],
        &["#73"],
        Some("foo/bar/baz"),
    );
    assert_eq!(stdout_of(&output), "./x.rs:1:// TODO #73: a TODO #73: b\n");
}

#[test_log::test]
fn test_search_ref_path_prefix_follows_the_path_flag() {
    let output = run_search_ref(
        &[("sub/x.rs", "// TODO #73: a\n")],
        &["-p", "sub", "#73"],
        Some("foo/bar/baz"),
    );
    assert_eq!(stdout_of(&output), "sub/x.rs:1:// TODO #73: a\n");
}

#[test_log::test]
fn test_search_ref_honors_exclude_file_regex() {
    let output = run_search_ref(
        &[("refs.rs", SEARCH_REFS_FILE), ("skip.rs", SEARCH_REFS_FILE)],
        &["--exclude-file-regex", "skip", "#73"],
        Some("foo/bar/baz"),
    );
    assert_eq!(stdout_of(&output), SEARCH_REFS_ALL_MATCHES);
}

#[test_log::test]
fn test_search_ref_default_file_exclusions() {
    let files = [
        ("CHANGELOG.md", "// TODO #73: changelog\n"),
        ("nested/CHANGELOG.md", "// TODO #73: nested\n"),
        ("custom.rs", "// TODO #73: custom\n"),
        ("keep.rs", "// TODO #73: keep\n"),
    ];
    let output = run_search_ref(
        &files,
        &["--exclude-file-regex", "custom", "#73"],
        Some("foo/bar/baz"),
    );
    assert_eq!(stdout_of(&output), "./keep.rs:1:// TODO #73: keep\n");

    let output = run_search_ref(
        &files,
        &[
            "--exclude-file-regex",
            "(?i)CUSTOM",
            "--exclude-file-regex",
            "keep",
            "#73",
        ],
        Some("foo/bar/baz"),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());

    let output = run_search_ref(
        &files,
        &[
            "--exclude-file-defaults",
            "false",
            "--exclude-file-regex",
            "custom",
            "#73",
        ],
        Some("foo/bar/baz"),
    );
    assert_eq!(
        stdout_of(&output),
        "./CHANGELOG.md:1:// TODO #73: changelog\n./keep.rs:1:// TODO #73: keep\n./nested/CHANGELOG.md:1:// TODO #73: nested\n"
    );
}

#[test_log::test]
fn test_search_ref_exits_2_for_unrecognized_refs_regardless_of_their_number() {
    let files = [("refs.rs", SEARCH_REFS_FILE)];
    let one = run_search_ref(&files, &["garbage"], Some("foo/bar/baz"));
    assert_eq!(one.status.code(), Some(2));
    assert_eq!(one.stdout, b"");
    assert!(String::from_utf8_lossy(&one.stderr).contains("\"garbage\""));

    let two = run_search_ref(
        &files,
        &["garbage", "nonsense", "#999"],
        Some("foo/bar/baz"),
    );
    let stderr = String::from_utf8_lossy(&two.stderr);
    assert_eq!(two.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("\"garbage\"") && stderr.contains("\"nonsense\""));
    assert!(!stderr.contains("Usage:"), "{stderr}");
}

#[test_log::test]
fn test_search_ref_rejects_invalid_arguments_with_exit_2() {
    let files = [("refs.rs", SEARCH_REFS_FILE)];
    let bad_count = run_search_ref(&files, &["-Ax", "#73"], Some("foo/bar/baz"));
    assert_eq!(bad_count.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_count.stderr).contains("invalid value"));

    let bad_regex = run_search_ref(
        &files,
        &["--exclude-file-regex", "(", "#73"],
        Some("foo/bar/baz"),
    );
    assert_eq!(bad_regex.status.code(), Some(2));
    assert_eq!(bad_regex.stdout, b"");
    assert!(String::from_utf8_lossy(&bad_regex.stderr).contains("exclude-file-regex"));

    let bad_second_regex = run_search_ref(
        &files,
        &[
            "--exclude-file-regex",
            "valid",
            "--exclude-file-regex",
            "(",
            "#73",
        ],
        Some("foo/bar/baz"),
    );
    assert_eq!(bad_second_regex.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_second_regex.stderr)
        .contains("Invalid --exclude-file-regex value '('"));
}

/// Run `check-invalid --format json` outside any git repository (so project
/// detection logs a WARN and an ERROR) with the given `RUST_LOG`, and check
/// that stdout is exactly one JSON document. Returns stderr.
fn run_json_check_outside_repo(name: &str, rust_log: Option<&str>) -> String {
    let temp_dir = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir).unwrap();
    std::fs::write(temp_dir.join("bad.rs"), "// TODO without a reference\n").unwrap();

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_todo-curator"));
    cmd.arg("check-invalid")
        .arg("-p")
        .arg(&temp_dir)
        .arg("--format")
        .arg("json")
        .env_remove("CI_PROJECT_PATH")
        .env_remove("GITHUB_REPOSITORY")
        .env("NO_COLOR", "1")
        .current_dir(&temp_dir);
    match rust_log {
        Some(level) => cmd.env("RUST_LOG", level),
        None => cmd.env_remove("RUST_LOG"),
    };
    let output = cmd.output().expect("Failed to execute todo-curator");

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    let _ = std::fs::remove_dir_all(&temp_dir);

    let parsed: Result<serde_json::Value, _> = serde_json::from_str(&stdout);
    assert!(
        parsed.is_ok(),
        "stdout should be exactly one JSON document. Got:\nSTDOUT:\n{}\nSTDERR:\n{}",
        stdout,
        stderr
    );
    stderr
}

/// Test that log output goes to stderr, leaving stdout as nothing but the
/// program's output, so that `--format json` stays machine-readable.
#[test_log::test]
fn test_logs_go_to_stderr_not_stdout() {
    let stderr = run_json_check_outside_repo("todo_curator_logs_to_stderr", Some("info"));
    assert!(
        stderr.contains("No project detected!") && stderr.contains("not in a valid git repository"),
        "Expected ERROR and WARN logs on stderr with RUST_LOG=info. Got:\n{}",
        stderr
    );
}

/// Test that with RUST_LOG unset, logs default to INFO level.
#[test_log::test]
fn test_logs_default_to_info_level() {
    let stderr = run_json_check_outside_repo("todo_curator_logs_default_level", None);
    assert!(
        stderr.contains("not in a valid git repository"),
        "Expected WARN log on stderr with RUST_LOG unset. Got:\n{}",
        stderr
    );
    assert!(
        !stderr.contains("Extracting TODO references"),
        "Expected no DEBUG log with RUST_LOG unset. Got:\n{}",
        stderr
    );
}

/// Test that RUST_LOG can enable levels below INFO.
#[test_log::test]
fn test_rust_log_enables_debug_logs() {
    let stderr = run_json_check_outside_repo("todo_curator_logs_debug_level", Some("debug"));
    assert!(
        stderr.contains("Extracting TODO references"),
        "Expected DEBUG log on stderr with RUST_LOG=debug. Got:\n{}",
        stderr
    );
}

/// Hidden files are searched only on request, and VCS internals never are.
#[test_log::test]
fn test_hidden_flag_searches_hidden_files_except_vcs_internals() {
    let temp_dir = std::env::temp_dir().join(format!("todo_curator_hidden_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    for file in [
        "visible.rs",
        ".hidden.rs",
        ".github/workflow.yml",
        ".git/hook",
        ".jj/internal",
        "nested/.git/hook",
        "ignored.rs",
        ".ignored-hidden.rs",
    ] {
        let path = temp_dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "# TODO(github.com/owner/repo#7)\n# FIXME\n").unwrap();
    }

    fs::write(temp_dir.join(".ignore"), "ignored.rs\n.ignored-hidden.rs\n").unwrap();

    let run = |args: &[&str], hidden_env: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_todo-curator"));
        command
            .args(args)
            .current_dir(&temp_dir)
            .env_clear()
            .env("HOME", &temp_dir)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default());
        if let Some(value) = hidden_env {
            command.env("TODO_CURATOR_HIDDEN", value);
        }
        String::from_utf8(command.output().unwrap().stdout).unwrap()
    };

    let cases: [(&[&str], Option<&str>, bool); 5] = [
        (&[], None, false),
        (&["--hidden"], None, true),
        (&["-."], None, true),
        (&[], Some("true"), true),
        (&[], Some("false"), false),
    ];
    for subcommand in [
        &["check-invalid"][..],
        &["search-ref", "github.com/owner/repo#7"][..],
    ] {
        for (flags, hidden_env, expect_hidden) in cases {
            let stdout = run(&[subcommand, flags].concat(), hidden_env);
            let context = format!("{subcommand:?} {flags:?} {hidden_env:?}:\n{stdout}");
            assert!(stdout.contains("visible.rs"), "{context}");
            assert_eq!(stdout.contains(".hidden.rs"), expect_hidden, "{context}");
            assert_eq!(stdout.contains("workflow.yml"), expect_hidden, "{context}");
            assert!(!stdout.contains("hook"), "{context}");
            assert!(!stdout.contains("internal"), "{context}");
            assert!(!stdout.contains("ignored"), "{context}");
        }
    }

    let _ = fs::remove_dir_all(&temp_dir);
}
