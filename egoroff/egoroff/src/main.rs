use clap::{Command, command, crate_name};
use std::process::ExitCode;

mod cli;

#[cfg(target_os = "linux")]
use mimalloc::MiMalloc;

#[cfg(target_os = "linux")]
#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = command!(crate_name!())
        .version(clap::crate_version!())
        .about(clap::crate_description!())
        .subcommand(Command::new(cli::VERSION_SUBCOMMAND).about(cli::VERSION_DESCRIPTION))
        .subcommand(Command::new(cli::SERVER_SUBCOMMAND).about(cli::SERVER_DESCRIPTION))
        .subcommand(cli::reindex::command())
        .arg_required_else_help(true)
        .disable_version_flag(true);

    let matches = cli.get_matches();

    match matches.subcommand() {
        Some((cli::VERSION_SUBCOMMAND, _)) => cli::version::run(),
        Some((cli::SERVER_SUBCOMMAND, args)) => cli::server::run(args).await,
        Some((cli::reindex::SUBCOMMAND, args)) => return cli::reindex::run(args).await,
        _ => {}
    }
    ExitCode::SUCCESS
}
