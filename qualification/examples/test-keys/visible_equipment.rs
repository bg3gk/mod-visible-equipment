//! Only consume events appended by this renderer after each posted action.
use super::{Notification, Target, send};
use gatekit_game::{launch, profile, validate_private_handle};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
enum Step {
    Inventory,
    Open,
    Dismiss,
}

impl Step {
    fn key(self) -> &'static str {
        match self {
            Self::Inventory => "i",
            _ => "shift-f11",
        }
    }

    fn observed(self, lines: &str) -> io::Result<bool> {
        let mut shortcut = false;
        for line in lines.split_terminator('\n') {
            let Some((_, message)) = line.split_once(' ') else {
                continue;
            };
            if message == "Settings shortcut Shift+F11 received" {
                shortcut = true;
            }
            if message.starts_with("Settings unavailable")
                || message.contains("disabled after UI failure")
                || message.starts_with("Settings shortcut discarded")
            {
                return Err(io::Error::other(message.to_owned()));
            }
            match self {
                Self::Inventory if message.trim_end() == "Mounted inventory controls" => {
                    return Ok(true);
                }
                Self::Dismiss if shortcut && message.starts_with("Settings dismissed on ") => {
                    return Ok(true);
                }
                Self::Open if shortcut && message.starts_with("Settings opened on ") => {
                    let Some((_, record)) = message.split_once("(IsOpen) locale=") else {
                        continue;
                    };
                    let Some((locale, text)) = record.split_once(" status=") else {
                        continue;
                    };
                    let Some((status, tabs)) = text.split_once(" tabs=") else {
                        continue;
                    };
                    let valid = |s: &str| {
                        s.starts_with('"')
                            && s.ends_with('"')
                            && s.len() > 2
                            && !s.contains("settings.")
                            && !s.contains("inventory.")
                    };
                    if locale.is_empty() || !valid(status) || !valid(tabs.trim_end()) {
                        return Err(io::Error::other(
                            "Missing locale or unresolved Noesis control text",
                        ));
                    }
                    return Ok(true);
                }
                _ => {}
            }
        }
        Ok(false)
    }
}

pub(super) fn verify(target: &Target, view: &Path, session: &str, action: &str) -> io::Result<()> {
    let steps: &[Step] = match action {
        "ve-inventory" => &[Step::Inventory, Step::Open],
        "ve-open" => &[Step::Open],
        "ve-close" => &[Step::Dismiss],
        _ => {
            return Err(io::Error::other(
                "Expected ve-inventory, ve-open or ve-close",
            ));
        }
    };
    let pid = target.pid();
    let dir = profile::resolve(&view.join("GateKit/Player/Mods/gwynerva/visible-equipment"))?;
    let path = dir.join("client.log");
    let watch = Notification::watch(&dir, false)?;
    let mut file = File::open(&path)?;
    validate_private_handle(&file, &path)?;
    let mut history = String::new();
    (&mut file).take(2 << 20).read_to_string(&mut history)?;
    let started = history
        .lines()
        .rev()
        .find(|line| line.contains(" Visible Equipment ") && line.contains(" / pid="));
    if !started.is_some_and(|line| line.ends_with(&format!(" / pid={pid}")))
        || history.len() >= 1 << 20
    {
        return Err(io::Error::other(
            "No current VE startup record or log has reached its limit",
        ));
    }
    for &step in steps {
        if launch::current(view)? != (session.to_owned(), pid) {
            return Err(io::Error::other("Session changed before input"));
        }
        send(target, pid, step.key())?;
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut appended = vec![];
        loop {
            (&mut file).take(65536).read_to_end(&mut appended)?;
            if appended.len() > 65536 {
                return Err(io::Error::other("VE event interval exceeded 64 KiB"));
            }
            if let Some(end) = appended.iter().rposition(|b| *b == b'\n') {
                let lines = std::str::from_utf8(&appended[..=end]).map_err(io::Error::other)?;
                if step.observed(lines)? {
                    print!("{lines}");
                    break;
                }
            }
            if let Err(e) = watch.wait(deadline) {
                return Err(io::Error::other(format!(
                    "No VE confirmation after {}. {e}. {}",
                    step.key(),
                    String::from_utf8_lossy(&appended)
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_input_and_populated_noesis_text() {
        let open = "2 Settings opened on CharacterSheet (IsOpen) locale=ru status=\"Профиль\" tabs=\"Персонажи › Общие\"\n";
        assert!(!Step::Open.observed(open).unwrap());
        let lines = format!("1 Settings shortcut Shift+F11 received\n{open}");
        assert!(Step::Open.observed(&lines).unwrap());
        assert!(
            Step::Open
                .observed(&lines.replace("Профиль", "settings.profile"))
                .is_err()
        );
        assert!(Step::Open.observed(&lines.replace("Профиль", "")).is_err());
        assert!(!Step::Dismiss.observed(&lines).unwrap());
    }
}
