//! Pure menu text and glyph selection, tested on every OS.

use crate::autostart;
use crate::engine::{Outcome, State, SwitchReport};

use super::icon::Glyph;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    Mac,
    Windows,
}

pub const OS: Os = if cfg!(target_os = "macos") {
    Os::Mac
} else if cfg!(windows) {
    Os::Windows
} else {
    Os::Linux
};

/// Status line when the config file could not be read or parsed.
pub const CONFIG_ERROR: &str = "Config error — see log";
/// The last switch's detail is cut here.
const MAX_DETAIL: usize = 60;

/// `s`, cut to `max` characters plus "…".
pub fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// The first menu line: state, or for a blocked state a short reason and what to do.
pub fn status_line(s: &State, os: Os) -> String {
    match s {
        State::Discovering => "Hostflip: discovering",
        State::Ready => "Hostflip: ready",
        State::Unarmed(_) => "Keyboard not armed — reconnect it",
        State::Unsupported(_) => "Keyboard not supported — no Easy-Switch signal",
        State::PermissionDenied(_) => match os {
            Os::Linux => "Linux: no access to the receiver — run install.sh",
            Os::Mac => "macOS: allow Input Monitoring for Hostflip",
            Os::Windows => "Windows: access to the receiver denied — see log",
        },
        State::Paused => "Hostflip: paused",
        State::NoReceiver => "Hostflip: no receiver",
        State::NoKeyboard => "Hostflip: waiting for keyboard",
        State::TwoKeyboards => "Two keyboards online — switch one off",
    }
    .into()
}

/// Tooltip for a status line: always names the app.
pub fn tooltip(status_line: &str) -> String {
    if status_line.starts_with("Hostflip") {
        status_line.into()
    } else {
        format!("Hostflip: {status_line}")
    }
}

pub fn last_line(last: Option<&SwitchReport>) -> String {
    let Some(r) = last else {
        return "Last switch: none yet".into();
    };
    let head = format!("Last switch: to channel {}", r.to as u16 + 1);
    let word = match r.outcome {
        Outcome::Ok => return format!("{head}, ok"),
        Outcome::NoFollowers => return format!("{head}, no follower online"),
        Outcome::Partial => "partly failed",
        Outcome::Failed => "failed",
        Outcome::Cancelled => "cancelled",
        Outcome::NotFollowed => "not followed",
    };
    format!("{head}, {word}: {}", clip(&r.detail, MAX_DETAIL))
}

fn switch_failed(last: Option<&SwitchReport>) -> bool {
    last.is_some_and(|r| matches!(r.outcome, Outcome::Failed | Outcome::Partial))
}

/// Paused wins; then blocked states and a failed last switch show the warning glyph.
pub fn glyph(s: &State, last: Option<&SwitchReport>) -> Glyph {
    match s {
        State::Paused => Glyph::Paused,
        State::PermissionDenied(_) | State::Unsupported(_) | State::TwoKeyboards => Glyph::Warning,
        _ if switch_failed(last) => Glyph::Warning,
        _ => Glyph::Ready,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginClick {
    Toggle,
    /// macOS: open System Settings > Login Items.
    Approve,
    Nothing,
}

#[derive(Debug, PartialEq, Eq)]
pub struct LoginView {
    pub text: String,
    pub enabled: bool,
    pub checked: bool,
    pub click: LoginClick,
}

pub fn login(s: &autostart::State) -> LoginView {
    let v = |text: String, enabled, checked, click| LoginView {
        text,
        enabled,
        checked,
        click,
    };
    match s {
        autostart::State::Enabled => v("Start at login".into(), true, true, LoginClick::Toggle),
        autostart::State::Disabled => v("Start at login".into(), true, false, LoginClick::Toggle),
        autostart::State::RequiresApproval => v(
            "Start at login — approve in System Settings…".into(),
            true,
            false,
            LoginClick::Approve,
        ),
        autostart::State::Unavailable(why) => v(
            clip(&format!("Start at login ({why})"), 70),
            false,
            false,
            LoginClick::Nothing,
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn report(outcome: Outcome, detail: &str) -> SwitchReport {
        SwitchReport {
            at: Instant::now(),
            to: 1,
            outcome,
            detail: detail.into(),
        }
    }

    #[test]
    fn permission_text_names_the_fix_per_os() {
        let s = State::PermissionDenied("Bolt: permission denied".into());
        assert_eq!(
            status_line(&s, Os::Linux),
            "Linux: no access to the receiver — run install.sh"
        );
        assert!(status_line(&s, Os::Mac).contains("Input Monitoring"));
        assert!(status_line(&s, Os::Windows).starts_with("Windows:"));
        assert_eq!(
            status_line(&State::TwoKeyboards, Os::Linux),
            "Two keyboards online — switch one off"
        );
        for s in [
            State::Unarmed("x".into()),
            State::Unsupported("x".into()),
            State::PermissionDenied("x".into()),
        ] {
            assert!(!status_line(&s, OS).contains("(see log)"), "{s}");
        }
        assert_eq!(status_line(&State::Ready, OS), "Hostflip: ready");
    }

    #[test]
    fn tooltip_always_names_the_app() {
        assert_eq!(tooltip("Hostflip: ready"), "Hostflip: ready");
        assert_eq!(
            tooltip(CONFIG_ERROR),
            "Hostflip: Config error — see log".to_string()
        );
    }

    #[test]
    fn last_line_shows_the_clipped_detail_of_a_failure() {
        assert_eq!(last_line(None), "Last switch: none yet");
        assert_eq!(
            last_line(Some(&report(
                Outcome::Ok,
                "MX Master 3S -> ch2 acked after 40 ms"
            ))),
            "Last switch: to channel 2, ok"
        );
        assert_eq!(
            last_line(Some(&report(Outcome::NoFollowers, "no follower online"))),
            "Last switch: to channel 2, no follower online"
        );
        assert_eq!(
            last_line(Some(&report(Outcome::NotFollowed, "two keyboards online"))),
            "Last switch: to channel 2, not followed: two keyboards online"
        );
        let long =
            "MX Master 3S -> ch2 failed: no ack and still linked after 3000 ms; retry dropped";
        let l = last_line(Some(&report(Outcome::Failed, long)));
        assert!(l.starts_with("Last switch: to channel 2, failed: MX Master 3S"));
        assert!(l.ends_with('…'));
        let detail = l.split_once("failed: ").unwrap().1;
        assert_eq!(detail.chars().count(), 61);
    }

    #[test]
    fn clip_counts_characters_not_bytes() {
        assert_eq!(clip("äöü", 2), "äö…");
        assert_eq!(clip("äöü", 3), "äöü");
    }

    #[test]
    fn warning_glyph_for_blocked_states_and_failed_switches() {
        let failed = report(Outcome::Failed, "x");
        let partial = report(Outcome::Partial, "x");
        let ok = report(Outcome::Ok, "x");
        assert_eq!(glyph(&State::Ready, None), Glyph::Ready);
        assert_eq!(glyph(&State::Ready, Some(&ok)), Glyph::Ready);
        assert_eq!(glyph(&State::Ready, Some(&failed)), Glyph::Warning);
        assert_eq!(glyph(&State::NoKeyboard, Some(&partial)), Glyph::Warning);
        assert_eq!(
            glyph(&State::Ready, Some(&report(Outcome::Cancelled, "x"))),
            Glyph::Ready
        );
        for s in [
            State::PermissionDenied("x".into()),
            State::Unsupported("x".into()),
            State::TwoKeyboards,
        ] {
            assert_eq!(glyph(&s, None), Glyph::Warning, "{s}");
        }
        assert_eq!(glyph(&State::Paused, Some(&failed)), Glyph::Paused);
        assert_eq!(glyph(&State::Discovering, None), Glyph::Ready);
        assert_eq!(glyph(&State::NoReceiver, None), Glyph::Ready);
    }

    #[test]
    fn login_item_per_autostart_state() {
        use autostart::State as A;
        let on = login(&A::Enabled);
        assert_eq!(
            (on.checked, on.enabled, on.click),
            (true, true, LoginClick::Toggle)
        );
        let off = login(&A::Disabled);
        assert_eq!(off.text, "Start at login");
        assert_eq!((off.checked, off.click), (false, LoginClick::Toggle));
        let ask = login(&A::RequiresApproval);
        assert_eq!(ask.text, "Start at login — approve in System Settings…");
        assert_eq!((ask.checked, ask.enabled), (false, true));
        assert_eq!(ask.click, LoginClick::Approve);
        let na = login(&A::Unavailable("requires the installed app".into()));
        assert_eq!(na.text, "Start at login (requires the installed app)");
        assert_eq!(
            (na.enabled, na.checked, na.click),
            (false, false, LoginClick::Nothing)
        );
    }
}
