use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use colored::Colorize;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process;
use todo_curator::search::{search_refs_with_exclude_file_regexes, Context};
use todo_curator::todo::{TodoExtractor, TodoReference, TodoReferenceKind};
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

fn effective_exclude_file_regexes(custom: Option<&str>, defaults: bool) -> Result<Vec<Regex>> {
    let mut patterns = Vec::new();
    if defaults {
        patterns.push(Regex::new(DEFAULT_EXCLUDE_FILE_REGEX)?);
    }
    if let Some(custom) = custom.filter(|pattern| !pattern.trim().is_empty()) {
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
        help = "Additional regex pattern for files to exclude from linting"
    )]
    exclude_file_regex: Option<String>,

    #[arg(
        long,
        env = "TODO_CURATOR_EXCLUDE_FILE_DEFAULTS",
        default_value_t = true,
        action = clap::ArgAction::Set,
        help = "Enable default file exclusions"
    )]
    exclude_file_defaults: bool,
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

    #[command(about = "Run all checks (check-closed + check-invalid)")]
    CheckAll {
        #[command(flatten)]
        args: Args,
    },

    #[command(about = "Check for TODO comments that should be removed when current MR closes")]
    CheckMrTodos {
        #[command(flatten)]
        args: Args,
    },

    #[command(
        alias = "simplify-url",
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
        alias = "expand-ref",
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
            help = "Additional regex pattern for files to exclude from the search"
        )]
        exclude_file_regex: Option<String>,

        #[arg(
            long,
            env = "TODO_CURATOR_EXCLUDE_FILE_DEFAULTS",
            default_value_t = true,
            action = clap::ArgAction::Set,
            help = "Enable default file exclusions"
        )]
        exclude_file_defaults: bool,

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
    MrTodos,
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
                exclude_file_regex.as_deref(),
                exclude_file_defaults,
                context,
            );
            return Ok(());
        }
        Commands::CheckClosed { args } => (CheckKind::Closed, args),
        Commands::CheckInvalid { args } => (CheckKind::Invalid, args),
        Commands::CheckAll { args } => (CheckKind::All, args),
        Commands::CheckMrTodos { args } => (CheckKind::MrTodos, args),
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
        CheckKind::MrTodos => run_check_mr_todos(args, &project_detection).await,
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
    exclude_file_regex: Option<&str>,
    exclude_file_defaults: bool,
    context: Context,
) -> ! {
    let project_detection = StatusChecker::detect_project(path);
    let result = match effective_exclude_file_regexes(exclude_file_regex, exclude_file_defaults)
        .and_then(|exclude_file_regexes| {
            search_refs_with_exclude_file_regexes(
                path,
                references,
                &project_detection,
                exclude_file_regexes,
                context,
            )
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
    let exclude_file_regexes = effective_exclude_file_regexes(
        args.exclude_file_regex.as_deref(),
        args.exclude_file_defaults,
    )?;
    let extraction = TodoExtractor::with_exclude_file_regexes(exclude_file_regexes)
        .extract_from_directory(&args.path)?;
    let result = check_closed_from_extraction(&extraction, project_detection, &checker).await?;
    output_and_exit(&result, args.format, args.output)
}

fn run_check_invalid(args: Args, project_detection: &ProjectDetection) -> Result<()> {
    let exclude_file_regexes = effective_exclude_file_regexes(
        args.exclude_file_regex.as_deref(),
        args.exclude_file_defaults,
    )?;
    let extraction = TodoExtractor::with_exclude_file_regexes(exclude_file_regexes)
        .extract_from_directory(&args.path)?;
    let result = check_invalid_from_extraction(&extraction, project_detection)?;
    output_and_exit(&result, args.format, args.output)
}

async fn run_check_all(args: Args, project_detection: &ProjectDetection) -> Result<()> {
    let checker = authenticated_checker().await?;
    let exclude_file_regexes = effective_exclude_file_regexes(
        args.exclude_file_regex.as_deref(),
        args.exclude_file_defaults,
    )?;
    let extraction = TodoExtractor::with_exclude_file_regexes(exclude_file_regexes)
        .extract_from_directory(&args.path)?;
    let mut closed_result =
        check_closed_from_extraction(&extraction, project_detection, &checker).await?;
    let invalid_result = check_invalid_from_extraction(&extraction, project_detection)?;
    closed_result
        .lint_violations
        .extend(invalid_result.lint_violations);

    // Also run MR check (best-effort: skip if not in MR context)
    let mr_issues: Vec<MergeRequestItem> =
        find_mr_todos(&extraction.references, project_detection, &checker)
            .await
            .unwrap_or_default();

    if closed_result.has_errors() || !mr_issues.is_empty() {
        closed_result.status = "failure".to_string();
    }

    if let Some(ref p) = args.output {
        let mut file = File::create(p)?;
        print_output(&mut file, &closed_result, args.format)?;
        print_mr_text_output(&mut file, &mr_issues, args.format)?;
    } else {
        let mut stdout = io::stdout();
        print_output(&mut stdout, &closed_result, args.format)?;
        print_mr_text_output(&mut stdout, &mr_issues, args.format)?;
    }

    if closed_result.has_errors() || !mr_issues.is_empty() {
        process::exit(1);
    }
    Ok(())
}

async fn run_check_mr_todos(args: Args, project_detection: &ProjectDetection) -> Result<()> {
    let checker = authenticated_checker().await?;
    let exclude_file_regexes = effective_exclude_file_regexes(
        args.exclude_file_regex.as_deref(),
        args.exclude_file_defaults,
    )?;
    let extraction = TodoExtractor::with_exclude_file_regexes(exclude_file_regexes)
        .extract_from_directory(&args.path)?;
    check_mr_todos(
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

/// JSON output format for MR TODO check results
#[derive(Debug, Serialize, Deserialize)]
struct MrTodosOutput {
    items: Vec<MergeRequestItem>,
    status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum MergeRequestItem {
    ClosingIssue {
        issue_number: u32,
        references: Vec<TodoReference>,
    },
    SelfReference {
        references: Vec<TodoReference>,
    },
}

impl MergeRequestItem {
    fn references(&self) -> &[TodoReference] {
        match self {
            Self::ClosingIssue { references, .. } | Self::SelfReference { references } => {
                references
            }
        }
    }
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

fn write_source_line<W: Write>(writer: &mut W, reference: &TodoReference) -> Result<()> {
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

async fn find_mr_todos(
    references: &std::collections::HashSet<TodoReference>,
    project_detection: &ProjectDetection,
    checker: &StatusChecker,
) -> Result<Vec<MergeRequestItem>> {
    match project_detection {
        ProjectDetection::GitLab(project) => {
            let Some(mr) = checker.get_current_mr(project).await? else {
                return Ok(Vec::new());
            };
            let current = CurrentMr::GitLab {
                project: project.clone(),
                iid: mr.iid,
            };
            Ok(match_mr_todos(
                references,
                &mr.closing_issues,
                Some(&current),
            ))
        }
        ProjectDetection::GitHub(repo) => {
            let Some(number) = StatusChecker::current_github_pr_number() else {
                return Ok(Vec::new());
            };
            let Some(pr) = checker.get_github_pr(repo, number).await? else {
                return Ok(Vec::new());
            };
            let current = CurrentMr::GitHub {
                repo: repo.clone(),
                number: pr.iid,
            };
            Ok(match_mr_todos(
                references,
                &pr.closing_issues,
                Some(&current),
            ))
        }
        ProjectDetection::None => {
            anyhow::bail!(
                "Could not detect project. Set CI_PROJECT_PATH or GITLAB_PROJECT environment variable."
            )
        }
    }
}

enum CurrentMr {
    GitLab { project: String, iid: u32 },
    GitHub { repo: String, number: u32 },
}

impl CurrentMr {
    fn is_referenced_by(&self, kind: &TodoReferenceKind) -> bool {
        match (self, kind) {
            (
                Self::GitLab { project, iid },
                TodoReferenceKind::GitLabMr {
                    project: ref_project,
                    number,
                },
            ) => number == iid && ref_project.as_ref().is_none_or(|p| p == project),
            (
                Self::GitHub { repo, number },
                TodoReferenceKind::GitHubPr {
                    repo: ref_repo,
                    number: ref_number,
                },
            ) => ref_number == number && ref_repo.eq_ignore_ascii_case(repo),
            (
                Self::GitHub { repo, number },
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: ref_repo,
                    number: ref_number,
                },
            ) => {
                ref_number == number
                    && ref_repo
                        .as_ref()
                        .is_none_or(|r| r.eq_ignore_ascii_case(repo))
            }
            (
                Self::GitHub { repo, number },
                TodoReferenceKind::AmbiguousIssueOrPr {
                    project,
                    number: ref_number,
                },
            ) => {
                ref_number == number
                    && project
                        .as_ref()
                        .is_none_or(|p| p.eq_ignore_ascii_case(repo))
            }
            _ => false,
        }
    }

    fn closes(&self, kind: &TodoReferenceKind, issue: u32) -> bool {
        match (self, kind) {
            (
                Self::GitLab { project, .. },
                TodoReferenceKind::GitLabIssue {
                    project: ref_project,
                    number,
                },
            ) => *number == issue && ref_project.as_ref().is_none_or(|p| p == project),
            (
                Self::GitHub { repo, .. },
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: ref_repo,
                    number,
                },
            ) => {
                *number == issue
                    && ref_repo
                        .as_ref()
                        .is_none_or(|r| r.eq_ignore_ascii_case(repo))
            }
            (
                Self::GitHub { repo, .. },
                TodoReferenceKind::AmbiguousIssueOrPr { project, number },
            ) => {
                *number == issue
                    && project
                        .as_ref()
                        .is_none_or(|p| p.eq_ignore_ascii_case(repo))
            }
            (
                Self::GitLab {
                    project: current, ..
                },
                TodoReferenceKind::AmbiguousIssueOrPr { project, number },
            ) => *number == issue && project.as_ref().is_none_or(|p| p == current),
            _ => false,
        }
    }
}

fn match_mr_todos(
    references: &std::collections::HashSet<TodoReference>,
    closing_issues: &[u32],
    current_mr: Option<&CurrentMr>,
) -> Vec<MergeRequestItem> {
    let mut items = Vec::new();
    let Some(current) = current_mr else {
        return items;
    };
    for &issue_num in closing_issues {
        let matching_refs: Vec<_> = references
            .iter()
            .filter(|r| current.closes(&r.kind, issue_num))
            .cloned()
            .collect();

        if !matching_refs.is_empty() {
            items.push(MergeRequestItem::ClosingIssue {
                issue_number: issue_num,
                references: matching_refs,
            });
        }
    }

    {
        let self_refs: Vec<_> = references
            .iter()
            .filter(|r| current.is_referenced_by(&r.kind))
            .cloned()
            .collect();
        if !self_refs.is_empty() {
            items.push(MergeRequestItem::SelfReference {
                references: self_refs,
            });
        }
    }

    items
}

fn print_mr_text_output<W: Write + ?Sized>(
    writer: &mut W,
    mr_issues: &[MergeRequestItem],
    format: OutputFormat,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let mr_output = MrTodosOutput {
                items: mr_issues.to_vec(),
                status: if mr_issues.is_empty() {
                    "success".to_string()
                } else {
                    "failure".to_string()
                },
            };
            let json = serde_json::to_string_pretty(&mr_output)?;
            writeln!(writer, "{json}")?;
        }
        OutputFormat::Text => {
            if mr_issues.is_empty() {
                writeln!(
                    writer,
                    "{}",
                    "No TODOs reference issues closed by this MR.".green()
                )?;
            } else {
                writeln!(
                    writer,
                    "{}",
                    "TODO comments that will be closed by this MR:"
                        .yellow()
                        .bold()
                )?;
                for item in mr_issues {
                    match item {
                        MergeRequestItem::ClosingIssue {
                            issue_number,
                            references,
                        } => writeln!(
                            writer,
                            "{}: {} reference(s) found",
                            format!("#{issue_number}").yellow(),
                            references.len()
                        )?,
                        MergeRequestItem::SelfReference { references } => {
                            for reference in references {
                                writeln!(
                                    writer,
                                    "{}: references this MR itself",
                                    reference.display().yellow()
                                )?;
                                write_location(writer, reference)?;
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

async fn check_mr_todos(
    references: &std::collections::HashSet<TodoReference>,
    format: OutputFormat,
    output_path: Option<PathBuf>,
    project_detection: &ProjectDetection,
    checker: &StatusChecker,
) -> Result<()> {
    let mr_issues = find_mr_todos(references, project_detection, checker).await?;

    let mut output: Box<dyn Write> = if let Some(path) = output_path {
        Box::new(File::create(path)?)
    } else {
        Box::new(io::stdout())
    };

    print_mr_text_output(&mut *output, &mr_issues, format)?;

    if !mr_issues.is_empty() {
        process::exit(1);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::ffi::OsString;

    #[test]
    fn effective_exclusions_compile_separately_and_validate_custom_regex() {
        let patterns = effective_exclude_file_regexes(Some(r"(?i)^custom\.rs$"), true).unwrap();
        assert_eq!(patterns.len(), 2);
        assert!(patterns[0].is_match("nested/CHANGELOG.md"));
        assert!(!patterns[0].is_match("changelog.md"));
        assert!(patterns[1].is_match("CUSTOM.rs"));
        assert!(effective_exclude_file_regexes(Some("  "), false)
            .unwrap()
            .is_empty());
        for defaults in [true, false] {
            let error = effective_exclude_file_regexes(Some("("), defaults).unwrap_err();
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

    fn local_mr_ref(number: u32) -> TodoReference {
        TodoReference::new(
            TodoReferenceKind::GitLabMr {
                project: None,
                number,
            },
            &format!("// TODO(!{number}): remove"),
            "src/lib.rs",
            1,
            &format!("!{number}"),
            None,
        )
    }

    #[test]
    fn todo_referencing_the_current_mr_is_reported() {
        let references: HashSet<_> = [local_mr_ref(685), local_mr_ref(686)].into();

        let current = CurrentMr::GitLab {
            project: "group/proj".to_string(),
            iid: 685,
        };
        let found = match_mr_todos(&references, &[], Some(&current));

        let reported: Vec<_> = found
            .iter()
            .flat_map(|item| item.references())
            .map(|r| r.original_reference.as_str())
            .collect();
        assert_eq!(reported, ["!685"]);
    }

    fn github_ref(kind: TodoReferenceKind, original: &str) -> TodoReference {
        TodoReference::new(kind, "// TODO: remove", "src/lib.rs", 1, original, None)
    }

    #[test]
    fn todo_referencing_the_current_github_pr_is_reported() {
        let repo = "rigetti/proj".to_string();
        let references: HashSet<_> = [
            github_ref(
                TodoReferenceKind::GitHubPr {
                    repo: repo.clone(),
                    number: 12,
                },
                "rigetti/proj#12",
            ),
            github_ref(
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: None,
                    number: 12,
                },
                "#12",
            ),
            github_ref(
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: Some(repo.clone()),
                    number: 12,
                },
                "rigetti/proj#12 (shorthand)",
            ),
            github_ref(
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: None,
                    number: 13,
                },
                "#13",
            ),
            github_ref(
                TodoReferenceKind::GitHubPr {
                    repo: "rigetti/other".to_string(),
                    number: 12,
                },
                "rigetti/other#12",
            ),
        ]
        .into();

        let current = CurrentMr::GitHub { repo, number: 12 };
        let found = match_mr_todos(&references, &[], Some(&current));

        let mut reported: Vec<_> = found
            .iter()
            .flat_map(|item| item.references())
            .map(|r| r.original_reference.as_str())
            .collect();
        reported.sort_unstable();
        assert_eq!(
            reported,
            ["#12", "rigetti/proj#12", "rigetti/proj#12 (shorthand)"]
        );
    }

    #[test]
    fn todo_referencing_an_issue_closed_by_the_github_pr_is_reported() {
        let repo = "rigetti/proj".to_string();
        let references: HashSet<_> = [
            github_ref(
                TodoReferenceKind::AmbiguousIssueOrPr {
                    project: None,
                    number: 5,
                },
                "#5",
            ),
            github_ref(
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: Some("rigetti/other".to_string()),
                    number: 5,
                },
                "rigetti/other#5",
            ),
            github_ref(
                TodoReferenceKind::GitHubIssueOrPr {
                    repo: None,
                    number: 6,
                },
                "#6",
            ),
        ]
        .into();

        let current = CurrentMr::GitHub { repo, number: 12 };
        let found = match_mr_todos(&references, &[5], Some(&current));

        assert_eq!(found.len(), 1);
        assert!(matches!(
            &found[0],
            MergeRequestItem::ClosingIssue { issue_number: 5, references }
                if references.len() == 1 && references[0].original_reference == "#5"
        ));
    }

    #[test]
    fn ambiguous_issue_scope_matches_only_the_current_project() {
        let same = TodoReferenceKind::AmbiguousIssueOrPr {
            project: Some("group/project".into()),
            number: 5,
        };
        let other = TodoReferenceKind::AmbiguousIssueOrPr {
            project: Some("group/other".into()),
            number: 5,
        };
        let github = CurrentMr::GitHub {
            repo: "Group/Project".into(),
            number: 5,
        };
        let gitlab = CurrentMr::GitLab {
            project: "group/project".into(),
            iid: 10,
        };
        assert!(github.closes(&same, 5));
        assert!(github.is_referenced_by(&same));
        assert!(!github.closes(&other, 5));
        assert!(!github.is_referenced_by(&other));
        assert!(gitlab.closes(&same, 5));
        assert!(!gitlab.closes(&other, 5));
        assert!(!gitlab.is_referenced_by(&same));
        assert!(gitlab.closes(
            &TodoReferenceKind::GitLabIssue {
                project: Some("group/project".into()),
                number: 5
            },
            5
        ));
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
