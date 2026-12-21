// SPDX-License-Identifier: GPL-3.0-or-later
//! Opt-in crash reporting via Sentry.
//!
//! User consent is stored as a tiny text file under the OS config dir so that
//! it can be read at startup *before* the Tauri runtime exists (Sentry must be
//! initialized as early as possible to capture panics in builder code).
//!
//! Values:
//! - `""` (file missing) → consent unset; UI prompts the user once.
//! - `"on"` → telemetry enabled.
//! - `"off"` → telemetry disabled.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const CONSENT_FILENAME: &str = "telemetry.txt";

fn consent_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("kerveros").join(CONSENT_FILENAME))
}

pub fn read_consent() -> String {
    let Some(path) = consent_path() else {
        return String::new();
    };
    fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn write_consent(value: &str) -> Result<(), String> {
    if !["on", "off"].contains(&value) {
        return Err("invalid consent value".into());
    }
    let path = consent_path().ok_or_else(|| "no config dir".to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(path, value).map_err(|e| e.to_string())
}

/// True while the user's consent is "on". Checked for every event, so
/// "Turn off" stops sending at once, without a restart.
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Guard of a client started at runtime (consent turned on in Settings).
static RUNTIME_GUARD: Mutex<Option<sentry::ClientInitGuard>> = Mutex::new(None);

fn dsn() -> &'static str {
    env!("KERVEROS_SENTRY_DSN")
}

/// What leaves the computer: no host name, no breadcrumbs, and error texts
/// with quoted names and paths removed.
fn client_options() -> sentry::ClientOptions {
    sentry::ClientOptions::new()
        .maybe_release(sentry::release_name!())
        .send_default_pii(false)
        .before_breadcrumb(|_| None)
        .before_send(|event| {
            if ENABLED.load(Ordering::SeqCst) {
                Some(scrub_event(event))
            } else {
                None
            }
        })
}

fn scrub_event(mut event: sentry::protocol::Event<'static>) -> sentry::protocol::Event<'static> {
    event.server_name = None;
    event.user = None;
    event.breadcrumbs = Default::default();
    if let Some(message) = event.message.take() {
        event.message = Some(scrub(&message));
    }
    for exception in event.exception.values.iter_mut() {
        if let Some(value) = exception.value.take() {
            exception.value = Some(scrub(&value));
        }
    }
    event
}

/// Remove what can name a user's files: text in quotes (the app quotes file
/// and folder names in its messages) and anything that looks like a path.
pub fn scrub(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let opens = matches!(c, '\'' | '"' | '\u{2018}' | '\u{201c}')
            && (i == 0 || chars[i - 1].is_whitespace() || "([{".contains(chars[i - 1]));
        if opens {
            let close = match c {
                '\u{2018}' => '\u{2019}',
                '\u{201c}' => '\u{201d}',
                other => other,
            };
            let end = (i + 1..chars.len()).find(|&j| {
                chars[j] == close
                    && (j + 1 == chars.len()
                        || chars[j + 1].is_whitespace()
                        || ".,;:)]}!?".contains(chars[j + 1]))
            });
            if let Some(j) = end {
                out.push(c);
                out.push('…');
                out.push(close);
                i = j + 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    // A path can hold spaces ("Lab results.pdf"), so nothing shows where it
    // ends: everything from the first word that looks like a path to the end
    // of its line goes.
    let looks_like_path = |word: &str| {
        word.contains('/')
            || word.contains('\\')
            || (word.len() > 2
                && word.as_bytes()[1] == b':'
                && word.as_bytes()[0].is_ascii_alphabetic())
    };
    out.split('\n')
        .map(|line| {
            let words: Vec<&str> = line.split(' ').collect();
            match words.iter().position(|w| looks_like_path(w)) {
                Some(k) => {
                    let mut kept = words[..k].to_vec();
                    kept.push("<path>");
                    kept.join(" ")
                }
                None => line.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn start() -> Option<sentry::ClientInitGuard> {
    if dsn().is_empty() {
        return None;
    }
    ENABLED.store(true, Ordering::SeqCst);
    if sentry::Hub::current().client().is_some() {
        return None; // already running
    }
    Some(sentry::init((dsn(), client_options())))
}

/// Start Sentry at launch when the user said yes. Returns the guard, which
/// the caller keeps for the program lifetime.
pub fn init_if_enabled() -> Option<sentry::ClientInitGuard> {
    if read_consent() != "on" {
        return None;
    }
    start()
}

/// Apply a consent change at once: "off" drops every later event, "on"
/// starts the client if the app launched without it.
pub fn apply_consent(value: &str) {
    match value {
        "on" => {
            if let Some(guard) = start() {
                *RUNTIME_GUARD.lock().unwrap_or_else(|e| e.into_inner()) = Some(guard);
            }
        }
        _ => ENABLED.store(false, Ordering::SeqCst),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_removes_names_and_paths() {
        assert_eq!(
            scrub("A file named 'Patient X.pdf' already exists in folder 'Clinic'."),
            "A file named '…' already exists in folder '…'."
        );
        assert_eq!(
            scrub("Your edits are kept at /Users/maria/Kerveros/x.txt."),
            "Your edits are kept at <path>"
        );
        // A path can hold spaces, so it runs to the end of its line.
        assert_eq!(scrub(r"open C:\Users\m\a.txt failed"), "open <path>");
        assert_eq!(
            scrub("Your edits are kept at /Users/maria/Kerveros/Lab results Papadopoulos.pdf."),
            "Your edits are kept at <path>"
        );
        assert_eq!(
            scrub("kept at /x/Lab results.pdf\nThen: retry"),
            "kept at <path>\nThen: retry"
        );
        assert_eq!(
            scrub("A teammate's change removed the upload"),
            "A teammate's change removed the upload"
        );
        assert_eq!(scrub("S3 error: timeout"), "S3 error: timeout");
    }

    #[test]
    fn events_lose_the_host_name_and_stop_when_turned_off() {
        let opts = client_options();
        let before_send = opts.before_send.clone().unwrap();
        let mut event = sentry::protocol::Event {
            server_name: Some("marias-macbook".into()),
            message: Some("could not open 'secret.docx'".into()),
            ..Default::default()
        };
        event.exception.values.push(sentry::protocol::Exception {
            value: Some("kept at /home/maria/x".into()),
            ..Default::default()
        });
        ENABLED.store(true, Ordering::SeqCst);
        let sent = before_send(event.clone()).expect("sent while on");
        assert!(sent.server_name.is_none());
        assert_eq!(sent.message.as_deref(), Some("could not open '…'"));
        assert_eq!(
            sent.exception.values[0].value.as_deref(),
            Some("kept at <path>")
        );
        ENABLED.store(false, Ordering::SeqCst);
        assert!(before_send(event).is_none());
        let breadcrumb = opts.before_breadcrumb.clone().unwrap();
        assert!(breadcrumb(sentry::Breadcrumb::default()).is_none());
    }
}
