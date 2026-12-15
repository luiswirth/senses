//! `subscription-usage [--claude <dir>]... [--claude-command <command>] <access>=<source>...`:
//! tells the agent of `MINDIO` how full the usage windows of the user's subscriptions are, where a window crossed a tenth
//! since it was last told, either way. MindIO's take runs it, as a reading, at each step: it asks
//! the sources at most once in `FRESH`, all at once, and does nothing without `MINDIO`.
//!
//! A source is `claude:<account>`, the Claude Code login of that account among the config
//! directories given with `--claude` (by default the one Claude Code uses here), renewed where it
//! has expired by Claude Code, run as `--claude-command` (by default `claude`), `codex[:<command>]`
//! or `antigravity[:<command>]`. A source that fails is reported and the others still told.

use std::{
  env,
  error::Error,
  fs::{self, TryLockError},
  io::{Read, Seek, SeekFrom, Write},
  os::unix::fs::OpenOptionsExt,
  path::PathBuf,
  process::ExitCode,
  thread,
};

use jiff::{Timestamp, tz::TimeZone};
use mindio::{Kind, MindIo};
use subscription_usage::{Claude, ClaudeLogin, FRESH, SENDER, Source, State, read, tell};

const USAGE: &str = "usage: subscription-usage [--claude <dir>]... [--claude-command <command>] <access>=<source>...,\n\
  with MINDIO set;\
  a source is claude:<account>, codex[:<command>] or antigravity[:<command>]";

fn main() -> ExitCode {
  let Some((claude, accesses)) = arguments() else {
    eprintln!("{USAGE}");
    return ExitCode::FAILURE;
  };
  match run(&claude, &accesses) {
    Ok(()) => ExitCode::SUCCESS,
    Err(error) => {
      eprintln!("subscription-usage: {error}");
      ExitCode::FAILURE
    }
  }
}

/// Each access, by its name, and where it is read.
type Accesses = Vec<(String, Source)>;

fn arguments() -> Option<(Claude, Accesses)> {
  let mut claude = Vec::new();
  let mut command = "claude".to_string();
  let mut accesses = Vec::new();
  let mut args = env::args().skip(1);
  while let Some(arg) = args.next() {
    if arg == "--claude-command" {
      command = args.next()?;
    } else if arg == "--claude" {
      claude.push(ClaudeLogin {
        dir: PathBuf::from(args.next()?),
        configured: true,
      });
    } else {
      let (access, source) = arg.split_once('=')?;
      accesses.push((access.to_string(), Source::parse(source)?));
    }
  }
  if claude.is_empty() {
    claude.push(ClaudeLogin::default_here());
  }
  Some((
    Claude {
      logins: claude,
      command,
    },
    accesses,
  ))
}

fn run(claude: &Claude, accesses: &[(String, Source)]) -> Result<(), Box<dyn Error>> {
  let Some(mindio) = env::var_os("MINDIO").map(|root| MindIo::new(PathBuf::from(root))) else {
    return Ok(());
  };
  mindio.create()?;
  let mut file = fs::OpenOptions::new()
    .read(true)
    .write(true)
    .create(true)
    .truncate(false)
    .mode(0o600)
    .open(mindio.root.join(SENDER))?;
  // A run that holds the lock is asking already, such as for a parallel tool call.
  match file.try_lock() {
    Ok(()) => {}
    Err(TryLockError::WouldBlock) => return Ok(()),
    Err(TryLockError::Error(error)) => return Err(error.into()),
  }
  let mut saved = String::new();
  file.read_to_string(&mut saved)?;
  let mut state: State = serde_json::from_str(&saved).unwrap_or_default();

  let now = Timestamp::now();
  if state
    .asked
    .is_some_and(|asked| now.duration_since(asked).unsigned_abs() < FRESH)
  {
    return Ok(());
  }
  // Saved before asking, so a failing source is asked no more often than a working one.
  state.asked = Some(now);
  save(&mut file, &state)?;

  let results = thread::scope(|scope| {
    let asking: Vec<_> = accesses
      .iter()
      .map(|(access, source)| (access, scope.spawn(move || read(access, source, claude))))
      .collect();
    asking
      .into_iter()
      .map(|(access, asked)| {
        let windows = asked
          .join()
          .unwrap_or_else(|_| Err("the source panicked".into()));
        (access.as_str(), windows)
      })
      .collect::<Vec<_>>()
  });
  let mut windows = Vec::new();
  let mut unread = Vec::new();
  let mut errors = Vec::new();
  for (access, result) in results {
    match result {
      Ok(found) => windows.extend(found),
      Err(error) => {
        unread.push(access);
        errors.push(format!("{access}: {error}"));
      }
    }
  }

  let text = tell(&mut state.told, &windows, &unread, &TimeZone::system());
  if !text.is_empty() {
    mindio.deliver(text.as_bytes(), SENDER, "txt", Kind::Reading, &[])?;
  }
  save(&mut file, &state)?;
  if errors.is_empty() {
    Ok(())
  } else {
    Err(errors.join("; ").into())
  }
}

fn save(file: &mut fs::File, state: &State) -> Result<(), Box<dyn Error>> {
  file.set_len(0)?;
  file.seek(SeekFrom::Start(0))?;
  serde_json::to_writer(&mut *file, state)?;
  file.write_all(b"\n")?;
  Ok(())
}
