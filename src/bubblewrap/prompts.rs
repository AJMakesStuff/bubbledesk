//! Recognising the questions Bubblewrap asks on its terminal. Detection works
//! on the rendered screen around the cursor, not on the raw byte stream, and
//! anything unrecognised is left to the user in the embedded terminal.

use super::runner::{Event, Responder, RunContext};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptKind {
    Host,
    StartUrl,
    Name,
    LauncherName,
    PackageId,
    VersionCode,
    DisplayMode,
    Orientation,
    ThemeColor,
    BackgroundColor,
    IconUrl,
    MaskableIconUrl,
    MonochromeIconUrl,
    Shortcuts,
    PlayBilling,
    LocationDelegation,
    KeyPath,
    KeyAlias,
    CreateKey,
    KeystorePassword,
    KeyPassword,
    NewVersionName,
    UpdateProject,
    CreateDirectory,
    InstallJdk,
    InstallSdk,
    SdkTerms,
    JdkPath,
    SdkPath,
    SdkManagerLicense,
    Unknown,
}

/// Message texts from `@bubblewrap/cli/dist/lib/strings.js`.
const KNOWN: &[(&str, PromptKind)] = &[
    ("Domain:", PromptKind::Host),
    ("URL path:", PromptKind::StartUrl),
    ("Application name:", PromptKind::Name),
    ("Short name:", PromptKind::LauncherName),
    ("Application ID:", PromptKind::PackageId),
    ("Starting version code", PromptKind::VersionCode),
    ("Display mode:", PromptKind::DisplayMode),
    ("Orientation:", PromptKind::Orientation),
    ("Status bar color:", PromptKind::ThemeColor),
    ("Splash screen color:", PromptKind::BackgroundColor),
    ("Maskable icon URL:", PromptKind::MaskableIconUrl),
    ("Monochrome icon URL:", PromptKind::MonochromeIconUrl),
    ("Icon URL:", PromptKind::IconUrl),
    ("Include app shortcuts?", PromptKind::Shortcuts),
    ("Include support for Play Billing?", PromptKind::PlayBilling),
    (
        "Request geolocation permission?",
        PromptKind::LocationDelegation,
    ),
    ("Key store location:", PromptKind::KeyPath),
    ("Key name:", PromptKind::KeyAlias),
    ("Do you want to create one now?", PromptKind::CreateKey),
    ("Password for the Key Store:", PromptKind::KeystorePassword),
    ("Password for the Key:", PromptKind::KeyPassword),
    (
        "versionName for the new App version:",
        PromptKind::NewVersionName,
    ),
    (
        "There are changes in twa-manifest.json",
        PromptKind::UpdateProject,
    ),
    ("install the JDK", PromptKind::InstallJdk),
    ("install the Android SDK", PromptKind::InstallSdk),
    ("Android SDK terms and conditions", PromptKind::SdkTerms),
    ("Path to your existing JDK", PromptKind::JdkPath),
    ("Path to your existing Android SDK", PromptKind::SdkPath),
];

#[derive(Clone, Debug)]
pub struct Prompt {
    pub kind: PromptKind,
    /// The question as shown on screen.
    pub message: String,
    /// The surrounding screen, e.g. the licence text being accepted.
    pub context: String,
    /// Validation complaint shown by Bubblewrap, if the last answer failed.
    pub error: Option<String>,
}

impl PromptKind {
    pub fn is_password(self) -> bool {
        matches!(self, Self::KeystorePassword | Self::KeyPassword)
    }
    pub fn is_confirm(self) -> bool {
        matches!(
            self,
            Self::Shortcuts
                | Self::PlayBilling
                | Self::LocationDelegation
                | Self::CreateKey
                | Self::UpdateProject
                | Self::CreateDirectory
                | Self::InstallJdk
                | Self::InstallSdk
                | Self::SdkTerms
                | Self::SdkManagerLicense
        )
    }
}

/// The question currently waiting for input, if any.
pub fn detect(screen: &vt100::Screen) -> Option<Prompt> {
    let (cursor_row, _) = screen.cursor_position();
    let (_, cols) = screen.size();
    let rows: Vec<String> = screen.rows(0, cols).collect();
    let cursor_row = usize::from(cursor_row).min(rows.len().saturating_sub(1));
    let context = rows[..=cursor_row].join("\n").trim().to_string();
    // Inquirer prints a rejected answer's complaint below the cursor.
    let error = rows
        .iter()
        .skip(cursor_row + 1)
        .take(2)
        .filter_map(|r| r.trim().strip_prefix(">>").map(|e| e.trim().to_string()))
        // The "Generating Android Project" progress bar also starts with ">>".
        .find(|e| !e.starts_with('['));

    // `sdkmanager` asks about licences with its own plain prompt.
    let current = rows[cursor_row].trim();
    if current.contains("(y/N):") && !current.starts_with('?') {
        return Some(Prompt {
            kind: PromptKind::SdkManagerLicense,
            message: current.to_string(),
            context,
            error: None,
        });
    }

    // Inquirer prompts start with "? ". Lists put the cursor below the question.
    let start = (0..=cursor_row)
        .rev()
        .take(14)
        .find(|&i| rows[i].starts_with("? "))?;
    let message = rows[start][2..].trim().to_string();
    let kind = if message.starts_with("Directory") && message.contains("does not exist") {
        PromptKind::CreateDirectory
    } else {
        KNOWN
            .iter()
            .find(|(needle, _)| message.contains(needle))
            .map_or(PromptKind::Unknown, |(_, kind)| *kind)
    };
    // Known questions are only answered once (see `PromptResponder`), but an
    // unrecognised one changes its text when answered. Treat it as waiting only
    // while it holds the cursor. Long questions are wrapped by Bubblewrap over
    // several lines, so this must not be required of known ones.
    let live = start == cursor_row
        || ["(y/N)", "(Y/n)"].iter().any(|h| current.ends_with(h))
        || rows[start..=cursor_row]
            .iter()
            .any(|r| r.contains('❯') || r.contains("(Use arrow keys)"));
    if kind == PromptKind::Unknown && !live {
        return None;
    }
    Some(Prompt {
        kind,
        message,
        context,
        error,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// Type this text and press Enter. Empty accepts the default.
    Text(String),
    Yes,
    No,
    /// Let the user decide.
    AskUser,
}

/// Answers prompts from a policy and hands everything else to the user.
pub struct PromptResponder<F: FnMut(PromptKind) -> Answer> {
    policy: F,
    last: Option<(PromptKind, String, bool)>,
    /// A question whose answer was rejected; the user is correcting it.
    correcting: Option<(PromptKind, String)>,
}

impl<F: FnMut(PromptKind) -> Answer> PromptResponder<F> {
    pub fn new(policy: F) -> Self {
        Self {
            policy,
            last: None,
            correcting: None,
        }
    }
}

impl<F: FnMut(PromptKind) -> Answer> Responder for PromptResponder<F> {
    fn respond(&mut self, screen: &vt100::Screen, ctx: &RunContext) {
        let Some(prompt) = detect(screen) else {
            return;
        };
        // The same question stays on screen while it is typed and validated.
        let key_text = match prompt.kind {
            PromptKind::Unknown => prompt.message.clone(),
            PromptKind::SdkManagerLicense => prompt.context.clone(),
            _ => String::new(),
        };
        let key = (prompt.kind, key_text, prompt.error.is_some());
        if self.last.as_ref() == Some(&key) {
            return;
        }
        // A licence redraw after answering must not ask twice.
        if prompt.kind == PromptKind::SdkManagerLicense && !prompt.context.trim_end().ends_with(':')
        {
            return;
        }
        let question = (key.0, key.1.clone());
        self.last = Some(key);
        if prompt.error.is_some() {
            self.correcting = Some(question);
        } else if self.correcting.as_ref() == Some(&question) {
            // The complaint disappears while they type. Answering now would
            // splice the automatic answer into theirs.
            return;
        } else {
            self.correcting = None;
        }
        let answer = if prompt.error.is_some() {
            Answer::AskUser
        } else {
            (self.policy)(prompt.kind)
        };
        let sent = match answer {
            Answer::Text(t) => ctx.input.send(format!("{t}\r").as_bytes()),
            Answer::Yes => ctx.input.send(b"y\r"),
            Answer::No => ctx.input.send(b"n\r"),
            Answer::AskUser => false,
        };
        if !sent {
            ctx.emit(Event::Ask(prompt));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(text: &str) -> vt100::Parser {
        let mut p = vt100::Parser::new(40, 160, 0);
        p.process(text.replace('\n', "\r\n").as_bytes());
        p
    }

    #[test]
    fn detects_the_active_inquirer_prompt() {
        let p = screen("? Domain: example.com\n? URL path: (/) ");
        let found = detect(p.screen()).unwrap();
        assert_eq!(found.kind, PromptKind::StartUrl);

        let list = screen("? Display mode: (Use arrow keys)\n❯ standalone\n  fullscreen");
        assert_eq!(detect(list.screen()).unwrap().kind, PromptKind::DisplayMode);

        let maskable = screen("? Maskable icon URL: ");
        assert_eq!(
            detect(maskable.screen()).unwrap().kind,
            PromptKind::MaskableIconUrl
        );
    }

    #[test]
    fn reports_validation_errors_and_unknown_questions() {
        let p = screen("? Application ID: bad\n>> packageId must have 2 sections\u{1b}[A");
        let found = detect(p.screen()).unwrap();
        assert!(found.error.is_some());
        let p = screen("? Something brand new? (y/N) ");
        assert_eq!(detect(p.screen()).unwrap().kind, PromptKind::Unknown);
        assert!(detect(screen("just output\n").screen()).is_none());
    }

    #[test]
    fn answers_a_question_wrapped_over_several_lines() {
        let p = screen(
            "? Key store location: (/a/long/folder/\nprojects/Bubble\nDemo/android.keystore) ",
        );
        assert_eq!(detect(p.screen()).unwrap().kind, PromptKind::KeyPath);
    }

    #[test]
    fn output_after_an_answer_is_not_another_question() {
        let events = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = events.clone();
        let ctx = RunContext::new(move |_| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let mut responder = PromptResponder::new(|_| Answer::AskUser);
        responder.respond(screen("? Key name: ").screen(), &ctx);
        let after = screen("? Key name: android\nGenerating Android Project.\n >> [░░░░] 0%");
        assert!(detect(after.screen()).unwrap().error.is_none());
        responder.respond(after.screen(), &ctx);
        assert_eq!(events.load(std::sync::atomic::Ordering::SeqCst), 1);
        let answered = screen("? Something brand new? Yes\nworking\n");
        assert!(detect(answered.screen()).is_none());
    }

    #[test]
    fn never_answers_over_a_correction_in_progress() {
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = asked.clone();
        let ctx = RunContext::new(move |_| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let mut policy_calls = 0;
        let mut responder = PromptResponder::new(|_| {
            policy_calls += 1;
            Answer::AskUser
        });
        let rejected = screen("? Application ID: bad\n>> invalid\u{1b}[A");
        responder.respond(screen("? Application ID: ").screen(), &ctx);
        responder.respond(rejected.screen(), &ctx);
        responder.respond(screen("? Application ID: ba").screen(), &ctx);
        responder.respond(rejected.screen(), &ctx);
        assert_eq!(policy_calls, 1);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn detects_sdk_licence_question() {
        let p = screen("License android-sdk-license:\nterms...\nAccept? (y/N): ");
        assert_eq!(
            detect(p.screen()).unwrap().kind,
            PromptKind::SdkManagerLicense
        );
    }
}
