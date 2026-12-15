//! Tells an agent how full the usage windows of the user's subscriptions are, through its inbox.
//!
//! A subscription is an access, named as the user names it, such as `claude-main-sub`, and each
//! of its windows is named `<access>/<window>`, such as `claude-main-sub/5-hour`. Every source is
//! an official client's own login, read where that client keeps it, or the client itself.

use std::{
  collections::BTreeMap,
  env, fs,
  io::{self, BufRead, BufReader, Write},
  path::PathBuf,
  process::{Command, Stdio},
  time::Duration,
};

use jiff::{Timestamp, Unit, tz::TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Who the items are from, and the name of the sense's file in the agent's IO.
pub const SENDER: &str = "subscription-usage";

/// How long a reading stays fresh: the sources are asked at most once in this time.
pub const FRESH: Duration = Duration::from_secs(5 * 60);

/// What the sense keeps in the agent's IO between runs.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
  /// When the sources were last asked.
  pub asked: Option<Timestamp>,
  /// The tenth of each window told last, by its name.
  pub told: BTreeMap<String, u8>,
}

/// A usage window of a subscription.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
  /// `<access>/<window>`, such as `claude-main-sub/week`.
  pub name: String,
  /// The percent used.
  pub percent: f64,
  pub resets: Option<Timestamp>,
}

impl Window {
  /// The tenths of the window used: the marks it is told by.
  pub fn tenths(&self) -> u8 {
    (self.percent / 10.0).floor().clamp(0.0, 10.0) as u8
  }

  pub fn describe(&self, zone: &TimeZone) -> String {
    let used = format!(
      "The subscription window {} is {}% used",
      self.name,
      self.percent.round()
    );
    match self.resets {
      Some(time) => format!(
        "{used}, and resets {}.\n",
        // The servers' times lie a fraction of a second around the full minute.
        time
          .round(Unit::Minute)
          .unwrap_or(time)
          .to_zoned_datetime(zone.clone())
          .strftime("%a %-d %b %H:%M %Z")
      ),
      None => format!("{used}.\n"),
    }
  }
}

/// What to tell of `windows`: each window whose tenth changed since it was last told, either way,
/// a window never told counting as at zero. Updates `told` to `windows`. A window of an access
/// that was not read this time, `unread`, keeps its mark, so a failing source is not told as gone.
pub fn tell(
  told: &mut BTreeMap<String, u8>,
  windows: &[Window],
  unread: &[&str],
  zone: &TimeZone,
) -> String {
  let mut text = String::new();
  let mut now: BTreeMap<String, u8> = told
    .iter()
    .filter(|(name, _)| unread.iter().any(|access| access_of(name) == *access))
    .map(|(name, mark)| (name.clone(), *mark))
    .collect();
  for window in windows {
    let mark = window.tenths();
    if told.get(&window.name).copied().unwrap_or(0) != mark {
      text += &window.describe(zone);
    }
    now.insert(window.name.clone(), mark);
  }
  *told = now;
  text
}

fn access_of(window: &str) -> &str {
  window.split_once('/').map_or(window, |(access, _)| access)
}

/// A window's name from its length in minutes, such as `5-hour` or `week`.
pub fn span(minutes: i64) -> String {
  match minutes {
    10080 => "week".into(),
    1440 => "day".into(),
    m if m % 1440 == 0 => format!("{}-day", m / 1440),
    m if m % 60 == 0 => format!("{}-hour", m / 60),
    m => format!("{m}-minute"),
  }
}

/// Lowercase words joined by hyphens, such as `Opus 5.5` to `opus-5.5`.
fn slug(text: &str) -> String {
  text
    .split_whitespace()
    .map(str::to_lowercase)
    .collect::<Vec<_>>()
    .join("-")
}

fn timeout() -> ureq::Agent {
  ureq::Agent::config_builder()
    .timeout_global(Some(Duration::from_secs(10)))
    .build()
    .into()
}

// Claude: the endpoint Claude Code shows `/usage` from, with Claude Code's login.

/// A login of Claude Code: one of its config directories.
#[derive(Debug, Clone)]
pub struct ClaudeLogin {
  pub dir: PathBuf,
  /// Whether Claude Code ran with the directory as `CLAUDE_CONFIG_DIR`, which names its keychain
  /// entry, rather than by default as `~/.claude`.
  pub configured: bool,
}

impl ClaudeLogin {
  /// The login Claude Code uses here: its `CLAUDE_CONFIG_DIR`, else `~/.claude`.
  pub fn default_here() -> Self {
    match env::var_os("CLAUDE_CONFIG_DIR") {
      Some(dir) => Self {
        dir: dir.into(),
        configured: true,
      },
      None => Self {
        dir: PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".claude"),
        configured: false,
      },
    }
  }

  /// The account the login is of, as Claude Code records it. `None` where there is no login.
  pub fn account(&self) -> io::Result<Option<String>> {
    let config = match fs::read_to_string(self.dir.join(".claude.json")) {
      Ok(config) => config,
      Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
      Err(e) => return Err(e),
    };
    let config: Value = serde_json::from_str(&config).map_err(|_| {
      io::Error::new(
        io::ErrorKind::InvalidData,
        format!("unreadable {}", self.dir.join(".claude.json").display()),
      )
    })?;
    Ok(
      config["oauthAccount"]["emailAddress"]
        .as_str()
        .map(String::from),
    )
  }

  /// The login's token, where Claude Code keeps it: on macOS in the keychain, else in the file
  /// `.credentials.json` of the directory. `None` where there is none. It is only read: Claude Code
  /// renews it as it runs, and an expired one is an error of kind `TimedOut`.
  pub fn token(&self) -> io::Result<Option<String>> {
    let credentials = match self.keychain()? {
      Some(credentials) => credentials,
      None => match fs::read_to_string(self.dir.join(".credentials.json")) {
        Ok(credentials) => credentials,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
      },
    };

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Credentials {
      claude_ai_oauth: Option<Oauth>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Oauth {
      access_token: String,
      expires_at: Option<i64>,
    }
    let credentials: Credentials = serde_json::from_str(&credentials)
      .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "unreadable Claude Code login"))?;
    let Some(oauth) = credentials.claude_ai_oauth else {
      return Ok(None);
    };
    if oauth
      .expires_at
      .is_some_and(|ms| ms < Timestamp::now().as_millisecond())
    {
      return Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!(
          "the Claude Code login of {} has expired",
          self.dir.display()
        ),
      ));
    }
    Ok(Some(oauth.access_token))
  }

  /// Has Claude Code, run as `command`, renew the login, as it does whenever it runs: it shows
  /// `/usage` in print mode, which takes no turn of the model and is kept as no session.
  pub fn renew(&self, command: &str) -> io::Result<()> {
    let status = Command::new(command)
      .args(["-p", "/usage", "--no-session-persistence"])
      .env("CLAUDE_CONFIG_DIR", &self.dir)
      .current_dir(env::temp_dir())
      .stdin(Stdio::null())
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .status()?;
    if status.success() {
      Ok(())
    } else {
      Err(io::Error::other(format!(
        "{command} -p /usage failed in {}: {status}",
        self.dir.display()
      )))
    }
  }

  /// The login's token, renewed by Claude Code, run as `command`, where it has expired.
  pub fn fresh_token(&self, command: &str) -> io::Result<Option<String>> {
    match self.token() {
      Err(e) if e.kind() == io::ErrorKind::TimedOut => {
        self.renew(command)?;
        self.token()
      }
      token => token,
    }
  }

  /// The login in the macOS keychain, under the name Claude Code gives it: a config directory of
  /// its own adds the start of its hash. `None` off macOS, or where it holds none.
  fn keychain(&self) -> io::Result<Option<String>> {
    if !cfg!(target_os = "macos") {
      return Ok(None);
    }
    let mut service = "Claude Code-credentials".to_string();
    if self.configured {
      let hash: String = Sha256::digest(self.dir.as_os_str().as_encoded_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
      service = format!("{service}-{}", &hash[..8]);
    }
    let output = Command::new("security")
      .args(["find-generic-password", "-w", "-s", &service])
      .args(["-a", &env::var("USER").unwrap_or_default()])
      .stderr(Stdio::null())
      .output()?;
    Ok(
      output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned()),
    )
  }
}

/// The endpoint Claude Code reads its `/usage` from. It is undocumented.
const CLAUDE_ENDPOINT: &str = "https://api.anthropic.com/api/oauth/usage";

/// Asks the endpoint for the usage of the login `token`.
pub fn ask_claude(token: &str) -> Result<Value, ureq::Error> {
  timeout()
    .get(CLAUDE_ENDPOINT)
    .header("Authorization", &format!("Bearer {token}"))
    .header("anthropic-beta", "oauth-2025-04-20")
    .header(
      "User-Agent",
      concat!("subscription-usage/", env!("CARGO_PKG_VERSION")),
    )
    .call()?
    .body_mut()
    .read_json()
}

/// The windows of the endpoint's answer: its list `limits`, classified by `kind`.
pub fn claude_windows(access: &str, usage: &Value) -> Vec<Window> {
  let none = Vec::new();
  let limits = usage["limits"].as_array().unwrap_or(&none);
  limits
    .iter()
    .filter_map(|limit| {
      let kind = limit["kind"].as_str()?;
      let window = match kind {
        "session" => "5-hour".to_string(),
        "weekly_all" | "weekly_scoped" => "week".to_string(),
        kind => kind.replace('_', "-"),
      };
      let window = match limit["scope"]["model"]["display_name"].as_str() {
        Some(model) => format!("{}-{window}", slug(model)),
        None => window,
      };
      Some(Window {
        name: format!("{access}/{window}"),
        percent: limit["percent"].as_f64()?,
        resets: limit["resets_at"].as_str().and_then(|t| t.parse().ok()),
      })
    })
    .collect()
}

// Codex: its app server, asked as the Codex app asks it.

/// Asks Codex's app server, run as `command`, for the rate limits of Codex's login.
pub fn ask_codex(command: &str) -> io::Result<Value> {
  let mut child = Command::new(command)
    .arg("app-server")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()?;
  let mut stdin = child.stdin.take().expect("piped");
  for message in [
    json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": SENDER, "version": env!("CARGO_PKG_VERSION")}}}),
    json!({"method": "initialized"}),
    json!({"id": 2, "method": "account/rateLimits/read"}),
  ] {
    writeln!(stdin, "{message}")?;
  }
  stdin.flush()?;
  let mut answer = None;
  for line in BufReader::new(child.stdout.take().expect("piped")).lines() {
    let message: Value = serde_json::from_str(&line?).unwrap_or_default();
    if message["id"] == 2 {
      answer = Some(message);
      break;
    }
  }
  // Its input closed, the server ends.
  drop(stdin);
  child.wait()?;
  let answer = answer.ok_or_else(|| io::Error::other("codex app-server gave no answer"))?;
  match answer.get("result") {
    Some(result) => Ok(result.clone()),
    None => Err(io::Error::other(format!(
      "codex app-server: {}",
      answer["error"]["message"].as_str().unwrap_or("an error")
    ))),
  }
}

/// The windows of the app server's rate limits: each limit's primary and secondary window,
/// named by their length, and by the limit where it is not Codex's own.
pub fn codex_windows(access: &str, limits: &Value) -> Vec<Window> {
  let by_id = match limits["rateLimitsByLimitId"].as_object() {
    Some(by_id) => by_id.values().collect(),
    None => vec![&limits["rateLimits"]],
  };
  let mut windows = Vec::new();
  for limit in by_id {
    let prefix = match limit["limitId"].as_str() {
      None | Some("codex") => String::new(),
      Some(id) => format!("{}-", slug(&id.replace('_', " "))),
    };
    for window in [&limit["primary"], &limit["secondary"]] {
      let (Some(minutes), Some(percent)) = (
        window["windowDurationMins"].as_i64(),
        window["usedPercent"].as_f64(),
      ) else {
        continue;
      };
      windows.push(Window {
        name: format!("{access}/{prefix}{}", span(minutes)),
        percent,
        resets: window["resetsAt"]
          .as_i64()
          .and_then(|s| Timestamp::from_second(s).ok()),
      });
    }
  }
  windows
}

// Antigravity: its CLI's own `usage`.

/// Asks the Antigravity CLI, run as `command`, for the quota of its login.
pub fn ask_antigravity(command: &str) -> io::Result<Value> {
  let output = Command::new(command)
    .args(["usage", "--json"])
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .output()?;
  if !output.status.success() {
    return Err(io::Error::other(format!(
      "{command} usage failed: {}",
      output.status
    )));
  }
  serde_json::from_slice(&output.stdout)
    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "unreadable agy usage"))
}

/// The windows of `agy usage --json`: each bucket of each group of models, named by the group and
/// the bucket's window.
pub fn antigravity_windows(access: &str, usage: &Value) -> Vec<Window> {
  let none = Vec::new();
  let groups = usage["command"]["data"]["groups"]
    .as_array()
    .unwrap_or(&none);
  let mut windows = Vec::new();
  for group in groups {
    // Such as `Claude and GPT models` to `claude-gpt`.
    let name = group["name"].as_str().unwrap_or_default();
    let group_slug = name
      .split_whitespace()
      .map(str::to_lowercase)
      .filter(|word| !matches!(word.as_str(), "and" | "models" | "model"))
      .collect::<Vec<_>>()
      .join("-");
    for bucket in group["buckets"].as_array().unwrap_or(&none) {
      let Some(remaining) = bucket["remaining_fraction"].as_f64() else {
        continue;
      };
      let window = match bucket["window"].as_str().unwrap_or_default() {
        "5h" => "5-hour".to_string(),
        "weekly" => "week".to_string(),
        "daily" => "day".to_string(),
        window => window.to_string(),
      };
      windows.push(Window {
        name: format!("{access}/{group_slug}-{window}"),
        percent: (1.0 - remaining) * 100.0,
        resets: bucket["reset_time"].as_str().and_then(|t| t.parse().ok()),
      });
    }
  }
  windows
}

/// Claude Code: its logins, and the command it is run as to renew one.
#[derive(Debug, Clone)]
pub struct Claude {
  pub logins: Vec<ClaudeLogin>,
  pub command: String,
}

/// Where an access's windows are read.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
  /// The Claude Code login of this account, among the logins given.
  Claude { account: String },
  /// Codex's login, through its app server, run as this command.
  Codex { command: String },
  /// Antigravity's login, through its CLI, run as this command.
  Antigravity { command: String },
}

impl Source {
  /// Parses `claude:<account>`, `codex[:<command>]` or `antigravity[:<command>]`.
  pub fn parse(text: &str) -> Option<Self> {
    let (kind, rest) = match text.split_once(':') {
      Some((kind, rest)) => (kind, Some(rest)),
      None => (text, None),
    };
    match (kind, rest) {
      ("claude", Some(account)) => Some(Self::Claude {
        account: account.into(),
      }),
      ("codex", command) => Some(Self::Codex {
        command: command.unwrap_or("codex").into(),
      }),
      ("antigravity", command) => Some(Self::Antigravity {
        command: command.unwrap_or("agy").into(),
      }),
      _ => None,
    }
  }
}

/// Reads the windows of `access` from `source`, the Claude logins being those of `claude`.
pub fn read(access: &str, source: &Source, claude: &Claude) -> Result<Vec<Window>, String> {
  match source {
    Source::Claude { account } => {
      let mut found = None;
      for login in &claude.logins {
        if login.account().map_err(|e| e.to_string())?.as_deref() == Some(account) {
          found = Some(login);
          break;
        }
      }
      let login = found.ok_or_else(|| {
        format!(
          "no Claude Code login of {account} among {}",
          claude
            .logins
            .iter()
            .map(|login| login.dir.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
        )
      })?;
      let token = login
        .fresh_token(&claude.command)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no Claude Code token in {}", login.dir.display()))?;
      let usage = ask_claude(&token).map_err(|e| e.to_string())?;
      Ok(claude_windows(access, &usage))
    }
    Source::Codex { command } => ask_codex(command)
      .map(|limits| codex_windows(access, &limits))
      .map_err(|e| e.to_string()),
    Source::Antigravity { command } => ask_antigravity(command)
      .map(|usage| antigravity_windows(access, &usage))
      .map_err(|e| e.to_string()),
  }
}
