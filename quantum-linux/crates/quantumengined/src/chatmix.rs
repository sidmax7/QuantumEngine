//! Game/chat mixing for a headset whose dial only reports where it is.
//!
//! On Windows a Quantum 650 has a Game and a Chat output, and its dial turns
//! one down against the other. On Linux it is a single stereo output, so the
//! mixing is done here: a "QuantumEngine Chat" output is added for the voice
//! chat app, and everything else that plays on the headset is game.
//!
//! ```text
//! QuantumEngine Chat ─ gain ──────────────────────┐
//!                                                 ├─ headset
//! anything played on the headset ─ gain ─ (EQ) ───┘
//! ```
//!
//! The game side is a WirePlumber smart filter in front of the headset's
//! output, as the EQ is, so nothing has to be pointed at it, the headset stays
//! the default output, and its volume still turns both sides up and down. The
//! chat side is a smart filter too, though in front of nothing: WirePlumber
//! never sends a smart filter's own sound through the others unless they share
//! a target, so chat reaches the headset without passing the game filter, or
//! the EQ, which leaves an 810's chat output alone as well.
//!
//! One thread owns the graph; everything else reads [`State`] and sends
//! [`Command`]s, as with the EQ and surround.

use crate::device::Shared;
use crate::eq::pipewire::Target;
use crate::notifier::Notifier;
use crate::output;
use crate::pwgraph::{self, quoted, Graph};
use crate::settings;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const GAME: &str = "quantumengine_game";
const CHAT: &str = "quantumengine_chat";
const WATCH_EVERY: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Where the dial counts as centred: both sides at full level.
const CENTRE: u8 = 8;

#[derive(Clone, Debug)]
pub struct State {
    pub enabled: bool,
    /// Why it isn't working, or empty when it is (or is off).
    pub status: String,
}

pub type Reply<T> = Sender<Result<T, String>>;

pub enum Command {
    Enable(bool, Reply<bool>),
    /// Something about the headset changed, maybe its dial.
    Follow,
}

#[derive(Clone)]
pub struct Handle {
    state: Arc<Mutex<State>>,
    commands: Sender<Command>,
}

impl Handle {
    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    pub fn send(&self, cmd: Command) {
        let _ = self.commands.send(cmd);
    }

    pub fn call<T>(&self, make: impl FnOnce(Reply<T>) -> Command) -> Result<T, String> {
        let (reply, rx) = mpsc::channel();
        self.commands.send(make(reply)).map_err(|_| "the game/chat thread has stopped".to_string())?;
        rx.recv().map_err(|_| "no reply from the game/chat thread".to_string())?
    }
}

pub fn no_reply<T>() -> Reply<T> {
    mpsc::channel().0
}

/// Starts the thread, applying the saved setting straight away.
pub fn spawn(shared: Shared, notifier: Notifier) -> Handle {
    let state = Arc::new(Mutex::new(State { enabled: settings::load().chat_mix.enabled, status: String::new() }));
    let (commands, rx) = mpsc::channel();
    let worker = Worker { state: state.clone(), shared, notifier, running: None, dial: CENTRE, retry_at: None };
    std::thread::Builder::new()
        .name("chatmix".into())
        .spawn(move || worker.run(rx))
        .expect("failed to start the game/chat thread");
    Handle { state, commands }
}

struct Running {
    graph: Graph,
    /// The headset sink it plays into.
    target: String,
    /// The PipeWire ids of the two sinks.
    game: u64,
    chat: u64,
}

struct Worker {
    state: Arc<Mutex<State>>,
    shared: Shared,
    notifier: Notifier,
    running: Option<Running>,
    /// The dial position the levels are set for.
    dial: u8,
    retry_at: Option<Instant>,
}

impl Worker {
    fn run(mut self, commands: Receiver<Command>) {
        self.apply();
        loop {
            match commands.recv_timeout(WATCH_EVERY) {
                Ok(Command::Enable(on, reply)) => {
                    let result = settings::update(|s| s.chat_mix.enabled = on).map(|_| {
                        self.state.lock().unwrap().enabled = on;
                        on
                    });
                    if result.is_ok() {
                        self.retry_at = None;
                        self.apply();
                    }
                    drop(reply.send(result));
                    self.notifier.notify();
                }
                Ok(Command::Follow) => self.follow(),
                Err(RecvTimeoutError::Timeout) => self.watch(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Moves the levels to where the dial is. While the headset is off its
    /// last position holds.
    fn follow(&mut self) {
        let Some(dial) = self.shared.lock().unwrap().dial else { return };
        if dial == self.dial {
            return;
        }
        self.dial = dial;
        let Some(running) = &self.running else { return };
        let (game, chat) = levels(dial);
        for (node, level) in [(running.game, game), (running.chat, chat)] {
            if let Err(e) = pwgraph::set_props(node, &props(level)) {
                eprintln!("quantumengined: game/chat dial: {e}");
                // Most likely PipeWire restarted; the next look starts it again.
                self.running = None;
                return;
            }
        }
    }

    /// Follows the headset's dongle coming and going, and restarts a graph
    /// that died.
    fn watch(&mut self) {
        if !self.state.lock().unwrap().enabled {
            return;
        }
        let target = headset().ok().flatten().map(|o| o.node_name);
        let healthy = self.running.as_mut().is_some_and(|r| {
            r.graph.is_running()
                && Some(&r.target) == target.as_ref()
                && pwgraph::node_id(GAME).is_ok_and(|id| id == Some(r.game))
                && pwgraph::node_id(CHAT).is_ok_and(|id| id == Some(r.chat))
        });
        if !healthy && (self.retry_at.is_none_or(|t| Instant::now() >= t) || target.is_none()) {
            self.apply();
        }
    }

    fn apply(&mut self) {
        self.running = None;
        let enabled = self.state.lock().unwrap().enabled;
        let result = if enabled { self.start() } else { Ok(()) };
        let status = result.err().unwrap_or_default();
        let changed = {
            let mut state = self.state.lock().unwrap();
            let changed = state.status != status;
            if changed && !status.is_empty() {
                eprintln!("quantumengined: game/chat dial: {status}");
            }
            state.status = status;
            changed
        };
        if changed {
            self.notifier.notify();
        }
    }

    fn start(&mut self) -> Result<(), String> {
        let Some(output) = headset()? else {
            return Err("Waiting for the headset's dongle.".into());
        };
        if let Some(dial) = self.shared.lock().unwrap().dial {
            self.dial = dial;
        }
        self.retry_at = Some(Instant::now() + RETRY_AFTER);
        let conf = config((GAME, CHAT), &Target::of(&output), &output.node_name, levels(self.dial));
        // The chat sink is the second of the two to appear.
        let graph = Graph::start(CHAT, "the PipeWire game/chat filter", &conf)?;
        let game = pwgraph::node_id(GAME)?.ok_or("the PipeWire game filter did not appear")?;
        let chat = pwgraph::node_id(CHAT)?.ok_or("the PipeWire chat output disappeared")?;
        self.running = Some(Running { graph, target: output.node_name, game, chat });
        self.retry_at = None;
        Ok(())
    }
}

/// The headset's output, if it is one that needs this: an output of its own
/// for chat means the headset mixes the two itself.
fn headset() -> Result<Option<output::Output>, String> {
    match output::find()? {
        Some(o) if o.profile.contains("game") => Err("This headset mixes game and chat by itself.".into()),
        found => Ok(found),
    }
}

/// How loud game and chat are with the dial at `dial` (0 all chat, 16 all
/// game). Both are at full level in the middle; from there one goes down as
/// the dial moves to the other, along the curve desktop volume sliders use.
fn levels(dial: u8) -> (f64, f64) {
    let side = |distance: u8| (f64::from(distance.min(CENTRE)) / f64::from(CENTRE)).powi(3);
    (side(dial), side((2 * CENTRE).saturating_sub(dial)))
}

fn props(level: f64) -> String {
    format!("{{ params = [ \"gain:Gain 1\" {level:.6} ] }}")
}

fn config((game, chat): (&str, &str), headset: &Target, node: &str, levels: (f64, f64)) -> String {
    let card = quoted(&headset.card);
    let profile = quoted(&headset.profile);
    let filter = |name: &str, description: &str, level: f64, capture: &str, playback: &str| {
        format!(
            r#"  {{ name = libpipewire-module-filter-chain
    args = {{
      node.description = {description}
      media.name = {description}
      filter.graph = {{
        nodes = [
          {{ type = builtin label = mixer name = gain control = {{ "Gain 1" = {level:.6} }} }}
        ]
        inputs = [ "gain:In 1" ]
        outputs = [ "gain:Out" ]
      }}
      audio.channels = 2
      audio.position = [ FL FR ]
      capture.props = {{
        node.name = {name}
        media.class = Audio/Sink
        filter.smart = true
        filter.smart.name = {name}
{capture}      }}
      playback.props = {{
        node.name = {output}
        node.passive = true
        stream.dont-remix = true
{playback}      }}
    }}
  }}
"#,
            name = quoted(name),
            output = quoted(&format!("{name}.output")),
            description = quoted(description),
        )
    };
    let game = filter(
        game,
        "QuantumEngine Game",
        levels.0,
        &format!("        filter.smart.target = {{ alsa.card_name = {card} device.profile.name = {profile} }}\n"),
        "",
    );
    let chat = filter(
        chat,
        "QuantumEngine Chat",
        levels.1,
        // Matches no output, so nothing is routed through this unasked; an app
        // told to play here does.
        "        filter.smart.targetable = true\n        filter.smart.target = { node.name = \"quantumengine-no-output\" }\n",
        &format!("        target.object = {}\n", quoted(node)),
    );
    format!(
        r#"# Written by quantumengined; regenerated every time the game/chat dial starts.
context.properties = {{ log.level = 0 }}
context.spa-libs = {{
  audio.convert.* = audioconvert/libspa-audioconvert
  support.* = support/libspa-support
}}
context.modules = [
  {{ name = libpipewire-module-rt args = {{ }} flags = [ ifexists nofail ] }}
  {{ name = libpipewire-module-protocol-native }}
  {{ name = libpipewire-module-client-node }}
  {{ name = libpipewire-module-adapter }}
{game}{chat}]
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dial_turns_one_side_down_and_leaves_the_other() {
        assert_eq!(levels(8), (1.0, 1.0));
        assert_eq!(levels(16), (1.0, 0.0));
        assert_eq!(levels(0), (0.0, 1.0));
        assert_eq!(levels(12), (1.0, 0.125));
        assert_eq!(levels(4), (0.125, 1.0));
        for dial in 0..16 {
            let (now, next) = (levels(dial), levels(dial + 1));
            assert!(next.0 >= now.0 && next.1 <= now.1, "{dial}");
        }
    }

    #[test]
    fn game_is_a_filter_on_the_headset_and_chat_goes_around_it() {
        let headset = Target { card: "JBL Quantum 650 Wireless".into(), profile: "analog-stereo".into() };
        let conf = config(("g", "c"), &headset, "alsa_output.650", (1.0, 0.125));
        let (game, chat) = conf.split_once("node.description = \"QuantumEngine Chat\"").unwrap();
        assert!(game.contains("filter.smart.target = { alsa.card_name = \"JBL Quantum 650 Wireless\" device.profile.name = \"analog-stereo\" }"));
        assert!(game.contains("\"Gain 1\" = 1.000000") && !game.contains("target.object") && !game.contains("targetable"));
        assert!(chat.contains("filter.smart = true") && chat.contains("filter.smart.targetable = true"));
        assert!(chat.contains("target.object = \"alsa_output.650\"") && !chat.contains("alsa.card_name"));
        assert!(chat.contains("\"Gain 1\" = 0.125000"));
    }
}
