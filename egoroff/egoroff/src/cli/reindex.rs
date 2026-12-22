use std::process::ExitCode;

use clap::{
    Arg, ArgMatches, Command,
    builder::{PossibleValuesParser, TypedValueParser},
};
use kernel::search::SearchScope;

pub const SUBCOMMAND: &str = "reindex";

const SOURCES: [(&str, SearchScope); 6] = [
    ("blog", SearchScope::Blog),
    ("apache", SearchScope::Apache),
    ("downloads", SearchScope::Downloads),
    ("pages", SearchScope::Pages),
    ("static", SearchScope::Static),
    ("bootstrap", SearchScope::Bootstrap),
];

pub fn command() -> Command {
    Command::new(SUBCOMMAND)
        .about("Rebuild the site search index")
        .arg(
            Arg::new("source")
                .long("source")
                .value_parser(PossibleValuesParser::new(SOURCES.map(|(name, _)| name)).try_map(
                    |value| {
                        SOURCES
                            .into_iter()
                            .find_map(|(name, scope)| (name == value).then_some(scope))
                            .ok_or("unsupported search source")
                    },
                ))
                .help("Refresh one source, static (Apache and pages), or bootstrap (blog and downloads). Defaults to all sources"),
        )
}

pub async fn run(matches: &ArgMatches) -> ExitCode {
    let scope = matches
        .get_one::<SearchScope>("source")
        .copied()
        .unwrap_or(SearchScope::All);
    match server::reindex(scope).await {
        Ok(server::ReindexOutcome::Updated(report)) => {
            println!(
                "Search index updated ({} changed, {} removed, {} unchanged, ready: {})",
                report.changed, report.removed, report.unchanged, report.ready
            );
            ExitCode::SUCCESS
        }
        Ok(server::ReindexOutcome::Current) => {
            let message = match scope {
                SearchScope::Downloads => "Download search inventory is already current",
                SearchScope::Static => "Apache and public page search sources are already current",
                _ => "Blog and download search sources are already current",
            };
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Search index refresh failed: {error:#}");
            ExitCode::FAILURE
        }
    }
}
