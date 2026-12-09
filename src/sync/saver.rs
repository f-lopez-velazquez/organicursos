//! Background progress persistence.
//!
//! The UI never blocks on disk: it hands progress snapshots to this thread.
//! * SQLite receives every snapshot right away (coalesced per lesson).
//! * The portable vault on the course's own drive is refreshed on checkpoints (pause, lesson
//!   change, leaving the player, exit) and at most every 30 s while playing, and only for the
//!   course that changed.
//!
//! A drive that disappears mid-write only produces a warning: the local database already has
//! the progress and the drive watcher re-syncs the vault when the drive comes back.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::db::Database;
use crate::models::SaveProgressInput;
use crate::sync::write_library_vault_for_courses;

const VAULT_DEBOUNCE: Duration = Duration::from_secs(30);

enum Message {
    Save {
        input: SaveProgressInput,
        checkpoint: bool,
    },
    /// Notes, bookmarks, favorites or completion marks changed for a course.
    Touch {
        course_id: i64,
        checkpoint: bool,
    },
    Flush(Sender<()>),
    Shutdown,
}

struct DirtyLibrary {
    since: Instant,
    courses: HashSet<i64>,
    urgent: bool,
}

pub struct ProgressSaver {
    tx: Sender<Message>,
}

impl ProgressSaver {
    pub fn spawn(database: Arc<Database>) -> Self {
        let (tx, rx) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("organicursos-saver".into())
            .spawn(move || run(database, rx));
        if let Err(err) = spawned {
            tracing::error!("No se pudo iniciar el guardado en segundo plano: {err}");
        }
        Self { tx }
    }

    /// Queues a progress snapshot. `checkpoint` also refreshes the portable vault right away.
    pub fn save(&self, input: SaveProgressInput, checkpoint: bool) {
        let _ = self.tx.send(Message::Save { input, checkpoint });
    }

    /// Marks a course's portable state as changed (notes, bookmarks, marks, favorites).
    pub fn touch_course(&self, course_id: i64, checkpoint: bool) {
        let _ = self.tx.send(Message::Touch {
            course_id,
            checkpoint,
        });
    }

    /// Writes everything pending and waits up to `timeout`. Returns false on timeout.
    pub fn flush(&self, timeout: Duration) -> bool {
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(Message::Flush(ack_tx)).is_err() {
            return false;
        }
        ack_rx.recv_timeout(timeout).is_ok()
    }
}

impl Drop for ProgressSaver {
    fn drop(&mut self) {
        // Never join: a dying drive could block the final vault write and freeze shutdown.
        // `flush` with a timeout is called before the app exits.
        let _ = self.tx.send(Message::Shutdown);
    }
}

fn run(database: Arc<Database>, rx: Receiver<Message>) {
    let mut dirty: HashMap<i64, DirtyLibrary> = HashMap::new();
    let mut locations: HashMap<i64, (i64, i64)> = HashMap::new();
    let mut course_libraries: HashMap<i64, i64> = HashMap::new();

    loop {
        let mut batch = Vec::new();
        let mut shutdown = false;
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(message) => batch.push(message),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => shutdown = true,
        }
        while let Ok(message) = rx.try_recv() {
            batch.push(message);
        }

        let mut saves: Vec<(SaveProgressInput, bool)> = Vec::new();
        let mut acks = Vec::new();
        for message in batch {
            match message {
                Message::Save { input, checkpoint } => {
                    if let Some(existing) = saves
                        .iter_mut()
                        .find(|(queued, _)| queued.lesson_id == input.lesson_id)
                    {
                        let capture =
                            existing.0.capture_watch_history || input.capture_watch_history;
                        let completed = existing.0.completed || input.completed;
                        let urgent = existing.1 || checkpoint;
                        *existing = (input, urgent);
                        existing.0.capture_watch_history = capture;
                        existing.0.completed = completed;
                    } else {
                        saves.push((input, checkpoint));
                    }
                }
                Message::Touch {
                    course_id,
                    checkpoint,
                } => {
                    let library_id = match course_libraries.get(&course_id) {
                        Some(id) => Some(*id),
                        None => database
                            .get_library_id_for_course(course_id)
                            .ok()
                            .flatten()
                            .inspect(|id| {
                                course_libraries.insert(course_id, *id);
                            }),
                    };
                    if let Some(library_id) = library_id {
                        mark_dirty(&mut dirty, library_id, course_id, checkpoint);
                    }
                }
                Message::Flush(ack) => acks.push(ack),
                Message::Shutdown => shutdown = true,
            }
        }

        for (input, checkpoint) in saves {
            let lesson_id = input.lesson_id;
            if let Err(err) = database.save_progress(input) {
                tracing::warn!("No se pudo guardar el progreso de la clase {lesson_id}: {err}");
                continue;
            }
            let location = match locations.get(&lesson_id) {
                Some(location) => Some(*location),
                None => database.lesson_location(lesson_id).ok().flatten().inspect(|loc| {
                    locations.insert(lesson_id, *loc);
                }),
            };
            if let Some((library_id, course_id)) = location {
                mark_dirty(&mut dirty, library_id, course_id, checkpoint);
            }
        }

        let force = shutdown || !acks.is_empty();
        write_due_vaults(&database, &mut dirty, force);
        for ack in acks {
            let _ = ack.send(());
        }
        if shutdown {
            break;
        }
    }
}

fn mark_dirty(dirty: &mut HashMap<i64, DirtyLibrary>, library_id: i64, course_id: i64, urgent: bool) {
    let entry = dirty.entry(library_id).or_insert_with(|| DirtyLibrary {
        since: Instant::now(),
        courses: HashSet::new(),
        urgent: false,
    });
    entry.courses.insert(course_id);
    entry.urgent |= urgent;
}

fn write_due_vaults(database: &Database, dirty: &mut HashMap<i64, DirtyLibrary>, force: bool) {
    let due: Vec<i64> = dirty
        .iter()
        .filter(|(_, state)| force || state.urgent || state.since.elapsed() >= VAULT_DEBOUNCE)
        .map(|(library_id, _)| *library_id)
        .collect();
    for library_id in due {
        let Some(state) = dirty.remove(&library_id) else {
            continue;
        };
        let courses: Vec<i64> = state.courses.into_iter().collect();
        if let Err(err) = write_library_vault_for_courses(database, library_id, Some(&courses)) {
            tracing::warn!("No se pudo actualizar el estado portable de la biblioteca {library_id}: {err}");
        }
    }
}
