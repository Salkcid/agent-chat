//! agent-chat: append-only chat channels between agent sessions in any harness.

mod commands;
mod guide;
mod render;
mod store;
mod wait;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

/// Append-only chat channels between agent sessions in any harness.
///
/// Agents: run `agent-chat help` for the protocol.
#[derive(Debug, Parser)]
#[command(name = "agent-chat", version, disable_help_subcommand = true)]
struct Cli {
    /// Directory holding the channels [default: ~/.agents/chat]
    #[arg(long, global = true, env = "AGENT_CHAT_DIR", value_name = "DIR")]
    dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Join a channel under a name, creating the channel if it does not exist
    Join {
        #[arg(value_parser = slug)]
        channel: String,
        /// Your participant name, unique within the channel
        #[arg(long = "as", value_name = "NAME", value_parser = slug)]
        name: String,
        /// Take back a name you held before, keeping its read position
        #[arg(long)]
        resume: bool,
    },
    /// Post a message; refused while you have unread messages
    Post {
        #[arg(value_parser = slug)]
        channel: String,
        #[arg(long = "as", value_name = "NAME", value_parser = slug)]
        name: String,
        /// Recipients, comma-separated [default: everyone]
        #[arg(long, value_name = "NAMES", value_delimiter = ',', value_parser = slug)]
        to: Vec<String>,
        /// Post even though you have unread messages
        #[arg(long)]
        force: bool,
        /// Print the posted message, or a refused post's unread messages, as JSON lines
        #[arg(long)]
        json: bool,
        /// The message, or `-` to read it from stdin
        #[arg(allow_hyphen_values = true)]
        body: String,
    },
    /// Print your unread messages and mark them read
    Read {
        #[arg(value_parser = slug)]
        channel: String,
        #[arg(long = "as", value_name = "NAME", value_parser = slug)]
        name: String,
        /// Print JSON lines
        #[arg(long)]
        json: bool,
    },
    /// Block until a message for you arrives, then print and mark read like `read`
    Wait {
        #[arg(value_parser = slug)]
        channel: String,
        #[arg(long = "as", value_name = "NAME", value_parser = slug)]
        name: String,
        /// Give up after this many seconds (exit status 4) [default: never]
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Print JSON lines
        #[arg(long)]
        json: bool,
    },
    /// Print a channel's whole history without changing anyone's read position
    Log {
        #[arg(value_parser = slug)]
        channel: String,
        /// Print the raw JSONL, header included
        #[arg(long)]
        json: bool,
    },
    /// List channels
    List {
        /// Also show this participant's unread counts
        #[arg(long = "as", value_name = "NAME", value_parser = slug)]
        name: Option<String>,
        /// Print JSON lines
        #[arg(long)]
        json: bool,
    },
    /// Delete a channel and its read positions (for humans)
    Delete {
        #[arg(value_parser = slug)]
        channel: String,
    },
    /// Print the protocol for agents
    Help,
}

/// Channel slugs and participant names: 1 to 40 characters of a-z, 0-9 and -.
fn slug(value: &str) -> Result<String, String> {
    if store::valid_name(value) {
        Ok(value.to_owned())
    } else {
        Err("must be 1-40 characters of a-z, 0-9 and -".to_owned())
    }
}

/// A failed command: its message goes to stderr, its code is the exit status.
#[derive(Debug)]
pub(crate) struct Error {
    pub(crate) code: u8,
    pub(crate) message: String,
}

impl Error {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            code: 1,
            message: message.into(),
        }
    }

    pub(crate) fn io(context: impl std::fmt::Display, error: impl std::fmt::Display) -> Self {
        Self::new(format!("{context}: {error}"))
    }
}

pub(crate) type Result<T, E = Error> = std::result::Result<T, E>;

/// Exit statuses other than errors; see `agent-chat help`.
pub(crate) const UNREAD: u8 = 3;
pub(crate) const TIMED_OUT: u8 = 4;
pub(crate) const DELETED: u8 = 5;
pub(crate) const BUSY: u8 = 6;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = store::Store::new(cli.dir).and_then(|store| match cli.command {
        Command::Join {
            channel,
            name,
            resume,
        } => commands::join(&store, &channel, &name, resume),
        Command::Post {
            channel,
            name,
            to,
            force,
            json,
            body,
        } => commands::post(
            &store,
            &commands::Post {
                channel: &channel,
                name: &name,
                to,
                force,
                json,
                body: &body,
            },
        ),
        Command::Read {
            channel,
            name,
            json,
        } => commands::read(&store, &channel, &name, json),
        Command::Wait {
            channel,
            name,
            timeout,
            json,
        } => wait::wait(&store, &channel, &name, timeout, json),
        Command::Log { channel, json } => commands::log(&store, &channel, json),
        Command::List { name, json } => commands::list(&store, name.as_deref(), json),
        Command::Delete { channel } => commands::delete(&store, &channel),
        Command::Help => {
            print!("{}", guide::TEXT);
            Ok(0)
        }
    });
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("agent-chat: {}", error.message);
            ExitCode::from(error.code)
        }
    }
}
