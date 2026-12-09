//! Keeps the computer awake while something is playing.
//!
//! A screen saver, a display-off timer or an automatic suspend firing in the middle of an
//! episode is the most annoying thing a player can do, and a person watching rarely touches the
//! keyboard, so the system sees them as idle. This asks the operating system not to sleep for as
//! long as playback is active and gives the request back as soon as it stops.
//!
//! * Video keeps the screen on ([`Need::Screen`]).
//! * Audio only keeps the computer from suspending but lets the screen lock and turn off
//!   ([`Need::System`]).
//!
//! [`WakeGuard`] holds the state machine (platform independent and unit tested); the part that
//! talks to the system is a [`Backend`] chosen per platform:
//!
//! | System  | How                                                                            |
//! |---------|--------------------------------------------------------------------------------|
//! | Linux   | logind inhibitor + `org.freedesktop.ScreenSaver` + GNOME session manager       |
//! | Windows | `SetThreadExecutionState`                                                      |
//! | macOS   | `caffeinate -w <pid>`, which ends by itself even if the app crashes            |

use std::time::{Duration, Instant};

/// How long playback may stay inactive before the request is given back. It covers the gap
/// between two episodes, seeking on a slow drive and a drive that is briefly disconnected.
pub const RELEASE_GRACE: Duration = Duration::from_secs(25);

/// What playback needs the computer to stay awake for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Video on screen: keep the display on and the system awake.
    Screen,
    /// Audio only: the system must not suspend, but the screen may turn off.
    System,
}

impl Need {
    /// Short text some systems show to the user next to our name ("why is it not sleeping?").
    pub fn reason(self) -> &'static str {
        match self {
            Need::Screen => "Reproduciendo video",
            Need::System => "Reproduciendo audio",
        }
    }
}

/// The part that talks to the operating system.
pub trait Backend {
    /// Starts (or replaces the previous) request.
    fn acquire(&mut self, need: Need);
    /// Gives the request back. Must be harmless when nothing is held.
    fn release(&mut self);
}

/// Decides when to ask the system to stay awake and when to give it back.
pub struct WakeGuard<B: Backend = Native> {
    backend: B,
    grace: Duration,
    held: Option<Need>,
    inactive_since: Option<Instant>,
}

impl WakeGuard<Native> {
    pub fn new() -> Self {
        Self::with_backend(Native::new(), RELEASE_GRACE)
    }
}

impl Default for WakeGuard<Native> {
    fn default() -> Self {
        Self::new()
    }
}

impl<B: Backend> WakeGuard<B> {
    pub fn with_backend(backend: B, grace: Duration) -> Self {
        Self {
            backend,
            grace,
            held: None,
            inactive_since: None,
        }
    }

    /// What is currently being held.
    pub fn held(&self) -> Option<Need> {
        self.held
    }

    /// Call every frame with what playback needs right now (`None` when it is not playing).
    /// Cheap: it only talks to the system when something changes. Returns when it must be
    /// called again even if nothing else repaints (a release is pending).
    pub fn update(&mut self, now: Instant, want: Option<Need>) -> Option<Duration> {
        match (want, self.held) {
            (Some(need), held) => {
                self.inactive_since = None;
                if held != Some(need) {
                    self.backend.acquire(need);
                    self.held = Some(need);
                }
                None
            }
            (None, None) => None,
            (None, Some(_)) => {
                let since = *self.inactive_since.get_or_insert(now);
                let waited = now.saturating_duration_since(since);
                if waited >= self.grace {
                    self.release();
                    None
                } else {
                    Some(self.grace - waited)
                }
            }
        }
    }

    /// Gives the request back right away (closing the app, leaving the player on purpose).
    pub fn release(&mut self) {
        if self.held.take().is_some() {
            self.backend.release();
        }
        self.inactive_since = None;
    }
}

impl<B: Backend> Drop for WakeGuard<B> {
    fn drop(&mut self) {
        self.release();
    }
}

// ---------------------------------------------------------------------------------------------
// Linux: D-Bus
// ---------------------------------------------------------------------------------------------

#[cfg(target_os = "linux")]
pub use linux::Native;

#[cfg(target_os = "linux")]
mod linux {
    //! One worker thread owns every D-Bus connection and the locks taken, so the interface
    //! never waits for the bus. Several mechanisms are tried at once because desktops listen
    //! to different ones; having at least one succeed is enough:
    //!
    //! * `org.freedesktop.login1.Manager.Inhibit` (system bus): systemd-based idle daemons
    //!   (hypridle, Noctalia's idle lock...) and logind's own idle action. For audio it is a
    //!   `sleep` lock, so the screen can still turn off.
    //! * `org.freedesktop.ScreenSaver.Inhibit` (session bus): KDE, Xfce, Cinnamon, MATE, hypridle.
    //! * `org.gnome.SessionManager.Inhibit` (session bus): GNOME and friends.
    //!
    //! Every lock is bound to our connection, so if the app dies the system frees it.

    use std::sync::mpsc::{self, Receiver, Sender};

    use zbus::blocking::Connection;
    use zbus::zvariant::OwnedFd;

    use super::{Backend, Need};

    const APP_NAME: &str = "OrganiCursos";
    const APP_ID: &str = "organicursos";

    /// `org.gnome.SessionManager` flags.
    const GNOME_SUSPEND: u32 = 4;
    const GNOME_IDLE: u32 = 8;

    enum Message {
        Hold(Need),
        Release,
    }

    pub struct Native {
        sender: Option<Sender<Message>>,
    }

    impl Native {
        pub fn new() -> Self {
            Self { sender: None }
        }

        fn send(&mut self, message: Message) {
            if self.sender.is_none() {
                if matches!(message, Message::Release) {
                    return;
                }
                let (sender, receiver) = mpsc::channel();
                let spawned = std::thread::Builder::new()
                    .name("organicursos-wake".into())
                    .spawn(move || worker(receiver));
                if let Err(err) = spawned {
                    tracing::debug!("No se pudo iniciar el hilo de reposo: {err}");
                    return;
                }
                self.sender = Some(sender);
            }
            if let Some(sender) = &self.sender {
                let _ = sender.send(message);
            }
        }
    }

    impl Backend for Native {
        fn acquire(&mut self, need: Need) {
            self.send(Message::Hold(need));
        }

        fn release(&mut self) {
            self.send(Message::Release);
        }
    }

    fn worker(receiver: Receiver<Message>) {
        let mut buses = Buses::default();
        let mut held = Held::default();
        // Ends when the guard (and its sender) is dropped.
        while let Ok(mut message) = receiver.recv() {
            while let Ok(newer) = receiver.try_recv() {
                message = newer; // only the latest state matters
            }
            held.release(&buses);
            held = match message {
                Message::Hold(need) => Held::acquire(&mut buses, need),
                Message::Release => Held::default(),
            };
        }
        held.release(&buses);
    }

    #[derive(Default)]
    struct Buses {
        system: Option<Connection>,
        session: Option<Connection>,
    }

    impl Buses {
        fn system(&mut self) -> Option<&Connection> {
            if self.system.is_none() {
                self.system = connect("sistema", Connection::system());
            }
            self.system.as_ref()
        }

        fn session(&mut self) -> Option<&Connection> {
            if self.session.is_none() {
                self.session = connect("de sesión", Connection::session());
            }
            self.session.as_ref()
        }
    }

    fn connect(name: &str, result: zbus::Result<Connection>) -> Option<Connection> {
        match result {
            Ok(connection) => Some(connection),
            Err(err) => {
                tracing::debug!("Sin bus {name} para evitar la suspensión: {err}");
                None
            }
        }
    }

    #[derive(Default)]
    struct Held {
        /// Closing the descriptor releases the logind lock.
        logind: Option<OwnedFd>,
        /// (object path, cookie)
        screensaver: Option<(&'static str, u32)>,
        gnome: Option<u32>,
    }

    impl Held {
        fn acquire(buses: &mut Buses, need: Need) -> Self {
            let reason = need.reason();
            let mut held = Held::default();
            let mut active: Vec<&str> = Vec::new();

            if let Some(system) = buses.system() {
                let what = match need {
                    Need::Screen => "idle",
                    Need::System => "sleep",
                };
                held.logind = logind_inhibit(system, what, reason);
                if held.logind.is_some() {
                    active.push("logind");
                }
            }
            if let Some(session) = buses.session() {
                if need == Need::Screen {
                    held.screensaver = screensaver_inhibit(session, reason);
                    if held.screensaver.is_some() {
                        active.push("ScreenSaver");
                    }
                }
                let flags = match need {
                    Need::Screen => GNOME_SUSPEND | GNOME_IDLE,
                    Need::System => GNOME_SUSPEND,
                };
                held.gnome = gnome_inhibit(session, flags, reason);
                if held.gnome.is_some() {
                    active.push("GNOME");
                }
            }
            if active.is_empty() {
                tracing::info!("No hay ningún servicio que impida la suspensión; el equipo podría dormirse.");
            } else {
                tracing::debug!("Suspensión bloqueada ({reason}) mediante: {}", active.join(", "));
            }
            held
        }

        fn release(&mut self, buses: &Buses) {
            self.logind = None;
            if let (Some((path, cookie)), Some(session)) = (self.screensaver.take(), buses.session.as_ref()) {
                let _ = session.call_method(
                    Some("org.freedesktop.ScreenSaver"),
                    path,
                    Some("org.freedesktop.ScreenSaver"),
                    "UnInhibit",
                    &(cookie,),
                );
            }
            if let (Some(cookie), Some(session)) = (self.gnome.take(), buses.session.as_ref()) {
                let _ = session.call_method(
                    Some("org.gnome.SessionManager"),
                    "/org/gnome/SessionManager",
                    Some("org.gnome.SessionManager"),
                    "Uninhibit",
                    &(cookie,),
                );
            }
        }
    }

    /// Calling a name nobody owns could start an unrelated service that is merely activatable.
    fn name_has_owner(connection: &Connection, name: &str) -> bool {
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "NameHasOwner",
                &(name,),
            )
            .ok()
            .and_then(|reply| reply.body().deserialize::<bool>().ok())
            .unwrap_or(false)
    }

    fn logind_inhibit(system: &Connection, what: &str, reason: &str) -> Option<OwnedFd> {
        let reply = system
            .call_method(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1",
                Some("org.freedesktop.login1.Manager"),
                "Inhibit",
                &(what, APP_NAME, reason, "block"),
            )
            .map_err(|err| tracing::debug!("logind no aceptó el bloqueo: {err}"))
            .ok()?;
        reply.body().deserialize::<OwnedFd>().ok()
    }

    fn screensaver_inhibit(session: &Connection, reason: &str) -> Option<(&'static str, u32)> {
        if !name_has_owner(session, "org.freedesktop.ScreenSaver") {
            return None;
        }
        // Most implementations answer on both paths; KDE historically used the short one.
        ["/org/freedesktop/ScreenSaver", "/ScreenSaver"]
            .into_iter()
            .find_map(|path| {
                let reply = session
                    .call_method(
                        Some("org.freedesktop.ScreenSaver"),
                        path,
                        Some("org.freedesktop.ScreenSaver"),
                        "Inhibit",
                        &(APP_NAME, reason),
                    )
                    .ok()?;
                Some((path, reply.body().deserialize::<u32>().ok()?))
            })
    }

    fn gnome_inhibit(session: &Connection, flags: u32, reason: &str) -> Option<u32> {
        if !name_has_owner(session, "org.gnome.SessionManager") {
            return None;
        }
        let reply = session
            .call_method(
                Some("org.gnome.SessionManager"),
                "/org/gnome/SessionManager",
                Some("org.gnome.SessionManager"),
                "Inhibit",
                &(APP_ID, 0u32, reason, flags),
            )
            .ok()?;
        reply.body().deserialize::<u32>().ok()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Against whichever service answers `org.freedesktop.ScreenSaver` in this session
        /// (hypridle, KDE, Xfce...): `cargo test screensaver -- --ignored --nocapture`.
        #[test]
        #[ignore = "needs a session bus with a ScreenSaver service; run by hand"]
        fn screensaver_service_accepts_and_releases_our_lock() {
            let session = Connection::session().expect("session bus");
            let (path, cookie) =
                screensaver_inhibit(&session, "Reproduciendo video").expect("the service should hand out a cookie");
            println!("ScreenSaver respondió en {path} con la cookie {cookie}");
            let reply = session.call_method(
                Some("org.freedesktop.ScreenSaver"),
                path,
                Some("org.freedesktop.ScreenSaver"),
                "UnInhibit",
                &(cookie,),
            );
            assert!(reply.is_ok(), "UnInhibit failed: {reply:?}");
        }

        #[test]
        fn a_name_nobody_owns_is_reported_as_missing() {
            // Without a session bus the connection itself fails, which is fine for this check.
            if let Ok(session) = Connection::session() {
                assert!(!name_has_owner(&session, "org.organicursos.NadieEstaAqui"));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------------------------

#[cfg(windows)]
pub use windows::Native;

#[cfg(windows)]
mod windows {
    //! `SetThreadExecutionState` applies to the calling thread, and the guard is only driven
    //! from the interface thread, so asking and giving back happen on the same one.

    use super::{Backend, Need};

    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
    const ES_CONTINUOUS: u32 = 0x8000_0000;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    pub struct Native;

    impl Native {
        pub fn new() -> Self {
            Self
        }
    }

    impl Backend for Native {
        fn acquire(&mut self, need: Need) {
            let mut flags = ES_CONTINUOUS | ES_SYSTEM_REQUIRED;
            if need == Need::Screen {
                flags |= ES_DISPLAY_REQUIRED;
            }
            // SAFETY: plain Win32 call without pointers.
            unsafe { SetThreadExecutionState(flags) };
        }

        fn release(&mut self) {
            // SAFETY: as above; ES_CONTINUOUS alone clears the previous request.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        }
    }
}

// ---------------------------------------------------------------------------------------------
// macOS
// ---------------------------------------------------------------------------------------------

#[cfg(target_os = "macos")]
pub use macos::Native;

#[cfg(target_os = "macos")]
mod macos {
    //! `caffeinate` ships with macOS and `-w` makes it quit when our process does, even after a
    //! crash, so nothing can stay awake forever by mistake.

    use std::process::{Child, Command, Stdio};

    use super::{Backend, Need};

    pub struct Native {
        child: Option<Child>,
    }

    impl Native {
        pub fn new() -> Self {
            Self { child: None }
        }
    }

    impl Backend for Native {
        fn acquire(&mut self, need: Need) {
            self.release();
            let flags: &[&str] = match need {
                Need::Screen => &["-d", "-i"], // display + idle system sleep
                Need::System => &["-i"],
            };
            let spawned = Command::new("/usr/bin/caffeinate")
                .args(flags)
                .arg("-w")
                .arg(std::process::id().to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            match spawned {
                Ok(child) => self.child = Some(child),
                Err(err) => tracing::debug!("No se pudo iniciar caffeinate: {err}"),
            }
        }

        fn release(&mut self) {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    impl Drop for Native {
        fn drop(&mut self) {
            self.release();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Everything else (BSDs...): nothing to do.
// ---------------------------------------------------------------------------------------------

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub use other::Native;

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod other {
    use super::{Backend, Need};

    pub struct Native;

    impl Native {
        pub fn new() -> Self {
            Self
        }
    }

    impl Backend for Native {
        fn acquire(&mut self, _need: Need) {}
        fn release(&mut self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    enum Call {
        Acquire(Need),
        Release,
    }

    #[derive(Clone, Default)]
    struct Recorder(Rc<RefCell<Vec<Call>>>);

    impl Backend for Recorder {
        fn acquire(&mut self, need: Need) {
            self.0.borrow_mut().push(Call::Acquire(need));
        }
        fn release(&mut self) {
            self.0.borrow_mut().push(Call::Release);
        }
    }

    fn guard(grace_secs: u64) -> (WakeGuard<Recorder>, Recorder, Instant) {
        let recorder = Recorder::default();
        (
            WakeGuard::with_backend(recorder.clone(), Duration::from_secs(grace_secs)),
            recorder,
            Instant::now(),
        )
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn asks_once_while_playing() {
        let (mut guard, calls, t0) = guard(25);
        for i in 0..100 {
            assert_eq!(guard.update(t0 + secs(i), Some(Need::Screen)), None);
        }
        assert_eq!(*calls.0.borrow(), vec![Call::Acquire(Need::Screen)]);
        assert_eq!(guard.held(), Some(Need::Screen));
    }

    #[test]
    fn does_nothing_when_nothing_plays() {
        let (mut guard, calls, t0) = guard(25);
        assert_eq!(guard.update(t0, None), None);
        assert!(calls.0.borrow().is_empty());
    }

    #[test]
    fn keeps_the_lock_through_short_gaps_between_episodes() {
        let (mut guard, calls, t0) = guard(25);
        guard.update(t0, Some(Need::Screen));
        // The episode ends, the next one is still loading...
        assert_eq!(guard.update(t0 + secs(10), None), Some(secs(25)));
        assert_eq!(guard.update(t0 + secs(20), None), Some(secs(15)));
        // ...and playing again before the grace runs out: nothing was given back.
        assert_eq!(guard.update(t0 + secs(30), Some(Need::Screen)), None);
        assert_eq!(*calls.0.borrow(), vec![Call::Acquire(Need::Screen)]);
        // The gap counts from scratch the next time.
        assert_eq!(guard.update(t0 + secs(40), None), Some(secs(25)));
    }

    #[test]
    fn gives_the_lock_back_after_the_grace_period() {
        let (mut guard, calls, t0) = guard(25);
        guard.update(t0, Some(Need::Screen));
        assert!(guard.update(t0 + secs(5), None).is_some());
        assert_eq!(guard.update(t0 + secs(30), None), None);
        assert_eq!(guard.held(), None);
        assert_eq!(*calls.0.borrow(), vec![Call::Acquire(Need::Screen), Call::Release]);
        // Nothing more to give back.
        assert_eq!(guard.update(t0 + secs(60), None), None);
        assert_eq!(calls.0.borrow().len(), 2);
    }

    #[test]
    fn switching_between_video_and_audio_replaces_the_request() {
        let (mut guard, calls, t0) = guard(25);
        guard.update(t0, Some(Need::Screen));
        guard.update(t0 + secs(1), Some(Need::System));
        guard.update(t0 + secs(2), Some(Need::System));
        assert_eq!(
            *calls.0.borrow(),
            vec![Call::Acquire(Need::Screen), Call::Acquire(Need::System)]
        );
        assert_eq!(guard.held(), Some(Need::System));
    }

    #[test]
    fn release_is_immediate_and_idempotent() {
        let (mut guard, calls, t0) = guard(25);
        guard.update(t0, Some(Need::Screen));
        guard.release();
        guard.release();
        assert_eq!(*calls.0.borrow(), vec![Call::Acquire(Need::Screen), Call::Release]);
    }

    #[test]
    fn dropping_the_guard_gives_everything_back() {
        let (mut guard, calls, t0) = guard(25);
        guard.update(t0, Some(Need::System));
        drop(guard);
        assert_eq!(*calls.0.borrow(), vec![Call::Acquire(Need::System), Call::Release]);
    }

    /// Talks to the real system bus: `cargo test wake -- --ignored --nocapture`.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs a systemd session; run by hand"]
    fn logind_lists_our_lock_while_held() {
        fn listing() -> String {
            let out = std::process::Command::new("systemd-inhibit")
                .args(["--list", "--no-pager"])
                .output()
                .expect("systemd-inhibit");
            String::from_utf8_lossy(&out.stdout).to_string()
        }
        let mut native = Native::new();
        native.acquire(Need::Screen);
        std::thread::sleep(Duration::from_millis(1500));
        let during = listing();
        println!("{during}");
        let line = during
            .lines()
            .find(|l| l.contains("OrganiCursos"))
            .expect("logind should list an OrganiCursos inhibitor");
        assert!(line.contains("idle") && line.contains("block"), "{line}");

        native.acquire(Need::System);
        std::thread::sleep(Duration::from_millis(1500));
        let audio = listing();
        let line = audio.lines().find(|l| l.contains("OrganiCursos")).expect("audio lock");
        assert!(line.contains("sleep") && !line.contains("idle"), "{line}");

        native.release();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!listing().contains("OrganiCursos"), "the lock must be gone");
    }
}
