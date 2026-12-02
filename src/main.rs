mod archive;
mod args;
#[cfg(feature = "azul")]
mod azul;
mod checksum;
mod config;
#[cfg(feature = "eclipse")]
mod eclipse;
mod installation;
mod meta;
#[cfg(feature = "notify")]
mod notify;
mod package;
mod target;
mod terminal;
mod vars;
mod vendor;
mod version;

#[cfg(not(any(feature = "azul", feature = "eclipse")))]
compile_error!("At least one vendor must be set.");

use crate::args::*;
use crate::config::*;
use crate::installation::Installation;
use crate::terminal::*;
use crate::vendor::*;
use crate::version::*;
use anyhow::Result as AnyResult;
use anyhow::{Context, bail, ensure};
use clap::Parser;
use std::num::NonZeroUsize;
use std::path::{self, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread::available_parallelism;
use std::time::{Duration, Instant};
use threadpool::ThreadPool;
use time::format_description::FormatItem;
use time::macros::format_description;
use time::{OffsetDateTime, UtcOffset};
use tracing::level_filters::LevelFilter;
use tracing::{debug, trace};
use tracing_subscriber::EnvFilter;

// Exit code used in case of errors.
#[doc(hidden)]
const EXIT_NOK: i32 = 1;

// Exit code used in case there were no errors.
#[doc(hidden)]
const EXIT_OK: i32 = 0;

/// Main entry point for the application.
fn main() {
    // enable ansi support to use colorised/styled output
    #[cfg(windows)]
    let _ = nu_ansi_term::enable_ansi_support();

    // delegate
    if let Err(err) = internal_main() {
        eprintln!("Failed! err = {err:#?}");
        std::process::exit(EXIT_NOK);
    }
    std::process::exit(EXIT_OK);
}

// Internal main entry point for the application.
#[doc(hidden)]
fn internal_main() -> AnyResult<()> {
    // remember start date/time
    let start = Instant::now();

    // parse arguments
    let args = Args::parse();

    // print some information
    if !args.quiet || args.version {
        print_info();
    }

    // stop here in case only the version was requested
    if args.version {
        return Ok(());
    }

    // init tracing
    init_tracing(&args);

    // print parsed arguments
    trace!("arguments: {args:#?}");

    // load config
    let config_path = args.config.clone().unwrap_or(CONFIG_FILENAME.into());
    let config_path = PathBuf::from(config_path);
    let config_path = path::absolute(&config_path).unwrap_or(config_path);
    println!("Using configuration from {}.", PATH_COLOR.paint(config_path.to_string_lossy()));
    let config = Config::load_from_file(&config_path)?;
    debug!(?config);

    let basedir = config_path.parent().context("could not determine the configuration directory")?;
    debug!(basedir = %basedir.display());

    let (installations, invalid) = prepare_installations(basedir, config.installations)?;
    let dry_run = args.dry_run;
    let failed = run_installations(installations, num_threads(args.threads), move |installation| installation.setup(dry_run));

    // Print statistics even if individual installations failed.
    println!("Total time: {}", format_elapsed(start.elapsed()));
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    println!("Finished at: {}", format_now(now));
    ensure!(failed + invalid == 0, "{} installation(s) failed", failed + invalid);

    Ok(())
}

/// Runs every prepared installation and counts errors or missing worker results.
fn run_installations(installations: Vec<Installation>, threads: usize, process: impl Fn(Installation) -> AnyResult<()> + Send + Sync + 'static) -> usize {
    let num_installations = installations.len();
    let thread_pool = ThreadPool::new(threads);
    let process = Arc::new(process);
    let (results, received) = mpsc::channel();
    set_window_title(&format!("0/{num_installations} installs"));
    set_windows_progress(Some(0));

    let processed = Arc::new(AtomicUsize::new(0));
    for installation in installations {
        let process = process.clone();
        let processed = processed.clone();
        let results = results.clone();
        thread_pool.execute(move || {
            let _ = results.send(process(installation));
            let i = processed.fetch_add(1, Ordering::Relaxed) + 1;
            set_window_title(&format!("{i}/{num_installations} installs"));
            set_windows_progress(Some(i * 100 / num_installations));
        });
    }
    drop(results);
    thread_pool.join();
    set_windows_progress(None);

    let mut failures = num_installations;
    for outcome in received {
        match outcome {
            Ok(()) => failures -= 1,
            Err(error) => eprintln!("{error:#}"),
        }
    }

    failures
}

// Factor to compute the threads.
const THREADS_FACTOR: usize = 2;

// Computes the number of threads to use.
#[doc(hidden)]
fn num_threads(threads: Option<usize>) -> usize {
    // at least one thread
    let min_threads = 1;

    // at most max_threads
    let max_threads = available_parallelism().map_or(min_threads, NonZeroUsize::get);

    // most of the tasks are I/O bound, so we can use more threads than available parallelism
    let max_threads = max_threads * THREADS_FACTOR;

    threads.unwrap_or(max_threads).clamp(min_threads, max_threads)
}

// Formats the elapsed time as a human-readable string.
#[doc(hidden)]
fn format_elapsed(elapsed: Duration) -> String {
    let mut seconds = elapsed.as_secs();
    let mut parts = Vec::new();
    // Keep the existing elapsed-time format after removing the unmaintained formatter.
    for (unit, singular, plural) in [
        (31_557_600, "year", "years"),
        (2_630_016, "month", "months"),
        (86_400, "day", "days"),
        (3_600, "h", "h"),
        (60, "m", "m"),
        (1, "s", "s"),
    ] {
        let amount = seconds / unit;
        if amount > 0 {
            let suffix = if amount == 1 { singular } else { plural };
            parts.push(format!("{amount}{suffix}"));
        }
        seconds %= unit;
    }

    if parts.is_empty() { "0s".to_owned() } else { parts.join(" ") }
}

// Formats the given date and time as a string.
#[doc(hidden)]
fn format_now(now: OffsetDateTime) -> String {
    // define format
    const FORMAT: &[FormatItem<'_>] = format_description!("[year]-[month]-[day] [hour]:[minute]:[second][offset_hour sign:mandatory][offset_minute]");

    // local offset or UTC
    let offset = UtcOffset::current_local_offset();
    let offset = offset.unwrap_or(UtcOffset::UTC);
    trace!(?offset);

    // format
    let now = now.to_offset(offset);

    now.format(&FORMAT).unwrap_or(now.to_string())
}

// Prints some information (version, path of executable, etc.).
#[doc(hidden)]
fn print_info() {
    let version = Version::default();

    if let Ok(exe) = std::env::current_exe() {
        let exe = PATH_COLOR.paint(exe.to_string_lossy());
        println!("{version} [{exe}]");
    } else {
        println!("{version}");
    }
}

// Initialises the tracing framework based on given command line arguments.
#[doc(hidden)]
fn init_tracing(args: &Args) {
    // `init` does call `set_logger`, so this is all we need to do.
    // We are falling back to printing all logs at info-level or above
    // if the RUST_LOG environment variable has not been set.
    // let env_logger_env = env_logger::Env::default().default_filter_or("info");
    // env_logger::Builder::from_env(env_logger_env).init();

    let level_filter = match args.verbose {
        0 => LevelFilter::ERROR.into(),
        1 => LevelFilter::WARN.into(),
        2 => LevelFilter::INFO.into(),
        3 => LevelFilter::DEBUG.into(),
        _ => LevelFilter::TRACE.into(),
    };
    let env_filter = EnvFilter::from_default_env().add_directive(level_filter);
    tracing_subscriber::fmt().with_env_filter(env_filter).init();
}

/// Prepares enabled entries and rejects overlapping targets before starting workers.
fn prepare_installations(basedir: &Path, configs: Vec<InstallationConfig>) -> AnyResult<(Vec<Installation>, usize)> {
    let mut installations: Vec<Installation> = Vec::new();
    let mut invalid = 0;
    for config in configs {
        if !config.enabled {
            let not = ATTENTION_COLOR.paint("NOT");
            let directory = PATH_COLOR.paint(&config.directory);
            println!("{not} processing installation at {directory} → disabled");
            continue;
        }

        let directory = config.directory.clone();
        match prepare_installation(basedir, config) {
            Ok(installation) => {
                if let Some(other) = installations
                    .iter()
                    .find(|other| target::paths_overlap(&installation.resolved, &other.resolved))
                {
                    bail!("installation targets overlap: {} and {}", installation.path.display(), other.path.display());
                }
                installations.push(installation);
            }
            Err(error) => {
                invalid += 1;
                eprintln!("failed to prepare installation at {directory}: {error:#}");
            }
        }
    }

    Ok((installations, invalid))
}

/// Resolves an enabled installation without modifying the filesystem.
fn prepare_installation(basedir: &Path, config: InstallationConfig) -> AnyResult<Installation> {
    let vendor = Vendor::try_from(config.vendor.as_str()).map_err(|error| anyhow::anyhow!("{error} '{}'", config.vendor))?;
    let directory = config.expand_directory()?;
    ensure!(!directory.trim().is_empty(), "installation directory must not be empty");
    let path = path::absolute(basedir.join(directory))?;
    let resolved = target::resolve(&path)?;

    Ok(Installation {
        config,
        path,
        resolved,
        vendor,
    })
}

#[cfg(all(test, any(feature = "azul", feature = "eclipse")))]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// Supplies a configured target without depending on which vendor was compiled.
    fn config(directory: &str) -> InstallationConfig {
        let vendor = if cfg!(feature = "azul") { "azul" } else { "eclipse" };
        InstallationConfig {
            directory: directory.to_owned(),
            enabled: true,
            vendor: vendor.to_owned(),
            ..Default::default()
        }
    }

    /// Finishes unrelated work when an installation fails and reports the failed count.
    #[test]
    fn worker_failures_survive_the_batch() {
        let directory = tempdir().unwrap();
        let (installations, invalid) = prepare_installations(directory.path(), vec![config("fails"), config("succeeds")]).unwrap();
        assert_eq!(invalid, 0);
        let (completed, results) = mpsc::channel();
        let failed = run_installations(installations, 1, move |installation| {
            if installation.config.directory == "fails" {
                bail!("vendor request failed");
            }
            completed.send(installation.config.directory)?;

            Ok(())
        });

        assert_eq!(failed, 1);
        assert_eq!(results.try_recv().unwrap(), "succeeds");
    }

    /// Rejects overlapping targets before starting any installation.
    #[test]
    fn overlapping_targets_are_rejected() {
        let directory = tempdir().unwrap();
        let same_target = if cfg!(windows) { "JAVA" } else { "java" };
        for second in [same_target, "java/nested"] {
            let result = prepare_installations(directory.path(), vec![config("java"), config(second)]);
            assert!(matches!(result, Err(error) if error.to_string().contains("installation targets overlap")));
        }
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }
}
