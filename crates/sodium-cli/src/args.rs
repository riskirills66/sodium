//! Hand-written argument parsing for attach, headless control and the hidden bridge (R48–R62,
//! R70–R74, R79).

use sodium_core::control::{MAX_CAPTURE_LINES, parse_key_chord, run_input};
use sodium_core::session::{DEFAULT_SESSION, validate_session_name};
use sodium_proto::{ControlAction, PaneResizeDirection, PaneSwapDirection};

use crate::CliError;

/// Which command list `sodium --help` should print.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpTopic {
    Main,
    Attach,
    Bridge,
    Session,
    Tab,
    Pane,
    Command,
}

impl HelpTopic {
    pub fn text(self) -> &'static str {
        match self {
            HelpTopic::Main => HELP_MAIN,
            HelpTopic::Attach => HELP_ATTACH,
            HelpTopic::Bridge => HELP_BRIDGE,
            HelpTopic::Session => HELP_SESSION,
            HelpTopic::Tab => HELP_TAB,
            HelpTopic::Pane => HELP_PANE,
            HelpTopic::Command => HELP_COMMAND,
        }
    }
}

const HELP_MAIN: &str = "\
sodium — terminal multiplexer

Usage:
  sodium [attach] [--tui|--gui] [--ssh <target>] [<session>]
  sodium session <new|list|kill|rename> ...
  sodium tab <list|new|select|close|rename> ...
  sodium pane <list|new|new-floating|zoom|resize|swap|select|close|run|send|key|capture> ...
  sodium command <session> <line...>
  sodium bridge
  sodium --help | -h

Commands:
  session new <name>                               Create a detached session
  session list                                     List sessions
  session kill <name>                              Close a session and its panes
  session rename <name> <new-name>                 Rename a session
  tab list <session>                               List tabs
  tab new <session>                                Create and activate a tab
  tab select <session> <index>                     Activate a tab
  tab close <session> <index>                      Close a tab
  tab rename <session> <index|active> <title...>   Rename a tab
  pane list <session>                              List panes
  pane new <session>                               Split the focused pane (BSP)
  pane new-floating <session>                      Create a centered floating pane
  pane zoom <session> [--pane <pane-id>]           Toggle full-content zoom
  pane resize <session> [--pane <id>] <left|right|up|down> [cells]
                                                   Resize the nearest border (1..1000 cells)
  pane swap <session> [--pane <id>] <up|down>      Swap pane layout position
  pane select <session> <pane-id>                  Focus a pane and its tab
  pane close <session> <pane-id>                   Close a pane
  pane run <session> [--pane <id>] -- <command>    Run a command in a pane
  pane send <session> [--pane <id>] <text>         Write literal text to a pane
  pane key <session> [--pane <id>] <key>           Send one encoded key/chord
  pane capture <session> [--pane <id>] [--lines <n>]
                                                   Capture pane text and scrollback
  command <session> <line...>                      Run a prompt/daemon command
  bridge                                           Internal SSH stdio bridge

Options:
  --tui           Force the terminal (TUI) client
  --gui           Force the native Windows GUI client
  --ssh <target>  Target a remote daemon over ssh (works with every command)
  -h, --help      Show this help; put it after a group for that group's commands

Exit codes: 0 success, 1 target/runtime failure, 2 usage/config error.
";

const HELP_ATTACH: &str = "\
Usage: sodium [attach] [--tui|--gui] [--ssh <target>] [<session>]

Attach to <session> (default 'default'), creating it if absent, and resume live
tabs, panes and scrollback while the daemon still owns the processes.

Options:
  --tui           Force the terminal (TUI) client (default in an existing terminal)
  --gui           Force the native Windows GUI client
  --ssh <target>  Attach to a remote daemon via 'ssh -T <target> sodium bridge'
  -h, --help      Show this help

Exit codes: 0 success, 1 target/runtime failure, 2 usage/config error.
";

const HELP_BRIDGE: &str = "\
Usage: sodium bridge

Internal SSH stdio bridge used by 'sodium --ssh <target>'. It ensures the local
daemon is running and copies stdin/stdout to/from the local daemon socket.
";

const HELP_SESSION: &str = "\
Usage: sodium session <command> ...

Commands:
  new <name>           Create a detached session, printing nothing
  list                 Print <name>\\t<panes>\\t<attached 0|1> lines
  kill <name>          Close all panes and remove the session
  rename <name> <new>  Rename a session, keeping attached clients connected

Options: --ssh <target>, -h/--help
";

const HELP_TAB: &str = "\
Usage: sodium tab <command> ...

Commands:
  list <session>                            Print <index>\\t<active>\\t<panes>
  new <session>                             Create and activate a tab; print <index>\\t<pane-id>
  select <session> <index>                  Activate a 1-based tab index
  close <session> <index>                   Close a tab
  rename <session> <index|active> <title>   Set a tab title

Options: --ssh <target>, -h/--help
";

const HELP_PANE: &str = "\
Usage: sodium pane <command> ...

Commands:
  list <session>                     Print <id>\\t<tab>\\t<focused>\\t<pid>
  new <session>                      Split the focused pane; print <pane-id>
  new-floating <session>             Create a floating pane; print <pane-id>
  zoom <session> [--pane <id>]       Toggle full-content zoom on a pane
  resize <session> [--pane <id>] <left|right|up|down> [cells]
                                     Resize the nearest border by 1..1000 cells
  swap <session> [--pane <id>] <up|down>
                                     Swap pane position in layout order
  select <session> <pane-id>         Focus a pane and its tab
  close <session> <pane-id>          Close a pane
  run <session> [--pane <id>] -- <command>
                                     Write one command followed by CR
  send <session> [--pane <id>] <text>
                                     Write literal UTF-8 text
  key <session> [--pane <id>] <key>  Send one encoded key/chord
  capture <session> [--pane <id>] [--lines <n>]
                                     Print pane text and scrollback

Options: --pane <pane-id>, --lines <n>, --ssh <target>, -h/--help
";

const HELP_COMMAND: &str = "\
Usage: sodium command <session> <line...>

Run the same daemon command dispatcher as the prompt. Examples:
  rename-session <name>
  rename-tab [index] <title>
  new-tab, new-pane, new-floating-pane, zoom-pane
  resize-pane -L|-R|-U|-D [cells], swap-pane -U|-D
  close-tab, close-pane, select-tab <index>, next-tab, prev-tab
  next-pane, select-pane <pane-id>, focus-left/right/up/down
  detach, reload-config
  <plugin command> [args...]

Options: --ssh <target>, -h/--help
";

/// Parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandLine {
    Help(HelpTopic),
    Bridge,
    Attach {
        session: String,
        force_tui: bool,
        force_gui: bool,
        ssh: Option<String>,
    },
    Control {
        action: ControlAction,
        ssh: Option<String>,
    },
}

fn is_help_token(arg: &str) -> bool {
    arg == "-h" || arg == "--help"
}

fn help_topic(rest: &[String]) -> Option<HelpTopic> {
    let before_separator = rest
        .iter()
        .position(|arg| arg == "--")
        .map_or(rest, |index| &rest[..index]);
    if !before_separator.iter().any(|arg| is_help_token(arg)) {
        return None;
    }
    Some(match rest.first().map(String::as_str) {
        Some("session") => HelpTopic::Session,
        Some("tab") => HelpTopic::Tab,
        Some("pane") => HelpTopic::Pane,
        Some("command") => HelpTopic::Command,
        Some("bridge") => HelpTopic::Bridge,
        Some("attach") => HelpTopic::Attach,
        Some(arg) if arg.starts_with('-') && !is_help_token(arg) && arg != "--ssh" => {
            HelpTopic::Attach
        }
        Some(arg) if arg.starts_with('-') => HelpTopic::Main,
        Some(_) => HelpTopic::Attach,
        None => HelpTopic::Main,
    })
}

/// True when the arguments request help (`-h`/`--help`) before any `--` separator.
pub fn wants_help(args: &[String]) -> bool {
    match extract_ssh(args) {
        Ok((rest, _)) => help_topic(&rest).is_some(),
        Err(_) => false,
    }
}

/// Parse `args` (without the program name) into a command line.
pub fn parse(args: &[String]) -> Result<CommandLine, CliError> {
    let (rest, ssh) = extract_ssh(args)?;
    if let Some(topic) = help_topic(&rest) {
        return Ok(CommandLine::Help(topic));
    }
    if rest.is_empty() {
        return Ok(CommandLine::Attach {
            session: DEFAULT_SESSION.to_string(),
            force_tui: false,
            force_gui: false,
            ssh,
        });
    }
    if rest[0] == "bridge" {
        if rest.len() > 1 || ssh.is_some() {
            return Err(usage("bridge takes no arguments"));
        }
        return Ok(CommandLine::Bridge);
    }
    if rest[0] == "session" {
        return parse_session(&rest[1..], ssh);
    }
    if rest[0] == "tab" {
        return parse_tab(&rest[1..], ssh);
    }
    if rest[0] == "pane" {
        return parse_pane(&rest[1..], ssh);
    }
    if rest[0] == "command" {
        if rest.len() < 3 {
            return Err(usage("command <session> <line>"));
        }
        let session = validate_session(&rest[1])?;
        let line = rest[2..].join(" ");
        return Ok(CommandLine::Control {
            action: ControlAction::Command { session, line },
            ssh,
        });
    }
    parse_attach(&rest, ssh)
}

fn extract_ssh(args: &[String]) -> Result<(Vec<String>, Option<String>), CliError> {
    let mut rest = Vec::with_capacity(args.len());
    let mut ssh = None;
    let mut index = 0;
    let mut after_separator = false;
    while index < args.len() {
        let arg = &args[index];
        if after_separator {
            rest.push(arg.clone());
            index += 1;
            continue;
        }
        if arg == "--" {
            after_separator = true;
            rest.push(arg.clone());
            index += 1;
            continue;
        }
        if arg == "--ssh" {
            let Some(value) = args.get(index + 1) else {
                return Err(usage("--ssh requires a target"));
            };
            if value.is_empty() || value.starts_with("-") {
                return Err(usage("--ssh requires a target"));
            }
            if ssh.replace(value.clone()).is_some() {
                return Err(usage("--ssh given more than once"));
            }
            index += 2;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--ssh=") {
            if value.is_empty() || value.starts_with("-") {
                return Err(usage("--ssh requires a target"));
            }
            if ssh.replace(value.to_string()).is_some() {
                return Err(usage("--ssh given more than once"));
            }
            index += 1;
            continue;
        }
        rest.push(arg.clone());
        index += 1;
    }
    Ok((rest, ssh))
}

fn parse_attach(args: &[String], ssh: Option<String>) -> Result<CommandLine, CliError> {
    let mut force_tui = false;
    let mut force_gui = false;
    let mut session: Option<String> = None;
    let mut index = 0;
    let mut saw_attach = false;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        if arg == "--tui" {
            if force_tui {
                return Err(usage("--tui given more than once"));
            }
            force_tui = true;
            continue;
        }
        if arg == "--gui" {
            if force_gui {
                return Err(usage("--gui given more than once"));
            }
            force_gui = true;
            continue;
        }
        if arg == "attach" && !saw_attach && session.is_none() {
            saw_attach = true;
            continue;
        }
        if arg.starts_with('-') {
            return Err(usage(format!("unknown option '{arg}'")));
        }
        if session.is_some() {
            return Err(usage("attach accepts at most one session name"));
        }
        session = Some(validate_session(arg)?);
    }
    if force_tui && force_gui {
        return Err(usage("--tui and --gui cannot be combined"));
    }
    Ok(CommandLine::Attach {
        session: session.unwrap_or_else(|| DEFAULT_SESSION.to_string()),
        force_tui,
        force_gui,
        ssh,
    })
}

fn parse_session(args: &[String], ssh: Option<String>) -> Result<CommandLine, CliError> {
    let Some(sub) = args.first() else {
        return Err(usage("session requires a subcommand"));
    };
    let rest = &args[1..];
    let action = match sub.as_str() {
        "new" => {
            let name = exactly_one(rest, "session new <name>")?;
            ControlAction::SessionNew {
                name: validate_session(name)?,
            }
        }
        "list" => {
            no_arguments(rest, "session list")?;
            ControlAction::SessionList
        }
        "kill" => {
            let name = exactly_one(rest, "session kill <name>")?;
            ControlAction::SessionKill {
                name: validate_session(name)?,
            }
        }
        "rename" => {
            if rest.len() != 2 {
                return Err(usage("session rename <name> <new-name>"));
            }
            ControlAction::SessionRename {
                name: validate_session(&rest[0])?,
                new_name: validate_session(&rest[1])?,
            }
        }
        other => return Err(usage(format!("unknown session subcommand '{other}'"))),
    };
    Ok(CommandLine::Control { action, ssh })
}

fn parse_tab(args: &[String], ssh: Option<String>) -> Result<CommandLine, CliError> {
    let Some(sub) = args.first() else {
        return Err(usage("tab requires a subcommand"));
    };
    let rest = &args[1..];
    let action = match sub.as_str() {
        "list" => {
            let session = exactly_one(rest, "tab list <session>")?;
            ControlAction::TabList {
                session: validate_session(session)?,
            }
        }
        "new" => {
            let session = exactly_one(rest, "tab new <session>")?;
            ControlAction::TabNew {
                session: validate_session(session)?,
            }
        }
        "select" | "close" => {
            if rest.len() != 2 {
                return Err(usage(format!("tab {sub} <session> <index>")));
            }
            let session = validate_session(&rest[0])?;
            let index = parse_u16(&rest[1], "tab index")?;
            if sub == "select" {
                ControlAction::TabSelect { session, index }
            } else {
                ControlAction::TabClose { session, index }
            }
        }
        "rename" => {
            if rest.len() < 3 {
                return Err(usage("tab rename <session> <index|active> <title>"));
            }
            let session = validate_session(&rest[0])?;
            let index = if rest[1] == "active" {
                None
            } else {
                Some(parse_u16(&rest[1], "tab index")?)
            };
            let title = rest[2..].join(" ");
            if title.trim().is_empty() {
                return Err(usage("tab rename <session> <index|active> <title>"));
            }
            ControlAction::TabRename {
                session,
                index,
                title,
            }
        }
        other => return Err(usage(format!("unknown tab subcommand '{other}'"))),
    };
    Ok(CommandLine::Control { action, ssh })
}

fn parse_pane(args: &[String], ssh: Option<String>) -> Result<CommandLine, CliError> {
    let Some(sub) = args.first() else {
        return Err(usage("pane requires a subcommand"));
    };
    let rest = &args[1..];
    let action = match sub.as_str() {
        "list" => {
            let session = exactly_one(rest, "pane list <session>")?;
            ControlAction::PaneList {
                session: validate_session(session)?,
            }
        }
        "new" => {
            let session = exactly_one(rest, "pane new <session>")?;
            ControlAction::PaneNew {
                session: validate_session(session)?,
            }
        }
        "new-floating" => {
            let session = exactly_one(rest, "pane new-floating <session>")?;
            ControlAction::PaneNewFloating {
                session: validate_session(session)?,
            }
        }
        "zoom" => {
            let parsed = parse_options(rest, true, false)?;
            if parsed.positionals.len() != 1 {
                return Err(usage("pane zoom <session> [--pane <pane-id>]"));
            }
            let session = validate_session(&parsed.positionals[0])?;
            ControlAction::PaneZoom {
                session,
                pane: parsed.pane,
            }
        }
        "resize" => {
            let parsed = parse_options(rest, true, false)?;
            if parsed.positionals.len() < 2 || parsed.positionals.len() > 3 {
                return Err(usage(
                    "pane resize <session> [--pane <pane-id>] <left|right|up|down> [cells]",
                ));
            }
            let session = validate_session(&parsed.positionals[0])?;
            let direction = parse_resize_direction(&parsed.positionals[1])?;
            let cells = match parsed.positionals.get(2) {
                Some(value) => value
                    .parse::<u16>()
                    .ok()
                    .filter(|cells| (1..=1000).contains(cells))
                    .ok_or_else(|| CliError::invalid("resize cells must be between 1 and 1000"))?,
                None => 1,
            };
            ControlAction::PaneResize {
                session,
                pane: parsed.pane,
                direction,
                cells,
            }
        }
        "swap" => {
            let parsed = parse_options(rest, true, false)?;
            if parsed.positionals.len() != 2 {
                return Err(usage("pane swap <session> [--pane <pane-id>] <up|down>"));
            }
            let session = validate_session(&parsed.positionals[0])?;
            let direction = match parsed.positionals[1].as_str() {
                "up" => PaneSwapDirection::Up,
                "down" => PaneSwapDirection::Down,
                other => {
                    return Err(usage(format!(
                        "pane swap direction must be 'up' or 'down', got '{other}'"
                    )));
                }
            };
            ControlAction::PaneSwap {
                session,
                pane: parsed.pane,
                direction,
            }
        }
        "select" | "close" => {
            if rest.len() != 2 {
                return Err(usage(format!("pane {sub} <session> <pane-id>")));
            }
            let session = validate_session(&rest[0])?;
            let pane = parse_u32(&rest[1], "pane id")?;
            if sub == "select" {
                ControlAction::PaneSelect { session, pane }
            } else {
                ControlAction::PaneClose { session, pane }
            }
        }
        "run" => parse_pane_run(rest)?,
        "send" => {
            let parsed = parse_options(rest, true, false)?;
            if parsed.positionals.len() != 2 {
                return Err(usage("pane send <session> [--pane <pane-id>] <text>"));
            }
            let session = validate_session(&parsed.positionals[0])?;
            ControlAction::PaneInput {
                session,
                pane: parsed.pane,
                bytes: parsed.positionals[1].as_bytes().to_vec(),
            }
        }
        "key" => {
            let parsed = parse_options(rest, true, false)?;
            if parsed.positionals.len() != 2 {
                return Err(usage("pane key <session> [--pane <pane-id>] <key>"));
            }
            let session = validate_session(&parsed.positionals[0])?;
            let (mods, key) = parse_key_chord(&parsed.positionals[1])
                .map_err(|error| usage(error.to_string()))?;
            ControlAction::PaneKey {
                session,
                pane: parsed.pane,
                mods,
                key,
            }
        }
        "capture" => {
            let parsed = parse_options(rest, true, true)?;
            if parsed.positionals.len() != 1 {
                return Err(usage(
                    "pane capture <session> [--pane <pane-id>] [--lines <n>]",
                ));
            }
            let session = validate_session(&parsed.positionals[0])?;
            if let Some(lines) = parsed.lines
                && !(1..=MAX_CAPTURE_LINES).contains(&lines)
            {
                return Err(CliError::invalid(
                    "capture lines must be between 1 and 10000",
                ));
            }
            ControlAction::PaneCapture {
                session,
                pane: parsed.pane,
                lines: parsed.lines,
            }
        }
        other => return Err(usage(format!("unknown pane subcommand '{other}'"))),
    };
    Ok(CommandLine::Control { action, ssh })
}

fn parse_resize_direction(value: &str) -> Result<PaneResizeDirection, CliError> {
    match value {
        "left" => Ok(PaneResizeDirection::Left),
        "right" => Ok(PaneResizeDirection::Right),
        "up" => Ok(PaneResizeDirection::Up),
        "down" => Ok(PaneResizeDirection::Down),
        other => Err(usage(format!(
            "pane resize direction must be left, right, up or down, got '{other}'"
        ))),
    }
}

fn parse_pane_run(rest: &[String]) -> Result<ControlAction, CliError> {
    let Some(separator) = rest.iter().position(|arg| arg == "--") else {
        return Err(usage("pane run <session> [--pane <pane-id>] -- <command>"));
    };
    let before = &rest[..separator];
    let after = &rest[separator + 1..];
    if after.len() != 1 {
        return Err(usage("pane run takes exactly one <command> after '--'"));
    }
    let parsed = parse_options(before, true, false)?;
    if parsed.positionals.len() != 1 {
        return Err(usage("pane run <session> [--pane <pane-id>] -- <command>"));
    }
    let session = validate_session(&parsed.positionals[0])?;
    Ok(ControlAction::PaneInput {
        session,
        pane: parsed.pane,
        bytes: run_input(&after[0]),
    })
}

struct ParsedOptions {
    pane: Option<u32>,
    lines: Option<u32>,
    positionals: Vec<String>,
}

fn parse_options(
    args: &[String],
    allow_pane: bool,
    allow_lines: bool,
) -> Result<ParsedOptions, CliError> {
    let mut pane = None;
    let mut lines = None;
    let mut positionals = Vec::new();
    let mut index = 0;
    let mut literal = false;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        if literal {
            positionals.push(arg.clone());
            continue;
        }
        if arg == "--" {
            literal = true;
            continue;
        }
        if arg == "--pane" {
            if !allow_pane {
                return Err(usage("--pane is not valid for this command"));
            }
            let Some(value) = args.get(index) else {
                return Err(usage("--pane requires a pane id"));
            };
            index += 1;
            if pane.replace(parse_u32(value, "pane id")?).is_some() {
                return Err(usage("--pane given more than once"));
            }
            continue;
        }
        if let Some(value) = arg.strip_prefix("--pane=") {
            if !allow_pane {
                return Err(usage("--pane is not valid for this command"));
            }
            if pane.replace(parse_u32(value, "pane id")?).is_some() {
                return Err(usage("--pane given more than once"));
            }
            continue;
        }
        if arg == "--lines" {
            if !allow_lines {
                return Err(usage("--lines is not valid for this command"));
            }
            let Some(value) = args.get(index) else {
                return Err(usage("--lines requires a line count"));
            };
            index += 1;
            if lines.replace(parse_u32(value, "line count")?).is_some() {
                return Err(usage("--lines given more than once"));
            }
            continue;
        }
        if let Some(value) = arg.strip_prefix("--lines=") {
            if !allow_lines {
                return Err(usage("--lines is not valid for this command"));
            }
            if lines.replace(parse_u32(value, "line count")?).is_some() {
                return Err(usage("--lines given more than once"));
            }
            continue;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            return Err(usage(format!("unknown option '{arg}'")));
        }
        positionals.push(arg.clone());
    }
    Ok(ParsedOptions {
        pane,
        lines,
        positionals,
    })
}

fn exactly_one<'a>(args: &'a [String], usage_line: &str) -> Result<&'a str, CliError> {
    if args.len() != 1 {
        return Err(usage(usage_line));
    }
    Ok(&args[0])
}

fn no_arguments(args: &[String], usage_line: &str) -> Result<(), CliError> {
    if !args.is_empty() {
        return Err(usage(usage_line));
    }
    Ok(())
}

fn validate_session(name: &str) -> Result<String, CliError> {
    validate_session_name(name).map_err(|error| CliError::invalid(error.to_string()))?;
    Ok(name.to_string())
}

fn parse_u16(value: &str, what: &str) -> Result<u16, CliError> {
    value
        .parse::<u16>()
        .map_err(|_| usage(format!("invalid {what} '{value}'")))
}

fn parse_u32(value: &str, what: &str) -> Result<u32, CliError> {
    value
        .parse::<u32>()
        .map_err(|_| usage(format!("invalid {what} '{value}'")))
}

fn usage(detail: impl AsRef<str>) -> CliError {
    CliError::usage(detail.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sodium_proto::{KeyCode, Mods};

    fn parse_ok(args: &[&str]) -> CommandLine {
        parse(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>()).expect("parse")
    }

    fn parse_err(args: &[&str]) -> CliError {
        parse(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>()).expect_err("error")
    }

    #[test]
    fn help_flags_select_topics_and_ignore_text_after_separator() {
        assert_eq!(parse_ok(&["--help"]), CommandLine::Help(HelpTopic::Main));
        assert_eq!(parse_ok(&["-h"]), CommandLine::Help(HelpTopic::Main));
        assert_eq!(
            parse_ok(&["--ssh", "me@box", "--help"]),
            CommandLine::Help(HelpTopic::Main)
        );
        assert_eq!(
            parse_ok(&["session", "--help"]),
            CommandLine::Help(HelpTopic::Session)
        );
        assert_eq!(
            parse_ok(&["tab", "list", "--help"]),
            CommandLine::Help(HelpTopic::Tab)
        );
        assert_eq!(
            parse_ok(&["pane", "zoom", "--help"]),
            CommandLine::Help(HelpTopic::Pane)
        );
        assert_eq!(
            parse_ok(&["command", "--help"]),
            CommandLine::Help(HelpTopic::Command)
        );
        assert_eq!(
            parse_ok(&["attach", "--help"]),
            CommandLine::Help(HelpTopic::Attach)
        );
        assert_eq!(
            parse_ok(&["bridge", "--help"]),
            CommandLine::Help(HelpTopic::Bridge)
        );
        assert_eq!(
            parse_ok(&["pane", "run", "s", "--", "--help"]),
            CommandLine::Control {
                action: ControlAction::PaneInput {
                    session: "s".to_string(),
                    pane: None,
                    bytes: b"--help\r".to_vec(),
                },
                ssh: None,
            }
        );
        assert_eq!(
            parse_ok(&["pane", "send", "s", "--help"]),
            CommandLine::Help(HelpTopic::Pane)
        );
    }

    #[test]
    fn parses_attach_flags_and_session_name() {
        assert_eq!(
            parse_ok(&[]),
            CommandLine::Attach {
                session: "default".to_string(),
                force_tui: false,
                force_gui: false,
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["my-session", "--tui", "--ssh", "me@box"]),
            CommandLine::Attach {
                session: "my-session".to_string(),
                force_tui: true,
                force_gui: false,
                ssh: Some("me@box".to_string())
            }
        );
        assert_eq!(
            parse_ok(&["attach", "--ssh=box", "named"]),
            CommandLine::Attach {
                session: "named".to_string(),
                force_tui: false,
                force_gui: false,
                ssh: Some("box".to_string())
            }
        );
        assert_eq!(parse_ok(&["bridge"]), CommandLine::Bridge);
        let error = parse_err(&["--ssh"]);
        assert_eq!(error.code, 2);
        assert!(error.message.contains("--ssh requires a target"));
        let error = parse_err(&["bad/name"]);
        assert_eq!(error.code, 2);
        assert_eq!(error.message, "session name 'bad/name' is invalid");
        assert_eq!(
            parse_ok(&["work", "--gui"]),
            CommandLine::Attach {
                session: "work".to_string(),
                force_tui: false,
                force_gui: true,
                ssh: None
            }
        );
        let error = parse_err(&["--gui", "--tui"]);
        assert_eq!(error.code, 2);
        assert!(error.message.contains("cannot be combined"));
        let error = parse_err(&["--gui", "--gui"]);
        assert_eq!(error.code, 2);
        assert!(error.message.contains("--gui given more than once"));
    }

    #[test]
    fn parses_session_and_tab_control_commands() {
        assert_eq!(
            parse_ok(&["session", "new", "alpha"]),
            CommandLine::Control {
                action: ControlAction::SessionNew {
                    name: "alpha".to_string()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["session", "list", "--ssh", "host"]),
            CommandLine::Control {
                action: ControlAction::SessionList,
                ssh: Some("host".to_string())
            }
        );
        assert_eq!(
            parse_ok(&["session", "kill", "alpha"]),
            CommandLine::Control {
                action: ControlAction::SessionKill {
                    name: "alpha".to_string()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["tab", "list", "s"]),
            CommandLine::Control {
                action: ControlAction::TabList {
                    session: "s".to_string()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["tab", "new", "s"]),
            CommandLine::Control {
                action: ControlAction::TabNew {
                    session: "s".to_string()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["tab", "select", "s", "2"]),
            CommandLine::Control {
                action: ControlAction::TabSelect {
                    session: "s".to_string(),
                    index: 2
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["tab", "close", "s", "3"]),
            CommandLine::Control {
                action: ControlAction::TabClose {
                    session: "s".to_string(),
                    index: 3
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["session", "rename", "old", "new"]),
            CommandLine::Control {
                action: ControlAction::SessionRename {
                    name: "old".to_string(),
                    new_name: "new".to_string()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["tab", "rename", "s", "active", "build logs"]),
            CommandLine::Control {
                action: ControlAction::TabRename {
                    session: "s".to_string(),
                    index: None,
                    title: "build logs".to_string()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["tab", "rename", "s", "2", "tests"]),
            CommandLine::Control {
                action: ControlAction::TabRename {
                    session: "s".to_string(),
                    index: Some(2),
                    title: "tests".to_string()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["command", "work", "rename-tab", "build"]),
            CommandLine::Control {
                action: ControlAction::Command {
                    session: "work".to_string(),
                    line: "rename-tab build".to_string()
                },
                ssh: None
            }
        );
        assert_eq!(parse_err(&["tab", "rename", "s", "active", ""]).code, 2);
        assert_eq!(parse_err(&["session", "rename", "only"]).code, 2);
        assert_eq!(parse_err(&["command", "work"]).code, 2);
        assert_eq!(parse_err(&["tab", "select", "s", "x"]).code, 2);
        assert_eq!(parse_err(&["session", "new", "-bad"]).code, 2);
        assert_eq!(parse_err(&["session", "list", "extra"]).code, 2);
    }

    #[test]
    fn parses_pane_control_commands_and_key_encoding() {
        assert_eq!(
            parse_ok(&["pane", "list", "s"]),
            CommandLine::Control {
                action: ControlAction::PaneList {
                    session: "s".to_string()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "new", "s"]),
            CommandLine::Control {
                action: ControlAction::PaneNew {
                    session: "s".to_string()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "new-floating", "s"]),
            CommandLine::Control {
                action: ControlAction::PaneNewFloating {
                    session: "s".to_string()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "zoom", "s"]),
            CommandLine::Control {
                action: ControlAction::PaneZoom {
                    session: "s".to_string(),
                    pane: None
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "zoom", "s", "--pane", "4"]),
            CommandLine::Control {
                action: ControlAction::PaneZoom {
                    session: "s".to_string(),
                    pane: Some(4)
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "resize", "s", "left"]),
            CommandLine::Control {
                action: ControlAction::PaneResize {
                    session: "s".to_string(),
                    pane: None,
                    direction: PaneResizeDirection::Left,
                    cells: 1
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "resize", "s", "--pane=4", "down", "5"]),
            CommandLine::Control {
                action: ControlAction::PaneResize {
                    session: "s".to_string(),
                    pane: Some(4),
                    direction: PaneResizeDirection::Down,
                    cells: 5
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "swap", "s", "up"]),
            CommandLine::Control {
                action: ControlAction::PaneSwap {
                    session: "s".to_string(),
                    pane: None,
                    direction: PaneSwapDirection::Up
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "swap", "s", "--pane", "4", "down"]),
            CommandLine::Control {
                action: ControlAction::PaneSwap {
                    session: "s".to_string(),
                    pane: Some(4),
                    direction: PaneSwapDirection::Down
                },
                ssh: None
            }
        );
        assert_eq!(parse_err(&["pane", "resize", "s"]).code, 2);
        assert_eq!(parse_err(&["pane", "resize", "s", "sideways"]).code, 2);
        assert_eq!(parse_err(&["pane", "resize", "s", "left", "0"]).code, 2);
        assert_eq!(parse_err(&["pane", "resize", "s", "left", "1001"]).code, 2);
        assert_eq!(parse_err(&["pane", "swap", "s"]).code, 2);
        assert_eq!(parse_err(&["pane", "swap", "s", "left"]).code, 2);
        assert_eq!(
            parse_ok(&["pane", "select", "s", "7"]),
            CommandLine::Control {
                action: ControlAction::PaneSelect {
                    session: "s".to_string(),
                    pane: 7
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "close", "s", "8"]),
            CommandLine::Control {
                action: ControlAction::PaneClose {
                    session: "s".to_string(),
                    pane: 8
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "run", "s", "--pane", "4", "--", "echo hi"]),
            CommandLine::Control {
                action: ControlAction::PaneInput {
                    session: "s".to_string(),
                    pane: Some(4),
                    bytes: b"echo hi\r".to_vec()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "send", "s", "--pane=5", "raw text"]),
            CommandLine::Control {
                action: ControlAction::PaneInput {
                    session: "s".to_string(),
                    pane: Some(5),
                    bytes: b"raw text".to_vec()
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "key", "s", "ctrl+c"]),
            CommandLine::Control {
                action: ControlAction::PaneKey {
                    session: "s".to_string(),
                    pane: None,
                    mods: Mods::CTRL,
                    key: KeyCode::Char(b'c')
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "key", "s", "--pane", "2", "up"]),
            CommandLine::Control {
                action: ControlAction::PaneKey {
                    session: "s".to_string(),
                    pane: Some(2),
                    mods: Mods::default(),
                    key: KeyCode::Up
                },
                ssh: None
            }
        );
        assert_eq!(
            parse_ok(&["pane", "capture", "s", "--pane=3", "--lines", "10"]),
            CommandLine::Control {
                action: ControlAction::PaneCapture {
                    session: "s".to_string(),
                    pane: Some(3),
                    lines: Some(10)
                },
                ssh: None
            }
        );
    }

    #[test]
    fn enforces_capture_lines_session_names_and_single_run_command() {
        for bad in ["0", "10001", "999999"] {
            let error = parse_err(&["pane", "capture", "s", "--lines", bad]);
            assert_eq!(error.code, 2);
            assert_eq!(error.message, "capture lines must be between 1 and 10000");
        }
        let error = parse_err(&["pane", "capture", "s", "--lines", "abc"]);
        assert_eq!(error.code, 2);
        assert!(error.message.starts_with("usage error:"));
        assert_eq!(
            parse_ok(&["pane", "capture", "s", "--lines", "1"]),
            CommandLine::Control {
                action: ControlAction::PaneCapture {
                    session: "s".to_string(),
                    pane: None,
                    lines: Some(1)
                },
                ssh: None
            }
        );
        assert!(parse_ok(&["pane", "capture", "s", "--lines", "10000"]).eq(
            &CommandLine::Control {
                action: ControlAction::PaneCapture {
                    session: "s".to_string(),
                    pane: None,
                    lines: Some(10000)
                },
                ssh: None
            }
        ));
        let error = parse_err(&["pane", "run", "s", "echo"]);
        assert_eq!(error.code, 2);
        assert!(error.message.contains("-- <command>"));
        let error = parse_err(&["pane", "run", "s", "--", "echo", "two"]);
        assert_eq!(error.code, 2);
        assert!(error.message.contains("exactly one"));
        assert_eq!(parse_err(&["pane", "select", "s", "not-a-number"]).code, 2);
        assert_eq!(parse_err(&["pane", "key", "s", "notakey"]).code, 2);
        assert_eq!(
            parse_err(&["session", "new", ""]).message,
            "session name '' is invalid"
        );
        let long_name = "a".repeat(65);
        assert_eq!(parse_err(&["session", "new", &long_name]).code, 2);
        assert!(
            parse_err(&["session", "new", ".hidden"])
                .message
                .contains("is invalid")
        );
    }
}
