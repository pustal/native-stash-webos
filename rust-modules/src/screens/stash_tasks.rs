//! **Library tasks**, a page of the Settings stack: start Stash's Scan, Generate, Auto tag and
//! Clean on the server, stop them, and watch the one running.
//!
//! The page never blocks the frame. Starting a task, stopping the queue and reading the queue each
//! run on a worker thread ([`nj_base::task::spawn_small`]) against the current server
//! (`catalog::client_opt`) through `stash::tasks`, and hand their answer back over a channel the
//! page drains on its ticks. While it is open the page reads the queue every
//! [`POLL_EVERY_MS`], which is how its status line follows a scan from start to finish.
//!
//! Clean deletes database entries, so it asks first: the first OK on it only explains what it
//! does, and a second OK on the same row starts it.
use std::borrow::Cow;
use std::sync::mpsc::{Receiver, TryRecvError};
use crate::stash::tasks::{Job, Task};
use crate::ui::form::{Form, FormId, FormSection, FormTable, RowKey, RowKind};
use crate::ui::frame::Budget;
use crate::ui::route_screen::RouteLayout;
use crate::ui::screen::{DrawFrame, Enter, FocusSource, FocusTarget, HitSource, RenderStrategy, Screen, ScreenEvent};
use crate::ui::table::Row;
use crate::ui::table_screen::{Header, TableScreen};
use crate::ui::Rect;
use nj_machine::machine::{Canon, Cx, Delivery, Effects, EntryId, FocusKey, Fx, GroupId, Handled,
    InputEvent, InputKind, InstanceId, Key, LogicalState, Machine, MachineId};
use nj_platform::i18n::msg;
use super::family::{form_activate, form_focus, form_right_target, InnerHost, SettingsPage};
use super::registry::BAND;

/// The page's heartbeat word.
pub(crate) const NAME: &str = "stash-tasks";

/// How often the open page reads Stash's job queue, in milliseconds of the frame clock.
const POLL_EVERY_MS: u32 = 2_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RowId { Scan, Generate, AutoTag, Identify, Clean, Stop, Options }

impl FormId for RowId {
    fn key(&self) -> RowKey {
        RowKey(match self {
            RowId::Scan => 0, RowId::Generate => 1, RowId::AutoTag => 2, RowId::Clean => 3, RowId::Stop => 4,
            RowId::Identify => 5, RowId::Options => 6,
        })
    }
}

impl RowId {
    /// The task a row starts (`None` for Stop and Task options).
    fn task(self) -> Option<Task> {
        Some(match self {
            RowId::Scan => Task::Scan,
            RowId::Generate => Task::Generate,
            RowId::AutoTag => Task::AutoTag,
            RowId::Identify => Task::Identify,
            RowId::Clean => Task::Clean,
            RowId::Stop | RowId::Options => return None,
        })
    }
}

/// What Stash's queue said last.
#[derive(Clone, Debug, PartialEq)]
enum Status {
    /// Not read yet.
    Unknown,
    Idle,
    Running(Job),
}

/// What the page has to say about the viewer's last press, above the queue's status.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Notice { None, Started, Failed, ConfirmClean, NoIdentifySources }

/// How a press went, from the worker.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Outcome { Ok, Failed, NoIdentifySources }

/// The page's rows from plain inputs: every row is a button; Stop is dimmed while nothing runs,
/// and every row while a press is on its way to the server.
fn tasks_form(running: bool, busy: bool) -> Form<RowId, RowId, SettingsPage> {
    let row = |label: &str, detail: &str| Row::new(label).detail(detail).dim(busy);
    let section = FormSection::new("")
        .item(RowId::Scan, RowKind::Button, RowId::Scan, row(msg::settings_stash_tasks_scan(), msg::settings_stash_tasks_scan_detail()))
        .item(RowId::Generate, RowKind::Button, RowId::Generate, row(msg::settings_stash_tasks_generate(), msg::settings_stash_tasks_generate_detail()))
        .item(RowId::AutoTag, RowKind::Button, RowId::AutoTag, row(msg::settings_stash_tasks_auto_tag(), msg::settings_stash_tasks_auto_tag_detail()))
        .item(RowId::Identify, RowKind::Button, RowId::Identify, row(msg::settings_stash_tasks_identify(), msg::settings_stash_tasks_identify_detail()))
        .item(RowId::Clean, RowKind::Button, RowId::Clean, row(msg::settings_stash_tasks_clean(), msg::settings_stash_tasks_clean_detail()))
        .item(RowId::Stop, RowKind::Button, RowId::Stop, row(msg::settings_stash_tasks_stop(), msg::settings_stash_tasks_stop_detail()).dim(busy || !running));
    let options = FormSection::new("").item(RowId::Options, RowKind::Nav(SettingsPage::TaskOptions), RowId::Options,
        Row::new(msg::settings_stash_options_title()).detail(msg::settings_stash_options_detail()).chevron(true));
    Form::new().section(section).section(options)
}

/// The page's text: the notice when there is one, else the queue's status.
fn copy_of(status: &Status, notice: Notice) -> String {
    match notice {
        Notice::ConfirmClean => return msg::settings_stash_tasks_copy_clean_confirm().into(),
        Notice::Failed => return msg::settings_stash_tasks_copy_failed().into(),
        Notice::NoIdentifySources => return msg::settings_stash_tasks_copy_no_identify_sources().into(),
        Notice::Started if !matches!(status, Status::Running(_)) => return msg::settings_stash_tasks_copy_started().into(),
        _ => {}
    }
    match status {
        Status::Running(job) if job.stopping => msg::settings_stash_tasks_copy_stopping(&job.description),
        Status::Running(Job { description, progress: Some(p), .. }) => {
            msg::settings_stash_tasks_copy_progress((p * 100.0).round() as i64, description)
        }
        Status::Running(job) => msg::settings_stash_tasks_copy_running(&job.description),
        Status::Idle | Status::Unknown => msg::settings_stash_tasks_copy_idle().into(),
    }
}

struct State {
    /// The focused row's key — an identity, not a position.
    sel: RowKey,
    status: Status,
    notice: Notice,
    /// A start or a stop is on its way to the server.
    busy: bool,
}

impl LogicalState for State {
    fn write(&self, w: &mut Canon) {
        let status = match &self.status { Status::Unknown => 0, Status::Idle => 1, Status::Running(_) => 2 };
        w.u32(self.sel.0).u8(status).u8(self.notice as u8).bool(self.busy);
        if let Status::Running(job) = &self.status {
            w.str(&job.description).bool(job.stopping);
        }
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("stash-tasks sel={} status={:?} notice={:?} busy={}", self.sel.0, self.status, self.notice, self.busy));
    }
}

pub(crate) struct StashTasksPage {
    entry: EntryId,
    form: FormTable<RowId, RowId, SettingsPage>,
    state: State,
    /// The page's text, rebuilt with the rows.
    copy: String,
    /// The answer to a start or a stop: how it went.
    press: Option<Receiver<Outcome>>,
    /// The answer to a queue read: the running job, or `Err` when it could not be read.
    poll: Option<Receiver<Result<Option<Job>, ()>>>,
    /// When the queue was last asked for, on the frame clock (`Tick::ms`); screens keep no
    /// wall clock of their own.
    polled_at: Option<u32>,
}

impl StashTasksPage {
    pub(crate) fn new(entry: EntryId) -> Self {
        let mut page = Self {
            entry,
            form: FormTable::new(BAND),
            state: State { sel: RowId::Scan.key(), status: Status::Unknown, notice: Notice::None, busy: false },
            copy: String::new(),
            press: None,
            poll: None,
            polled_at: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied().unwrap_or(RowId::Scan);
        let running = matches!(self.state.status, Status::Running(_));
        self.form.table.compact = false;
        self.form.set(tasks_form(running, self.state.busy), Some(&keep));
        self.form.table.list_focused = true;
        self.copy = copy_of(&self.state.status, self.state.notice);
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(Header::new(RouteLayout::screen(), Some(msg::settings_title()),
            msg::settings_stash_tasks_title(), &self.copy), &self.form.table, GroupId(0), self.entry).keyed(&self.form)
    }

    fn changed(&mut self, fx: &mut Effects<'_, InnerHost>) {
        self.rebuild();
        fx.invalidate(nj_machine::present::Provenance::Input);
    }

    /// Start a task or stop the queue on a worker; the answer lands in [`Self::poll_press`].
    fn send(&mut self, task: Option<Task>) {
        let (reply, answer) = std::sync::mpsc::channel();
        let started = nj_base::task::spawn_small("stash-task", move || {
            let Some(client) = crate::catalog::client_opt() else {
                let _ = reply.send(Outcome::Failed);
                return;
            };
            let result = match task {
                // Identify says so when it has nothing to look scenes up in.
                Some(Task::Identify) => match crate::stash::task_options::run_identify(client) {
                    Err(crate::stash::task_options::IdentifyError::NoSources) => {
                        let _ = reply.send(Outcome::NoIdentifySources);
                        return;
                    }
                    Err(crate::stash::task_options::IdentifyError::Gql(e)) => Err(e),
                    Ok(()) => Ok(()),
                },
                Some(task) => crate::stash::tasks::start(client, task),
                None => crate::stash::tasks::stop_all(client),
            };
            if let Err(e) = &result {
                nj_base::eventlog::log(&format!("stash: a library task was refused: {}", crate::stash::tasks::describe(e)));
            }
            let _ = reply.send(if result.is_ok() { Outcome::Ok } else { Outcome::Failed });
        });
        if started {
            self.press = Some(answer);
            self.state.busy = true;
        } else {
            self.state.notice = Notice::Failed;
        }
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(id) = form_activate(&self.form, key, fx) else { return };
        if self.state.busy { return; }
        match id {
            RowId::Stop if !matches!(self.state.status, Status::Running(_)) => return,
            // A door to the options page (pushed by `form_activate`); nothing to start.
            RowId::Options => return,
            // Clean deletes database entries: the first OK explains, the second starts it.
            RowId::Clean if self.state.notice != Notice::ConfirmClean => {
                self.state.notice = Notice::ConfirmClean;
            }
            _ => {
                self.state.notice = Notice::None;
                self.send(id.task());
            }
        }
        self.changed(fx);
    }

    /// Drain a start or stop's answer. `true` when something changed.
    fn poll_press(&mut self) -> bool {
        let Some(answer) = &self.press else { return false };
        let outcome = match answer.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Disconnected) => Outcome::Failed,
            Err(TryRecvError::Empty) => return false,
        };
        self.press = None;
        self.state.busy = false;
        self.state.notice = match outcome {
            Outcome::Ok => Notice::Started,
            Outcome::Failed => Notice::Failed,
            Outcome::NoIdentifySources => Notice::NoIdentifySources,
        };
        // Read the queue again at once, so the line follows the press.
        self.polled_at = None;
        true
    }

    /// Ask for the queue when the last answer is old enough, and drain an answer that arrived.
    /// `true` when something changed.
    fn poll_queue(&mut self, now_ms: u32) -> bool {
        if let Some(answer) = &self.poll {
            let read = match answer.try_recv() {
                Ok(read) => read,
                Err(TryRecvError::Disconnected) => Err(()),
                Err(TryRecvError::Empty) => return false,
            };
            self.poll = None;
            let before = (self.state.status.clone(), self.state.notice);
            match read {
                Ok(Some(job)) => self.state.status = Status::Running(job),
                Ok(None) => self.state.status = Status::Idle,
                // A failed read keeps the last status; the press's own notice says what failed.
                Err(()) => {}
            }
            return before != (self.state.status.clone(), self.state.notice);
        }
        if self.polled_at.is_some_and(|at| now_ms.wrapping_sub(at) < POLL_EVERY_MS) {
            return false;
        }
        self.polled_at = Some(now_ms);
        let (reply, answer) = std::sync::mpsc::channel();
        let started = nj_base::task::spawn_small("stash-jobs", move || {
            let read = crate::catalog::client_opt().ok_or(()).and_then(|client| crate::stash::tasks::current(client).map_err(|_| ()));
            let _ = reply.send(read);
        });
        if started {
            self.poll = Some(answer);
        }
        false
    }
}

impl Machine<InnerHost> for StashTasksPage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Mount => {
                fx.push(Fx::Deliver(
                    MachineId::Instance(InstanceId(0)),
                    Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                        focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: self.state.sel.0 }),
                    })),
                ));
                Handled::Yes
            }
            ScreenEvent::Tick(t) => {
                let pressed = self.poll_press();
                let polled = self.poll_queue(t.ms);
                if pressed || polled {
                    self.changed(fx);
                }
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
                    // Moving off Clean takes its question back.
                    if key != self.state.sel && self.state.notice == Notice::ConfirmClean {
                        self.state.notice = Notice::None;
                        self.changed(fx);
                    }
                    self.state.sel = key;
                }
                Handled::Yes
            }
            ScreenEvent::Activate(key) => { self.activate(*key, fx); Handled::Yes }
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key: Key::Right, at_edge: true, .. }, .. }) => {
                if let Some(key) = cx.focus.current.and_then(|k| form_right_target(&self.form, k.elem)) {
                    self.activate(key, fx);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

crate::focusable_via_view!(StashTasksPage, InnerHost, view);

impl Screen<InnerHost> for StashTasksPage {
    fn name(&self) -> &'static str { NAME }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        crate::ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_follows_the_queue_unless_a_press_has_something_to_say() {
        let running = Status::Running(Job { description: "Scanning...".into(), progress: Some(0.5), stopping: false });
        assert!(copy_of(&running, Notice::None).contains("50"));
        assert!(copy_of(&running, Notice::None).contains("Scanning..."));
        assert_eq!(copy_of(&Status::Idle, Notice::None), msg::settings_stash_tasks_copy_idle());
        assert_eq!(copy_of(&Status::Idle, Notice::Started), msg::settings_stash_tasks_copy_started());
        assert!(copy_of(&running, Notice::Started).contains("Scanning..."), "once it runs, the line says so");
        assert_eq!(copy_of(&running, Notice::ConfirmClean), msg::settings_stash_tasks_copy_clean_confirm());
        assert_eq!(copy_of(&Status::Idle, Notice::Failed), msg::settings_stash_tasks_copy_failed());
        let stopping = Status::Running(Job { description: "Scanning...".into(), progress: None, stopping: true });
        assert_eq!(copy_of(&stopping, Notice::None), msg::settings_stash_tasks_copy_stopping("Scanning..."));
    }

    /// Every row of the page, and every line of its text, fits its column in every language the
    /// app ships (a cut line is shown with an ellipsis on the television).
    #[test]
    fn every_row_fits_its_column_in_every_language() {
        use nj_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
        let mut out = Vec::new();
        for language in SHIPPED {
            let _guard = language_on_this_thread_for_test(language);
            for (running, busy) in [(false, false), (true, false), (true, true)] {
                let mut form = FormTable::<RowId, RowId, SettingsPage>::new(BAND);
                form.table.compact = false;
                form.set(tasks_form(running, busy), None);
                out.extend(form.table.app_fit_failures(RouteLayout::screen().sectioned_table().w, &format!("{} tasks", language.tag())));
            }
        }
        crate::ui::table::assert_no_fit_failures(&out);
    }

    #[test]
    fn every_row_but_stop_starts_a_task() {
        assert_eq!(RowId::Scan.task(), Some(Task::Scan));
        assert_eq!(RowId::Clean.task(), Some(Task::Clean));
        assert_eq!(RowId::Stop.task(), None);
        assert_eq!(RowId::Identify.task(), Some(Task::Identify));
        assert_eq!(RowId::Options.task(), None);
        let keys: Vec<u32> = [RowId::Scan, RowId::Generate, RowId::AutoTag, RowId::Clean, RowId::Stop, RowId::Identify, RowId::Options].iter().map(|r| r.key().0).collect();
        assert_eq!(keys, [0, 1, 2, 3, 4, 5, 6]);
    }
}
