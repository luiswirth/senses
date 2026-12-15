use std::collections::BTreeMap;

use jiff::tz::TimeZone;
use serde_json::{Value, json};
use subscription_usage::{Source, antigravity_windows, claude_windows, codex_windows, span, tell};

/// Claude's endpoint, as it answered on 2026-11-16, with the fields the sense ignores left out.
fn claude(session: u32, weekly: u32) -> Value {
  serde_json::from_str(&format!(
    r#"{{"five_hour": {{"utilization": {session}.0}}, "limits": [
      {{"kind": "session", "group": "session", "percent": {session}, "resets_at": "2026-11-16T17:59:59.931711+00:00", "scope": null}},
      {{"kind": "weekly_all", "group": "weekly", "percent": {weekly}, "resets_at": "2026-11-21T20:00:00.131728+00:00", "scope": null}},
      {{"kind": "weekly_scoped", "group": "weekly", "percent": 2, "resets_at": "2026-11-21T20:00:00.131872+00:00", "scope": {{"model": {{"id": null, "display_name": "Fable"}}, "surface": null}}}}
    ]}}"#
  ))
  .unwrap()
}

/// A POSIX zone, since a build sandbox has no time zone database.
fn zone() -> TimeZone {
  TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap()
}

#[test]
fn a_window_is_told_as_it_crosses_a_tenth_either_way() {
  let zone = zone();
  let mut told = BTreeMap::new();
  let windows = |s, w| claude_windows("claude-main-sub", &claude(s, w));
  assert_eq!(
    tell(&mut told, &windows(11, 26), &[], &zone),
    "The subscription window claude-main-sub/5-hour is 11% used, and resets Mon 16 Nov 19:00 CET.\n\
     The subscription window claude-main-sub/week is 26% used, and resets Sat 21 Nov 21:00 CET.\n"
  );
  assert_eq!(tell(&mut told, &windows(19, 29), &[], &zone), "");
  assert_eq!(
    tell(&mut told, &windows(20, 29), &[], &zone),
    "The subscription window claude-main-sub/5-hour is 20% used, and resets Mon 16 Nov 19:00 CET.\n"
  );
  assert_eq!(
    tell(&mut told, &windows(0, 29), &[], &zone),
    "The subscription window claude-main-sub/5-hour is 0% used, and resets Mon 16 Nov 19:00 CET.\n"
  );
}

#[test]
fn a_window_of_a_model_is_named_by_it() {
  let mut usage = claude(0, 0);
  usage["limits"][2]["percent"] = json!(55);
  let mut told = BTreeMap::new();
  assert_eq!(
    tell(
      &mut told,
      &claude_windows("claude-eth-sub", &usage),
      &[],
      &TimeZone::UTC
    ),
    "The subscription window claude-eth-sub/fable-week is 55% used, and resets Sat 21 Nov 20:00 UTC.\n"
  );
}

#[test]
fn an_access_not_read_keeps_its_marks() {
  let zone = zone();
  let mut told = BTreeMap::new();
  let main = claude_windows("claude-main-sub", &claude(30, 30));
  tell(&mut told, &main, &[], &zone);
  // The source failed once: nothing is told, and nothing forgotten.
  assert_eq!(tell(&mut told, &[], &["claude-main-sub"], &zone), "");
  assert_eq!(tell(&mut told, &main, &[], &zone), "");
  // Read, and gone: forgotten, so told again when it comes back.
  assert_eq!(tell(&mut told, &[], &[], &zone), "");
  assert!(!tell(&mut told, &main, &[], &zone).is_empty());
}

/// Codex's app server's `account/rateLimits/read`, as it answered on 2026-12-14.
#[test]
fn codex_windows_are_named_by_their_length() {
  let limits = json!({
    "rateLimits": {"limitId": "codex"},
    "rateLimitsByLimitId": {"codex": {
      "limitId": "codex", "limitName": null,
      "primary": {"usedPercent": 0, "windowDurationMins": 300, "resetsAt": 1797317297},
      "secondary": {"usedPercent": 39, "windowDurationMins": 10080, "resetsAt": 1797654198},
      "planType": "plus"
    }}
  });
  assert_eq!(
    codex_windows("openai-sub", &limits)
      .iter()
      .map(|w| (w.name.as_str(), w.percent))
      .collect::<Vec<_>>(),
    [("openai-sub/5-hour", 0.0), ("openai-sub/week", 39.0)]
  );
  assert_eq!(span(1440 * 30), "30-day");
}

/// `agy usage --json`, as it answered on 2026-12-14, its prose left out.
#[test]
fn antigravity_windows_are_named_by_group_and_window() {
  let usage = json!({"command": {"name": "usage", "data": {"groups": [
    {"name": "Gemini Models", "buckets": [
      {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.9740759134292603, "reset_time": "2026-12-21T02:22:19Z"},
      {"id": "gemini-5h", "window": "5h", "remaining_fraction": 1, "reset_time": "2026-12-15T06:48:06Z"}
    ]},
    {"name": "Claude and GPT models", "buckets": [
      {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1},
      {"id": "3p-5h", "window": "5h", "remaining_fraction": 0.5}
    ]}
  ]}}});
  let windows = antigravity_windows("google-sub", &usage);
  assert_eq!(
    windows
      .iter()
      .map(|w| (w.name.as_str(), w.percent.round()))
      .collect::<Vec<_>>(),
    [
      ("google-sub/gemini-week", 3.0),
      ("google-sub/gemini-5-hour", 0.0),
      ("google-sub/claude-gpt-week", 0.0),
      ("google-sub/claude-gpt-5-hour", 50.0)
    ]
  );
  assert_eq!(windows[2].resets, None);
}

#[test]
fn sources_parse() {
  assert_eq!(
    Source::parse("claude:luwirth@ethz.ch"),
    Some(Source::Claude {
      account: "luwirth@ethz.ch".into()
    })
  );
  assert_eq!(
    Source::parse("codex"),
    Some(Source::Codex {
      command: "codex".into()
    })
  );
  assert_eq!(
    Source::parse("antigravity:/bin/agy"),
    Some(Source::Antigravity {
      command: "/bin/agy".into()
    })
  );
  assert_eq!(Source::parse("claude"), None);
}
