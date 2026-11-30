//! Arguments.
//!
//! This module contains the definition for the available command-line parameter.

use clap::{ArgAction, Parser};

/// Command-line options for Java Updater.
// Derive must introduce clap's helper attribute before it is used.
#[derive(Debug, Parser)]
#[clap(author)]
pub(crate) struct Args {
    /// Sets a custom config file
    #[clap(short, long, value_name = "file")]
    pub(crate) config: Option<String>,

    /// Whether to really execute the command
    #[clap(short = 'n', long, action)]
    pub(crate) dry_run: bool,

    /// Suppress unnecessary information
    #[clap(short = 'q', long, action)]
    pub(crate) quiet: bool,

    /// Number of threads to use
    #[clap(long, value_name = "threads", value_parser)]
    pub(crate) threads: Option<usize>,

    /// Change level of verbosity (apply multiple times to increase level)
    #[clap(short, long, action = ArgAction::Count)]
    pub(crate) verbose: u8,

    /// Print version information
    #[clap(short = 'V', long, action)]
    pub(crate) version: bool,
}

#[cfg(test)]
mod tests {

    use super::*;
    use clap::Parser;
    use test_log::test;

    /// Uses the default configuration path when no arguments are supplied.
    #[test]
    fn no_args() {
        let args = Args::try_parse_from(["program"]).unwrap();
        assert_eq!(args.config, None);
    }

    /// Rejects a configuration option without a filename.
    #[test]
    fn config_without_file() {
        let args = Args::try_parse_from(["program", "--config"]);
        assert!(args.is_err());
    }

    /// Accepts an explicit configuration filename.
    #[test]
    fn config_with_file() {
        let args = Args::try_parse_from(["program", "--config", "file"]).unwrap();
        assert_eq!(args.config, Some("file".into()));
    }
}
