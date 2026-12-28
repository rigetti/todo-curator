mod change_request_todos;

use anyhow::Result;
use change_request_todos::{
    check_change_request_todos, find_change_request_todos, print_change_request_text_output,
    ChangeRequestItem,
};
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use colored::Colorize;
use regex::Regex;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process;
use todo_curator::search::{search_refs_with_extractor, Context};
use todo_curator::todo::{TodoExtractor, TodoReference};
use todo_curator::{
    check_closed_from_extraction, check_invalid_from_extraction, checker::ProjectDetection,
    checker::StatusChecker, CheckOutput,
};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputFormat {
    Text,
    Json,
}

const DEFAULT_EXCLUDE_FILE_REGEX: &str =
    r"\.lock$|^(relint.*\.ya?ml|mermaid.*\.js)$|(^|/)CHANGELOG\.md$";

fn effective_exclude_file_regexes(custom: &[String], defaults: bool) -> Result<Vec<Regex>> {
    let mut patterns = Vec::new();
    if defaults {
        patterns.push(Regex::new(DEFAULT_EXCLUDE_FILE_REGEX)?);
    }
    for custom in custom.iter().filter(|pattern| !pattern.trim().is_empty()) {
        patterns.push(Regex::new(custom).map_err(|error| {
            anyhow::anyhow!("Invalid --exclude-file-regex value '{custom}': {error}")
        })?);
    }
    Ok(patterns)
}

#[derive(Parser)]
#[command(name = "todo-curator")]
#[command(about = "Check TODO comments against issue/MR status", long_about = None)]
#[command(version)]
#[command(arg_required_else_help = true)]
struct Cli {
    /// Print the usage spec (<https://usage.jdx.dev>) for this CLI and exit
    #[arg(long, hide = true)]
    usage_spec: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(clap::Args)]
struct Args {
    #[arg(short, long, default_value = ".", env = "TODO_CURATOR_PATH")]
    path: PathBuf,

    #[arg(
        long,
        value_enum,
        default_value = "text",
        env = "TODO_CURATOR_FORMAT",
        help = "Output format"
    )]
    format: OutputFormat,

    #[arg(
        short,
        long,
        env = "TODO_CURATOR_OUTPUT",
        help = "Output file (default: stdout)"
    )]
    output: Option<PathBuf>,

    #[arg(
        long,
        env = "TODO_CURATOR_EXCLUDE_FILE_REGEX",
        help = "Additional regex pattern for files to exclude from linting (repeatable)"
    )]
    exclude_file_regex: Vec<String>,

    #[arg(
        long,
        env = "TODO_CURATOR_EXCLUDE_FILE_DEFAULTS",
        default_value_t = true,
        action = clap::ArgAction::Set,
        help = "Enable default file exclusions"
    )]
    exclude_file_defaults: bool,

    #[arg(
        short = '.',
        long,
        env = "TODO_CURATOR_HIDDEN",
        help = "Search hidden files and directories, except .git and .jj"
    )]
    hidden: bool,
}

#[derive(Subcommand)]
enum Commands {
    #[command(about = "Check for TODO comments referencing closed issues or MRs")]
    CheckClosed {
        #[command(flatten)]
        args: Args,
    },

    #[command(about = "Check for improperly-formatted TODO comments")]
    CheckInvalid {
        #[command(flatten)]
        args: Args,
    },

    #[command(about = "Run all checks")]
    CheckAll {
        #[command(flatten)]
        args: Args,
    },

    #[command(
        name = "check-closed-by-current",
        visible_aliases = ["check-mr-todos", "check-pr-todos", "check-change-request-closes", "check-closed-by-mr", "check-closed-by-pr"],
        about = "Check for TODO comments that should be removed when current MR closes"
    )]
    CheckClosedByCurrent {
        #[command(flatten)]
        args: Args,
    },

    #[command(
        visible_alias = "simplify-url",
        about = "Print the simplified form of each URL, as suggested by check-invalid",
        long_about = "Print the simplified form of each URL, as suggested by check-invalid.\n\n\
            URLs with no simplification are printed unchanged.\n\
            URLs that are not recognized references are reported on stderr, and the exit code is the number of failures."
    )]
    SimplifyUrls {
        #[arg(
            short,
            long,
            default_value = ".",
            env = "TODO_CURATOR_PATH",
            help = "Path used to detect the current project"
        )]
        path: PathBuf,

        #[arg(required = true, value_name = "URLS")]
        urls: Vec<String>,
    },

    #[command(
        visible_alias = "expand-ref",
        about = "Print the full URL of each reference, the inverse of simplify-urls",
        long_about = "Print the full URL of each reference, the inverse of simplify-urls.\n\n\
            `#N` and `owner/repo#N` use the detected GitHub or GitLab forge; local `!N` and `&N` require a GitLab project.\n\
            References that cannot be resolved are reported on stderr, and the exit code is the number of failures."
    )]
    ExpandRefs {
        #[arg(
            short,
            long,
            default_value = ".",
            env = "TODO_CURATOR_PATH",
            help = "Path used to detect the current project"
        )]
        path: PathBuf,

        #[arg(required = true, value_name = "REFS")]
        references: Vec<String>,
    },

    #[command(
        about = "Print the TODO lines that reference any of the given items, in any spelling",
        long_about = "Print the TODO lines that reference any of the given items, in any spelling.\n\n\
            Output is like `grep -r`: `path:line:text` for matches and `path-line-text` for context.\n\
            `#N` and `owner/repo#N` use the detected GitHub or GitLab forge; local `!N` and `&N` require a GitLab project.\n\
            Exit code: 0 if any line matched, 1 if none did, 2 on an error or an unresolvable reference."
    )]
    SearchRef {
        #[arg(
            short,
            long,
            default_value = ".",
            env = "TODO_CURATOR_PATH",
            help = "Path to search, also used to detect the current project"
        )]
        path: PathBuf,

        #[arg(
            long,
            env = "TODO_CURATOR_EXCLUDE_FILE_REGEX",
            help = "Additional regex pattern for files to exclude from the search (repeatable)"
        )]
        exclude_file_regex: Vec<String>,

        #[arg(
            long,
            env = "TODO_CURATOR_EXCLUDE_FILE_DEFAULTS",
            default_value_t = true,
            action = clap::ArgAction::Set,
            help = "Enable default file exclusions"
        )]
        exclude_file_defaults: bool,

        #[arg(
            short = '.',
            long,
            env = "TODO_CURATOR_HIDDEN",
            help = "Search hidden files and directories, except .git and .jj"
        )]
        hidden: bool,

        #[arg(
            short = 'A',
            long,
            value_name = "NUM",
            help = "Print NUM lines of context after each match"
        )]
        after_context: Option<usize>,

        #[arg(
            short = 'B',
            long,
            value_name = "NUM",
            help = "Print NUM lines of context before each match"
        )]
        before_context: Option<usize>,

        #[arg(
            short = 'C',
            long,
            value_name = "NUM",
            help = "Print NUM lines of context around each match"
        )]
        context: Option<usize>,

        #[arg(required = true, value_name = "REFS")]
        references: Vec<String>,
    },

    #[command(about = "Validate that both GitHub and GitLab clients initialize")]
    ValidateAuth,
}

/// The subcommands that scan a directory for TODOs.
#[derive(Debug, Clone, Copy)]
enum CheckKind {
    Closed,
    Invalid,
    All,
    ChangeRequestTodos,
}

fn default_log_level(ci: Option<std::ffi::OsString>) -> LevelFilter {
    if ci.is_some_and(|value| !value.is_empty()) {
        LevelFilter::INFO
    } else {
        LevelFilter::WARN
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    // Logs go to stderr so stdout carries only the check output (e.g. JSON).
    // The level comes from RUST_LOG, defaulting to INFO if CI is non-empty and WARN otherwise.
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(
            EnvFilter::builder()
                .with_default_directive(default_log_level(std::env::var_os("CI")).into())
                .from_env_lossy(),
        )
        .init();

    if cli.usage_spec {
        clap_usage::generate(&mut Cli::command(), "todo-curator", &mut io::stdout());
        return Ok(());
    }
    let command = cli
        .command
        .expect("clap requires a subcommand unless --usage-spec is given");

    let (kind, args) = match command {
        Commands::ValidateAuth => {
            StatusChecker::validate_auth().await?;
            println!("Authentication validated for GitHub and GitLab.");
            return Ok(());
        }
        Commands::SimplifyUrls { path, urls } => {
            run_simplify_url(&path, &urls);
            return Ok(());
        }
        Commands::ExpandRefs { path, references } => {
            run_expand_refs(&path, &references);
            return Ok(());
        }
        Commands::SearchRef {
            path,
            exclude_file_regex,
            exclude_file_defaults,
            hidden,
            after_context,
            before_context,
            context,
            references,
        } => {
            let context = Context {
                before: before_context.or(context).unwrap_or(0),
                after: after_context.or(context).unwrap_or(0),
            };
            run_search_ref(
                &path,
                &references,
                &exclude_file_regex,
                exclude_file_defaults,
                hidden,
                context,
            );
            return Ok(());
        }
        Commands::CheckClosed { args } => (CheckKind::Closed, args),
        Commands::CheckInvalid { args } => (CheckKind::Invalid, args),
        Commands::CheckAll { args } => (CheckKind::All, args),
        Commands::CheckClosedByCurrent { args } => (CheckKind::ChangeRequestTodos, args),
    };

    let project_detection = StatusChecker::detect_project(&args.path);
    match &project_detection {
        ProjectDetection::GitLab(project) => {
            tracing::debug!("Detected GitLab project: {project}");
        }
        ProjectDetection::GitHub(repo) => {
            tracing::debug!("Detected GitHub repo: {repo}");
        }
        ProjectDetection::None => {
            tracing::error!("No project detected!");
        }
    }

    match kind {
        CheckKind::Closed => run_check_closed(args, &project_detection).await,
        CheckKind::Invalid => run_check_invalid(args, &project_detection),
        CheckKind::All => run_check_all(args, &project_detection).await,
        CheckKind::ChangeRequestTodos => {
            run_check_change_request_todos(args, &project_detection).await
        }
    }
}

fn run_simplify_url(path: &std::path::Path, urls: &[String]) {
    let project_detection = StatusChecker::detect_project(path);
    let extractor = TodoExtractor::new();

    let (simplified, unrecognized) = extractor.simplify_urls(urls, &project_detection);

    if !unrecognized.is_empty() {
        for url in &unrecognized {
            eprintln!("error: not a recognized reference: {url:?}");
        }
    }

    for line in simplified {
        println!("{line}");
    }

    process::exit(unrecognized.len().try_into().unwrap_or(1));
}

fn run_expand_refs(path: &std::path::Path, references: &[String]) {
    let project_detection = StatusChecker::detect_project(path);
    let extractor = TodoExtractor::new();

    let (expanded, unresolved) = extractor.expand_refs(references, &project_detection);

    for reference in &unresolved {
        eprintln!("error: not a resolvable reference: {reference:?}");
    }

    for url in expanded {
        println!("{url}");
    }

    process::exit(unresolved.len().try_into().unwrap_or(1));
}

fn run_search_ref(
    path: &std::path::Path,
    references: &[String],
    exclude_file_regex: &[String],
    exclude_file_defaults: bool,
    hidden: bool,
    context: Context,
) -> ! {
    let project_detection = StatusChecker::detect_project(path);
    let result = match effective_exclude_file_regexes(exclude_file_regex, exclude_file_defaults)
        .and_then(|exclude_file_regexes| {
            let extractor = TodoExtractor::with_exclude_file_regexes(exclude_file_regexes)
                .include_hidden(hidden);
            search_refs_with_extractor(path, references, &project_detection, &extractor, context)
        }) {
        Ok(result) => result,
        Err(error) => {
            eprintln!("error: {error:#}");
            process::exit(2);
        }
    };

    for reference in &result.unresolved {
        eprintln!("error: not a resolvable reference: {reference:?}");
    }
    print!("{}", result.output);

    process::exit(if !result.unresolved.is_empty() {
        2
    } else if result.matched {
        0
    } else {
        1
    });
}

async fn authenticated_checker() -> Result<StatusChecker> {
    let checker = StatusChecker::new().await?;
    checker.check_auth()?;
    Ok(checker)
}

async fn run_check_closed(args: Args, project_detection: &ProjectDetection) -> Result<()> {
    let checker = authenticated_checker().await?;
    let exclude_file_regexes =
        effective_exclude_file_regexes(&args.exclude_file_regex, args.exclude_file_defaults)?;
    let extraction = TodoExtractor::with_exclude_file_regexes(exclude_file_regexes)
        .include_hidden(args.hidden)
        .extract_from_directory(&args.path)?;
    let result = check_closed_from_extraction(&extraction, project_detection, &checker).await?;
    output_and_exit(&result, args.format, args.output)
}

fn run_check_invalid(args: Args, project_detection: &ProjectDetection) -> Result<()> {
    let exclude_file_regexes =
        effective_exclude_file_regexes(&args.exclude_file_regex, args.exclude_file_defaults)?;
    let extraction = TodoExtractor::with_exclude_file_regexes(exclude_file_regexes)
        .include_hidden(args.hidden)
        .extract_from_directory(&args.path)?;
    let result = check_invalid_from_extraction(&extraction, project_detection)?;
    output_and_exit(&result, args.format, args.output)
}

async fn run_check_all(args: Args, project_detection: &ProjectDetection) -> Result<()> {
    let checker = authenticated_checker().await?;
    let exclude_file_regexes =
        effective_exclude_file_regexes(&args.exclude_file_regex, args.exclude_file_defaults)?;
    let extraction = TodoExtractor::with_exclude_file_regexes(exclude_file_regexes)
        .include_hidden(args.hidden)
        .extract_from_directory(&args.path)?;
    let mut closed_result =
        check_closed_from_extraction(&extraction, project_detection, &checker).await?;
    let invalid_result = check_invalid_from_extraction(&extraction, project_detection)?;
    closed_result
        .lint_violations
        .extend(invalid_result.lint_violations);

    let change_request_items: Vec<ChangeRequestItem> = match find_change_request_todos(
        &extraction.references,
        project_detection,
        &checker,
    )
    .await
    {
        Ok(items) => items,
        Err(error) => {
            tracing::warn!(
                "skipping the check for TODOs closed by the current change request: {error:#}"
            );
            Vec::new()
        }
    };

    if closed_result.has_errors() || !change_request_items.is_empty() {
        closed_result.status = "failure".to_string();
    }

    if let Some(ref p) = args.output {
        let mut file = File::create(p)?;
        print_output(&mut file, &closed_result, args.format)?;
        print_change_request_text_output(&mut file, &change_request_items, args.format)?;
    } else {
        let mut stdout = io::stdout();
        print_output(&mut stdout, &closed_result, args.format)?;
        print_change_request_text_output(&mut stdout, &change_request_items, args.format)?;
    }

    if closed_result.has_errors() || !change_request_items.is_empty() {
        process::exit(1);
    }
    Ok(())
}

async fn run_check_change_request_todos(
    args: Args,
    project_detection: &ProjectDetection,
) -> Result<()> {
    let checker = authenticated_checker().await?;
    let exclude_file_regexes =
        effective_exclude_file_regexes(&args.exclude_file_regex, args.exclude_file_defaults)?;
    let extraction = TodoExtractor::with_exclude_file_regexes(exclude_file_regexes)
        .include_hidden(args.hidden)
        .extract_from_directory(&args.path)?;
    check_change_request_todos(
        &extraction.references,
        args.format,
        args.output,
        project_detection,
        &checker,
    )
    .await
}

fn output_and_exit(
    result: &CheckOutput,
    format: OutputFormat,
    output_path: Option<PathBuf>,
) -> Result<()> {
    if let Some(path) = output_path {
        let mut file = File::create(path)?;
        print_output(&mut file, result, format)?;
    } else {
        let mut stdout = io::stdout();
        print_output(&mut stdout, result, format)?;
    }

    if result.has_errors() {
        process::exit(1);
    }
    Ok(())
}

fn print_output<W: Write>(
    writer: &mut W,
    output: &CheckOutput,
    format: OutputFormat,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            // Use serde to serialize the output
            let json = serde_json::to_string_pretty(output)?;
            writeln!(writer, "{json}")?;
        }
        OutputFormat::Text => {
            print_text_output(writer, output)?;
        }
    }
    Ok(())
}

fn write_location<W: Write + ?Sized>(writer: &mut W, reference: &TodoReference) -> Result<()> {
    writeln!(
        writer,
        "  {}:{}",
        reference.file_path().bold(),
        reference.line_number().to_string().bold()
    )?;
    Ok(())
}

fn write_source_line<W: Write + ?Sized>(writer: &mut W, reference: &TodoReference) -> Result<()> {
    let source = reference.source_line();
    if !source.is_empty() {
        writeln!(writer, "  {}", source.dimmed())?;
    }
    Ok(())
}

fn print_text_output<W: Write>(writer: &mut W, output: &CheckOutput) -> Result<()> {
    if !output.closed.is_empty() {
        writeln!(
            writer,
            "{}",
            "TODO comments referencing closed issues/MRs:".red().bold()
        )?;

        let mut grouped: BTreeMap<String, (&str, Vec<&todo_curator::checker::ClosedReference>)> =
            BTreeMap::new();
        for closed_ref in &output.closed {
            let key = closed_ref.reference.display();
            grouped
                .entry(key)
                .and_modify(|(_, refs)| refs.push(closed_ref))
                .or_insert_with(|| (closed_ref.title.as_str(), vec![closed_ref]));
        }

        for (reference_display, (title, refs)) in grouped {
            writeln!(writer, "{}: {}", reference_display.yellow(), title)?;
            for closed_ref in refs {
                write_location(writer, &closed_ref.reference)?;
                write_source_line(writer, &closed_ref.reference)?;
            }
        }
    }

    if !output.not_found.is_empty() {
        writeln!(
            writer,
            "\n{}",
            "TODO comments referencing non-existent or inaccessible issues/MRs:"
                .red()
                .bold()
        )?;
        for not_found_ref in &output.not_found {
            writeln!(
                writer,
                "{}: {}",
                not_found_ref.reference.display().yellow(),
                not_found_ref.error
            )?;
            write_location(writer, &not_found_ref.reference)?;
            write_source_line(writer, &not_found_ref.reference)?;
        }
    }

    if !output.warnings.is_empty() {
        writeln!(
            writer,
            "\n{}",
            "TODO references that can be shortened:".yellow().bold()
        )?;
        for warning in &output.warnings {
            writeln!(
                writer,
                "{} -> {}",
                warning.original.yellow(),
                warning.suggestion.green()
            )?;
            write_location(writer, &warning.reference)?;
        }
    }

    if !output.has_errors() {
        writeln!(writer, "{}", "All TODO references are valid.".green())?;
    }

    if !output.lint_violations.is_empty() {
        writeln!(writer, "\n{}", "Invalid TODO-like comments:".red().bold())?;
        writeln!(
            writer,
            "  {}",
            r"use `TODO (<ref>)`, where `<ref>` is `[repo]#<ticket>`, `<group>#<work-item>`, `[repo]!<merge-request>`, `[group]&<epic>`, or `performance`"
                .yellow()
        )?;
        for violation in &output.lint_violations {
            writeln!(
                writer,
                "  {}:{}",
                violation.file_path.bold(),
                violation.line_number.to_string().bold(),
            )?;
            writeln!(writer, "    {}", violation.source_line.dimmed())?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use todo_curator::todo::TodoReferenceKind;

    #[test]
    fn effective_exclusions_compile_separately_and_validate_custom_regex() {
        let patterns =
            effective_exclude_file_regexes(&[r"(?i)^custom\.rs$".to_string()], true).unwrap();
        assert_eq!(patterns.len(), 2);
        assert!(patterns[0].is_match("nested/CHANGELOG.md"));
        assert!(!patterns[0].is_match("changelog.md"));
        assert!(patterns[1].is_match("CUSTOM.rs"));
        assert!(effective_exclude_file_regexes(&["  ".to_string()], false)
            .unwrap()
            .is_empty());
        for defaults in [true, false] {
            let error = effective_exclude_file_regexes(&["(".to_string()], defaults).unwrap_err();
            assert!(error
                .to_string()
                .contains("Invalid --exclude-file-regex value '('"));
        }
    }

    #[test]
    fn default_log_level_is_info_when_ci_is_set() {
        assert_eq!(
            default_log_level(Some(OsString::from("true"))),
            LevelFilter::INFO
        );
    }

    #[test]
    fn default_log_level_is_warn_when_ci_is_empty() {
        assert_eq!(
            default_log_level(Some(OsString::from(""))),
            LevelFilter::WARN
        );
    }

    #[test]
    fn default_log_level_is_warn_when_ci_is_unset() {
        assert_eq!(default_log_level(None), LevelFilter::WARN);
    }

    fn github_ref(kind: TodoReferenceKind, original: &str) -> TodoReference {
        TodoReference::new(kind, "// TODO: remove", "src/lib.rs", 1, original, None)
    }

    #[test]
    fn closed_output_does_not_group_different_forges_together() {
        let output = CheckOutput::from_result(
            todo_curator::checker::CheckResult {
                closed: vec![
                    todo_curator::checker::ClosedReference {
                        reference: github_ref(
                            TodoReferenceKind::GitHubIssueOrPr {
                                repo: Some("owner/repo".into()),
                                number: 7,
                            },
                            "github.com/owner/repo#7",
                        ),
                        title: "GitHub issue".into(),
                    },
                    todo_curator::checker::ClosedReference {
                        reference: github_ref(
                            TodoReferenceKind::GitLabIssue {
                                project: Some("owner/repo".into()),
                                number: 7,
                            },
                            "gitlab.com/owner/repo#7",
                        ),
                        title: "GitLab issue".into(),
                    },
                ],
                not_found: Vec::new(),
            },
            Vec::new(),
        );
        let mut text = Vec::new();
        print_text_output(&mut text, &output).unwrap();
        let text = String::from_utf8(text).unwrap();
        assert!(text.contains("github.com/owner/repo#7: GitHub issue"));
        assert!(text.contains("gitlab.com/owner/repo#7: GitLab issue"));
    }
}
