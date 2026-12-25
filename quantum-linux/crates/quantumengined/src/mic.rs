//! Keeps the desktop's microphone mute in step with the headset's own.
//!
//! The Quantum 650 mutes itself: its button (or QuantumEngine) silences the
//! microphone before the sound reaches the PC, so the desktop would go on
//! showing a live one. It also holds a "phone mute" key down for as long as it
//! is muted, which Plasma takes for a key being repeated and answers by
//! switching the desktop's mute some 25 times a second; since switching it off
//! on the desktop unmutes the headset too, the button never stays muted. The
//! packaged `70-jbl-quantum.hwdb` takes that key away from the desktop, and
//! this does what the key was for.
//!
//! Only a change on the headset is passed on, and a mute the user had already
//! set on the desktop is left as it was.

use crate::device::Shared;
use crate::output;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

/// How long the headset's state has to hold before it is passed on. Around a
/// change it can announce the old state once more.
const SETTLE: Duration = Duration::from_millis(400);

/// What to do about the desktop's microphone.
#[derive(Debug, PartialEq, Eq)]
enum Action {
    Mute,
    Unmute,
}

/// The headset's last known state, and whether the desktop's mute is ours.
#[derive(Default)]
struct Sync {
    headset: Option<bool>,
    ours: bool,
}

impl Sync {
    /// Takes the headset's state (`None` while it is off, or can't tell) and
    /// says what to do. `desktop_muted` is only asked when it matters.
    ///
    /// While the headset is off nothing changes: unmuting the desktop unmutes
    /// a headset that is back in range, which must stay as the user left it.
    fn step(&mut self, headset: Option<bool>, desktop_muted: impl FnOnce() -> bool) -> Option<Action> {
        let before = self.headset;
        self.headset = headset.or(before);
        match (before, headset) {
            // Found muted: a mute on the desktop is most likely from before
            // this service was restarted.
            (None, Some(true)) => {
                self.ours = true;
                Some(Action::Mute)
            }
            (Some(false), Some(true)) => {
                self.ours = !desktop_muted();
                self.ours.then_some(Action::Mute)
            }
            (Some(true), Some(false)) => std::mem::take(&mut self.ours).then_some(Action::Unmute),
            _ => None,
        }
    }
}

/// Starts the thread. Call the result whenever the headset's state changed.
pub fn spawn(shared: Shared) -> impl Fn() + Send + std::marker::Sync {
    let (changed, changes) = mpsc::channel();
    std::thread::Builder::new()
        .name("mic".into())
        .spawn(move || run(&shared, &changes))
        .expect("failed to start the microphone thread");
    let changed = std::sync::Mutex::new(changed);
    move || {
        let _ = changed.lock().unwrap().send(());
    }
}

fn run(shared: &Shared, changes: &Receiver<()>) {
    let mut sync = Sync::default();
    while changes.recv().is_ok() {
        loop {
            match changes.recv_timeout(SETTLE) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let headset = shared.lock().unwrap().mic_muted;
        if headset.is_none() || headset == sync.headset {
            continue;
        }
        let Ok(Some(node)) = output::find_microphone() else { continue };
        if let Some(action) = sync.step(headset, || is_muted(node)) {
            set_muted(node, action == Action::Mute);
        }
    }
}

fn is_muted(node: u64) -> bool {
    Command::new("wpctl")
        .args(["get-volume", &node.to_string()])
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains("[MUTED]"))
}

fn set_muted(node: u64, muted: bool) {
    let result = Command::new("wpctl")
        .args(["set-mute", &node.to_string(), if muted { "1" } else { "0" }])
        .stdin(Stdio::null())
        .status();
    if !result.as_ref().is_ok_and(|s| s.success()) {
        eprintln!("quantumengined: cannot change the desktop's microphone mute: {result:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_headsets_button_mutes_and_unmutes_the_desktop() {
        let mut s = Sync::default();
        assert_eq!(s.step(Some(false), || unreachable!()), None);
        assert_eq!(s.step(Some(true), || false), Some(Action::Mute));
        assert_eq!(s.step(Some(false), || unreachable!()), Some(Action::Unmute));
        assert_eq!(s.step(Some(false), || unreachable!()), None);
    }

    #[test]
    fn a_mute_set_on_the_desktop_is_left_alone() {
        let mut s = Sync::default();
        s.step(Some(false), || unreachable!());
        assert_eq!(s.step(Some(true), || true), None);
        assert_eq!(s.step(Some(false), || true), None);
    }

    #[test]
    fn a_headset_found_unmuted_changes_nothing() {
        // Someone muted on the desktop before the headset came on stays muted.
        let mut s = Sync::default();
        assert_eq!(s.step(None, || true), None);
        assert_eq!(s.step(Some(false), || true), None);
    }

    #[test]
    fn a_headset_found_muted_mutes_the_desktop_until_it_is_unmuted() {
        let mut s = Sync::default();
        assert_eq!(s.step(Some(true), || unreachable!()), Some(Action::Mute));
        assert_eq!(s.step(Some(false), || unreachable!()), Some(Action::Unmute));
    }

    #[test]
    fn a_muted_headset_that_drops_out_stays_muted() {
        let mut s = Sync::default();
        s.step(Some(false), || unreachable!());
        assert_eq!(s.step(Some(true), || false), Some(Action::Mute));
        assert_eq!(s.step(None, || unreachable!()), None);
        assert_eq!(s.step(Some(true), || unreachable!()), None);
        assert_eq!(s.step(None, || unreachable!()), None);
        assert_eq!(s.step(Some(false), || unreachable!()), Some(Action::Unmute));
    }
}
