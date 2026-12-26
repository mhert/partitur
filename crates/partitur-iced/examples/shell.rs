//! Opens the Partitur window over in-memory fakes, to check the window shell by hand: the
//! system's decorations, the toolbar under them, and the colors following the desktop's
//! light or dark preference.
//!
//! The fake git port answers what the app asks every 100 ms, so the sheets that wait for git
//! load as they do in the app, and what the in-memory store reports, such as a loaded
//! transcript, reaches the app at the same pace, as does the scan of a folder picked to open,
//! read from the real disk.
//!
//! ```text
//! cargo run -p partitur-iced --example shell
//! ```

use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use partitur_core::testing::{
    MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, single_claude,
};
use partitur_core::{App, Clock, GlobalSettings, NoSearch};
use partitur_process::ProcessEnv;
use partitur_widget_host::NoWidgetHost;

/// How often the fake git port answers what waits, and the store's events are passed on.
const GIT_ANSWER_INTERVAL: Duration = Duration::from_millis(100);

/// The clock of the running system, as the binary's adapter reads it.
struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (backends, default) = single_claude();
    let git = MemoryGit::new();
    let memory = MemoryStore::new();
    let files = MemoryFiles::on_disk().with_settings_from(memory.clone());
    let app = App::load(
        Box::new(RecordingBackend::new()),
        Box::new(memory.clone()),
        Box::new(memory.clone()),
        Box::new(git.clone()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(SystemClock),
    )?;
    // Nothing reports backend events or calls tools here; keeping the senders alive keeps
    // the streams open.
    let (_sender, events) = futures::channel::mpsc::unbounded();
    let (_host_sender, host_events) = futures::channel::mpsc::unbounded();
    let (git_sender, git_events) = futures::channel::mpsc::unbounded();
    let (store_sender, store_events) = futures::channel::mpsc::unbounded();
    let (files_sender, files_events) = futures::channel::mpsc::unbounded();
    // The process ends with the window, and the thread with it.
    thread::spawn(move || {
        loop {
            thread::sleep(GIT_ANSWER_INTERVAL);
            for event in git.answer() {
                if git_sender.unbounded_send(event).is_err() {
                    return;
                }
            }
            for event in memory.take_events() {
                if store_sender.unbounded_send(event).is_err() {
                    return;
                }
            }
            for event in files.answer() {
                if files_sender.unbounded_send(event).is_err() {
                    return;
                }
            }
        }
    });
    let (_caller, tool_calls) = futures::channel::mpsc::unbounded();
    // No engine renders widgets here: a tool call's widget falls back to its text.
    let (_engine, widget_events) = futures::channel::mpsc::unbounded();
    // No conversation is searched here: the search panel finds sessions by their titles.
    let (_searcher, search_events) = futures::channel::mpsc::unbounded();
    // The app keeps its default notifier, which shows nothing and so reports nothing.
    let (_notifier, notifier_events) = futures::channel::mpsc::unbounded();
    // No release is looked for here.
    let (_checker, updates_events) = futures::channel::mpsc::unbounded();
    let (_config, config_events) = futures::channel::mpsc::unbounded();
    let (_project_settings, project_settings_events) = futures::channel::mpsc::unbounded();
    partitur_iced::run(
        app,
        events,
        host_events,
        git_events,
        store_events,
        files_events,
        tool_calls,
        Box::new(NoWidgetHost),
        widget_events,
        // Nothing is kept here: a prompt with an image says it cannot be attached.
        std::sync::Arc::new(partitur_core::NoAttachments),
        Box::new(NoSearch),
        search_events,
        notifier_events,
        updates_events,
        config_events,
        project_settings_events,
        partitur_iced::Run::UntilClosed,
        ProcessEnv::ready(Vec::new()),
    )?;
    Ok(())
}
