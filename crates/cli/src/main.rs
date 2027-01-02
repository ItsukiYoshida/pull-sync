use std::{
    env,
    error::Error,
    path::{Path, PathBuf},
    process::ExitCode,
};

use clap::{
    CommandFactory, Parser, Subcommand, builder::NonEmptyStringValueParser, error::ErrorKind,
};
use pull_sync_application::{self as application, MirrorProcesses, Started, Updater};
use pull_sync_domain::{Mirror, MirrorPath, Remote};
use pull_sync_infrastructure::{
    FlockClaims, GitHubUpdater, LOOP_COMMAND, OsProcesses, Rsync, resolve,
};

const LOG: &str = ".local/state/pull-sync/pull-sync.log";
const LOCKS: &str = ".local/state/pull-sync";
const CONFIG: &str = ".config/pull-sync/config.toml";

/// Mirror a directory below ~ from a remote machine every 5 seconds.
///
/// Pulls ~/PATH on the remote into ~/PATH here with rsync over SSH, in the background. Remote
/// changes overwrite local ones; local files missing on the remote are kept, and node_modules is
/// skipped. Without PATH, lists the running mirrors.
///
/// Symlinks in PATH are resolved first. While a directory inside of PATH has a mirror of its own,
/// the mirror of PATH leaves it out.
#[derive(Parser)]
#[command(version, after_help = EXAMPLES)]
struct Cli {
    /// Directory to mirror; must be below ~
    #[arg(value_parser = NonEmptyStringValueParser::new())]
    path: Option<String>,

    /// Stop mirroring PATH
    #[arg(short, long, requires = "path")]
    stop: bool,

    /// SSH destination to pull from, such as user@host
    #[arg(short, long, env = "PULL_SYNC_REMOTE")]
    remote: Option<String>,

    #[command(subcommand)]
    command: Option<Internal>,
}

#[derive(Subcommand)]
enum Internal {
    #[command(name = LOOP_COMMAND, hide = true, disable_help_flag = true)]
    Loop {
        remote: Remote,
        #[arg(allow_hyphen_values = true)]
        path: MirrorPath,
    },
}

const EXAMPLES: &str = "\
Examples:
  pull-sync -r me@host ~/repos/app   start mirroring ~/repos/app
  pull-sync                          list the running mirrors
  pull-sync -s ~/repos/app           stop mirroring ~/repos/app
  pull-sync help                     show this help

Config (~/.config/pull-sync/config.toml):
  auto-update = true                 running mirrors install new releases with gh, checking
                                     hourly, and continue as them (default: false)

Mirrors do not survive a reboot. Their errors go to ~/.local/state/pull-sync/pull-sync.log.";

fn main() -> ExitCode {
    run(Cli::parse()).unwrap_or_else(|error| {
        eprintln!("pull-sync: {error}");
        ExitCode::FAILURE
    })
}

fn run(cli: Cli) -> Result<ExitCode, Box<dyn Error>> {
    let home = env::var("HOME").map_err(|error| format!("HOME: {error}"))?;
    let home = resolve(Path::new("/"), &home)?;
    let syncer = Rsync { home: home.clone() };
    let claims = FlockClaims {
        root: home.join(LOCKS),
    };
    let updater = GitHubUpdater::new(syncer.home.join(CONFIG))?;
    if let Some(Internal::Loop { remote, path }) = cli.command {
        let current = env!("CARGO_PKG_VERSION").parse()?;
        application::run(
            &syncer,
            &claims,
            &updater,
            current,
            &Mirror { remote, path },
        );
    }
    let processes = OsProcesses {
        home: home.clone(),
        log: home.join(LOG),
    };

    let Some(path) = cli.path else {
        for running in processes.list()? {
            let Mirror { remote, path } = running.mirror;
            println!("{}  {path}  {remote}", running.pid);
        }
        return Ok(ExitCode::SUCCESS);
    };
    let dir = resolve(&env::current_dir()?, &path)?;
    let path = MirrorPath::new(&utf8(home)?, &utf8(dir)?).unwrap_or_else(|error| usage(error));

    if cli.stop {
        if !application::stop(&claims, &processes, &path)? {
            return Err(format!("not running: {path}").into());
        }
        println!("stopped: {path}");
        return Ok(ExitCode::SUCCESS);
    }

    let remote = cli
        .remote
        .unwrap_or_else(|| usage("set --remote or PULL_SYNC_REMOTE to the SSH destination"))
        .parse()
        .unwrap_or_else(|error| usage(error));
    // A mistake in the config should fail here, not in a log.
    updater.enabled()?;
    let mirror = Mirror { remote, path };
    match application::start(&syncer, &claims, &processes, &mirror)? {
        Started::New(pid) => println!("started: {} (PID {pid}, log ~/{LOG})", mirror.path),
        Started::Already(running) => println!(
            "already running: {} from {} (PID {})",
            mirror.path, running.mirror.remote, running.pid
        ),
    }
    Ok(ExitCode::SUCCESS)
}

fn usage(message: impl std::fmt::Display) -> ! {
    Cli::command()
        .error(ErrorKind::ValueValidation, message)
        .exit()
}

fn utf8(path: PathBuf) -> Result<String, Box<dyn Error>> {
    path.into_os_string()
        .into_string()
        .map_err(|path| format!("not UTF-8: {}", path.display()).into())
}
