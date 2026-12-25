//! **The text editor**: one of a Stash scene's text fields, or a name to search for, typed on the
//! TV's keyboard.
//!
//! Presented over Settings when a text row of a scene's editor, a links page's *Add* row, or a
//! marker's Title, Time or Tag row is pressed (`screens::stash_edit` asks with
//! `LoopReq::EditText`). A field opens on its current text (`stash::edit::current`, or the marker
//! being made, `stash::edit::draft`); a search opens empty, and its OK hands the name to the page
//! that asked (`stash::edit::set_query`), which lists what Stash has of that name. A marker being
//! made keeps what is typed until *Create marker*; everything else saves on OK. With the keyboard up:
//!
//! * takes the keyboard's typing, Left/Right to move the caret, Backspace and Clear;
//! * **OK** (the remote's, or the keyboard's own Enter) saves the field to Stash on a worker and
//!   closes once Stash took it; a date that is not `YYYY-MM-DD` says so instead of saving;
//! * **BACK** closes the keyboard if it is up, and otherwise closes the editor without saving.
//!
//! What is typed never reaches the logical state or the log: the canon carries its length only.
use std::ffi::CString;
use std::sync::mpsc::{Receiver, TryRecvError};
use crate::stash::edit::{self, Change, EditError, Find, Item, ItemFields, Link, MarkerField, TextField};
use crate::ui::label::{HAlign, Label, VAlign};
use crate::ui::text_buffer::TextBuffer;
use crate::ui::theme;
use crate::ui::{Painter, Rect};
use nj_machine::machine::{Canon, Cx, Delivery, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled,
    InputKind, InstanceId, Key, LogicalState, Machine, MachineId, NavOp, TextEdit};
use nj_platform::i18n::msg;

/// The surface's name (its heartbeat word, and how the loop knows typed text is for it).
pub(crate) const NAME: &str = "text_edit";

/// What is typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextTarget {
    /// One of the scene's text fields, saved to Stash on OK.
    Field(TextField),
    /// A name to look for among Stash's studios, performers or tags.
    Find(Find),
    /// A marker's title or time (`0` is the marker being made).
    Marker(MarkerField, u64),
    /// A page's URL to scrape the item from.
    ScrapeUrl,
    /// A number or text setting of a Stash plugin: the plugin's position in
    /// `stash::plugins::current`, and the setting's among its settings. The argument's item is
    /// not used; OK hands the text to the plugin's page (`stash::plugins::set_typed`), which
    /// checks and saves it.
    PluginSetting(u32, u32),
    /// A field of the stash-box server being added (`stash::stash_box`'s draft). The argument's
    /// item is not used; OK puts the text in the draft. An API key is drawn as dots.
    StashBox(crate::stash::stash_box::Field),
    /// A field of the username and password being set (`stash::security`'s draft). The item is
    /// not used; OK puts the text in the draft. Passwords are drawn as dots, and open empty.
    Credential(crate::stash::security::Field),
    /// A number, text or list setting of a group of Stash's server settings: the group, and the
    /// field's position in it (`stash::config::kept_field`). The item is not used; OK hands the
    /// text to the group's page (`stash::config::set_typed`), which saves it.
    Config(crate::stash::config::Group, u32),
}

impl TextTarget {
    /// One number per target, for the logical state.
    fn code(self) -> u8 {
        match self {
            TextTarget::Field(field) => field as u8,
            TextTarget::Find(Find::Link(link)) => 16 + link as u8,
            TextTarget::Find(Find::MarkerTag(_)) => 20,
            TextTarget::Marker(field, _) => 24 + field as u8,
            TextTarget::ScrapeUrl => 30,
            TextTarget::PluginSetting(..) => 31,
            TextTarget::StashBox(field) => 32 + field as u8,
            TextTarget::Credential(field) => 40 + field as u8,
            TextTarget::Config(group, _) => 50 + group as u8,
        }
    }
}

/// What the editor opens: a field of a scene, or a search for one of its links.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextEditArg {
    pub(crate) item: Item,
    pub(crate) target: TextTarget,
}

impl TextEditArg {
    /// Setting `setting` of plugin `plugin` (positions, as [`TextTarget::PluginSetting`]).
    pub(crate) fn plugin_setting(plugin: u32, setting: u32) -> Self {
        // No Stash item is edited: the item is a placeholder the plugin target never reads.
        TextEditArg { item: Item::scene(0), target: TextTarget::PluginSetting(plugin, setting) }
    }

    /// Field `field` of server-settings group `group`.
    pub(crate) fn config(group: crate::stash::config::Group, field: u32) -> Self {
        TextEditArg { item: Item::scene(0), target: TextTarget::Config(group, field) }
    }

    /// Field `field` of the username and password being set.
    pub(crate) fn credential(field: crate::stash::security::Field) -> Self {
        TextEditArg { item: Item::scene(0), target: TextTarget::Credential(field) }
    }

    /// Field `field` of the stash-box server being added.
    pub(crate) fn stash_box(field: crate::stash::stash_box::Field) -> Self {
        // As with a plugin setting, the item is a placeholder this target never reads.
        TextEditArg { item: Item::scene(0), target: TextTarget::StashBox(field) }
    }
}

/// The plugin and setting a [`TextTarget::PluginSetting`] names, if they are still in the list.
fn plugin_setting(plugin: u32, setting: u32) -> Option<(crate::stash::plugins::Plugin, crate::stash::plugins::Setting)> {
    let p = crate::stash::plugins::current()?.into_iter().nth(plugin as usize)?;
    let s = p.settings.get(setting as usize)?.clone();
    Some((p, s))
}

impl LogicalState for TextEditArg {
    fn write(&self, c: &mut Canon) {
        c.u8(self.item.kind as u8).u64(self.item.id).u8(self.target.code());
        if let TextTarget::Marker(_, marker) | TextTarget::Find(Find::MarkerTag(marker)) = self.target {
            c.u64(marker);
        }
        if let TextTarget::PluginSetting(plugin, setting) = self.target {
            c.u32(plugin).u32(setting);
        }
        if let TextTarget::Config(_, field) = self.target {
            c.u32(field);
        }
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("text-edit {:?} {} {:?}", self.item.kind, self.item.id, self.target));
    }
}

/// The line under the field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    /// How to type and save.
    Hint,
    Saving,
    BadDate,
    /// A marker's time that is not a time, or not inside the scene.
    BadTime,
    /// A height that is not a whole number.
    BadNumber,
    Failed,
}

/// The field's box on the 1920 × 1080 canvas.
const FIELD: Rect = Rect { x: 360.0, y: 380.0, w: 1200.0, h: 96.0 };
/// The description's taller box: it wraps over several lines.
const FIELD_TALL: Rect = Rect { x: 360.0, y: 380.0, w: 1200.0, h: 300.0 };
/// The field's inner padding.
const PAD: f32 = 28.0;

pub(crate) struct TextEditScreen {
    entry: EntryId,
    instance: InstanceId,
    arg: TextEditArg,
    buffer: TextBuffer,
    /// The TV's keyboard is up.
    keyboard: bool,
    /// The keyboard was asked for once, on the first tick (at mount the surface may not own input
    /// yet, and the dispatcher hands the keyboard only to the screen that does).
    opened: bool,
    notice: Notice,
    save: Option<Receiver<Result<ItemFields, Option<()>>>>,
    /// The editor's work is over: it closes on the next tick.
    done: bool,
    /// The title (the field's name), the scene's name above it, and the line under the field.
    title: CString,
    scene_name: CString,
    line: CString,
}

impl TextEditScreen {
    pub(crate) fn new(entry: EntryId, instance: InstanceId, arg: TextEditArg) -> Self {
        let fields = edit::current(arg.item).unwrap_or_default();
        let text = match arg.target {
            TextTarget::Field(field) => fields.text(field).to_string(),
            TextTarget::Find(_) | TextTarget::ScrapeUrl => String::new(),
            TextTarget::Marker(field, marker) => marker_text(&fields, arg.item, field, marker),
            TextTarget::PluginSetting(plugin, setting) => plugin_setting(plugin, setting).map(|(p, s)| p.text(&s)).unwrap_or_default(),
            TextTarget::StashBox(field) => crate::stash::stash_box::draft().get(field).to_string(),
            // A password is typed afresh each time; the username opens on itself.
            TextTarget::Credential(field) if field.secret() => String::new(),
            TextTarget::Credential(field) => crate::stash::security::draft().get(field).to_string(),
            TextTarget::Config(group, field) => crate::stash::config::kept_field(group, field as usize)
                .map(|(f, v)| crate::stash::config::text_of(&f.kind, &v)).unwrap_or_default(),
        };
        // A plugin setting is titled with its own label, under its plugin's name.
        let (title, above) = match arg.target {
            TextTarget::PluginSetting(plugin, setting) => plugin_setting(plugin, setting).map_or_else(Default::default, |(p, s)| (s.label, p.name)),
            TextTarget::StashBox(field) => (crate::screens::registry::stash_box_field_label(field).to_string(), msg::settings_stash_boxes_add().to_string()),
            TextTarget::Credential(field) => (crate::screens::registry::credential_label(field).to_string(), msg::settings_stash_security_title().to_string()),
            TextTarget::Config(group, field) => crate::stash::config::kept_field(group, field as usize).map_or_else(Default::default, |(f, _)| {
                (crate::screens::registry::config_field_label(&f.name).into_owned(), crate::screens::registry::config_group_title(group).to_string())
            }),
            _ => (label_of(arg.target, arg.item.kind).to_string(), fields.name().to_string()),
        };
        let mut s = Self {
            entry,
            instance,
            arg,
            buffer: TextBuffer::new(text, usize::MAX),
            keyboard: false,
            opened: false,
            notice: Notice::Hint,
            save: None,
            done: false,
            title: CString::new(title).unwrap_or_default(),
            scene_name: CString::new(above).unwrap_or_default(),
            line: CString::default(),
        };
        s.retext();
        s
    }

    fn retext(&mut self) {
        let line = match self.notice {
            Notice::Hint if matches!(self.arg.target, TextTarget::Field(TextField::Date | TextField::DeathDate)) => msg::settings_stash_edit_date_detail(),
            Notice::Hint if matches!(self.arg.target, TextTarget::Find(_)) => msg::settings_stash_edit_find_hint(),
            Notice::Hint if self.arg.target == TextTarget::ScrapeUrl => msg::settings_stash_edit_url_hint(),
            Notice::Hint if self.is_number_setting() => msg::settings_stash_plugins_number_hint(),
            Notice::Hint if matches!(self.arg.target, TextTarget::Marker(MarkerField::Time, _)) => msg::settings_stash_edit_time_hint(),
            Notice::BadTime => msg::settings_stash_edit_bad_time(),
            Notice::BadNumber if matches!(self.arg.target, TextTarget::PluginSetting(..) | TextTarget::Config(..)) => msg::settings_stash_plugins_not_a_number(),
            Notice::BadNumber => msg::settings_stash_edit_bad_height(),
            Notice::Hint if self.arg.target == TextTarget::Field(TextField::Height) => msg::settings_stash_edit_height_hint(),
            Notice::Hint => msg::settings_stash_edit_text_hint(),
            Notice::Saving => msg::settings_stash_edit_saving(),
            Notice::BadDate => msg::settings_stash_edit_bad_date(),
            Notice::Failed => msg::settings_stash_edit_copy_save_failed(),
        };
        self.line = CString::new(line).unwrap_or_default();
    }

    /// Whether the field is a plugin's number setting (its hint says how to clear it).
    fn is_number_setting(&self) -> bool {
        match self.arg.target {
            TextTarget::PluginSetting(plugin, setting) => plugin_setting(plugin, setting)
                .is_some_and(|(_, s)| s.kind == crate::stash::plugins::SettingKind::Number),
            _ => false,
        }
    }

    fn keyboard<H: crate::screens::registry::AppLike>(&mut self, up: bool, fx: &mut Effects<'_, H>) {
        if self.keyboard != up {
            self.keyboard = up;
            fx.push(Fx::Deliver(MachineId::Instance(self.instance), Delivery::Keyboard { up }));
        }
    }

    /// OK: check the date, then save on a worker.
    fn submit(&mut self) {
        if self.save.is_some() {
            return;
        }
        let text = self.buffer.text().to_string();
        let item = self.arg.item;
        let change = match self.arg.target {
            // A search: hand the name to the page that asked, which lists what Stash has of it.
            TextTarget::Find(find) => {
                if !text.trim().is_empty() {
                    edit::set_query(item, find, text.trim().to_string());
                    self.done = true;
                }
                return;
            }
            // A plugin setting: hand it to the plugin's page, which checks and saves it.
            TextTarget::PluginSetting(plugin, setting) => {
                if let Some((p, s)) = plugin_setting(plugin, setting) {
                    // A number setting refuses anything else here, so the viewer can fix it.
                    if crate::stash::plugins::value_of(s.kind, &text).is_err() {
                        self.notice = Notice::BadNumber;
                        self.retext();
                        return;
                    }
                    crate::stash::plugins::set_typed(&p.id, &s.name, text);
                }
                self.done = true;
                return;
            }
            // A server setting: a number setting refuses anything else here, so it can be fixed;
            // the rest goes to the group's page, which saves it.
            TextTarget::Config(group, field) => {
                if let Some((f, _)) = crate::stash::config::kept_field(group, field as usize) {
                    if crate::stash::config::value_of(&f.kind, &text).is_err() {
                        self.notice = Notice::BadNumber;
                        self.retext();
                        return;
                    }
                    crate::stash::config::set_typed(group, &f.name, text);
                }
                self.done = true;
                return;
            }
            // A username or password: into the draft the credentials page shows.
            TextTarget::Credential(field) => {
                crate::stash::security::set_draft(field, text);
                self.done = true;
                return;
            }
            // A stash-box field: into the draft the add page shows.
            TextTarget::StashBox(field) => {
                crate::stash::stash_box::set_draft(field, text);
                self.done = true;
                return;
            }
            // A page to scrape: hand it to the sources page, which scrapes it.
            TextTarget::ScrapeUrl => {
                if !text.trim().is_empty() {
                    crate::stash::scrape::set_url(item, text.trim().to_string());
                    self.done = true;
                }
                return;
            }
            TextTarget::Field(TextField::Height) if !text.trim().is_empty() && text.trim().parse::<u32>().is_err() => {
                self.notice = Notice::BadNumber;
                self.retext();
                return;
            }
            TextTarget::Field(TextField::Date | TextField::DeathDate) if !edit::is_date(text.trim()) => {
                self.notice = Notice::BadDate;
                self.retext();
                return;
            }
            TextTarget::Field(field) => Change::Text(field, text),
            TextTarget::Marker(MarkerField::Time, marker) => {
                let duration = edit::current(item).map_or(0.0, |f| f.duration);
                let Some(seconds) = edit::parse_time(&text).filter(|s| edit::in_scene(*s, duration)) else {
                    self.notice = Notice::BadTime;
                    self.retext();
                    return;
                };
                if marker == 0 {
                    edit::edit_draft(item, |d| d.seconds = Some(seconds));
                    self.done = true;
                    return;
                }
                Change::MarkerTime(marker, seconds)
            }
            TextTarget::Marker(MarkerField::Title, 0) => {
                edit::edit_draft(item, |d| d.title = text.trim().to_string());
                self.done = true;
                return;
            }
            TextTarget::Marker(MarkerField::Title, marker) => Change::MarkerTitle(marker, text),
        };
        let (reply, answer) = std::sync::mpsc::channel();
        let started = nj_base::task::spawn_small("stash-edit", move || {
            let result = match crate::catalog::client_opt() {
                Some(client) => edit::save(client, item, &change).map_err(|e| {
                    nj_base::eventlog::log(&format!("stash: a scene's text was not saved: {}", edit::describe(&e)));
                    matches!(e, EditError::BadDate | EditError::BadTime).then_some(())
                }),
                None => Err(None),
            };
            let _ = reply.send(result);
        });
        if started {
            self.save = Some(answer);
            self.notice = Notice::Saving;
        } else {
            self.notice = Notice::Failed;
        }
        self.retext();
    }

    /// Drain the save. `true` when anything changed.
    fn poll(&mut self) -> bool {
        let Some(rx) = &self.save else { return false };
        let answer = match rx.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Disconnected) => Err(None),
            Err(TryRecvError::Empty) => return false,
        };
        self.save = None;
        match answer {
            Ok(fields) => {
                edit::set_current(fields);
                self.done = true;
            }
            Err(Some(())) if matches!(self.arg.target, TextTarget::Marker(..)) => self.notice = Notice::BadTime,
            Err(Some(())) => self.notice = Notice::BadDate,
            Err(None) => self.notice = Notice::Failed,
        }
        self.retext();
        true
    }

    fn edit(&mut self, e: &TextEdit) {
        if self.save.is_some() {
            return;
        }
        self.buffer.edit(e);
        if self.notice != Notice::Hint {
            self.notice = Notice::Hint;
            self.retext();
        }
    }

    fn paint(&self, p: Painter, measure: &dyn nj_machine::machine::Measure) {
        p.rrect(Rect::FULL, 0.0, 0.0, theme::SURFACE_APP);
        let w = crate::ui::consts::SCR_W;
        Label::new(self.scene_name.as_ptr(), theme::size::BODY, theme::TEXT_SECONDARY).h(HAlign::Center)
            .v(VAlign::CapTop).draw(p, Rect::new(0.0, 220.0, w, 0.0));
        Label::new(self.title.as_ptr(), theme::size::TITLE, theme::TEXT_HEADING).bold().h(HAlign::Center)
            .v(VAlign::CapTop).draw(p, Rect::new(0.0, 280.0, w, 0.0));
        let tall = self.arg.target == TextTarget::Field(TextField::Details);
        let field = if tall { FIELD_TALL } else { FIELD };
        p.rrect(field, 20.0, 20.0, [1.0, 1.0, 1.0, 0.08]);
        p.rring(field, 20.0, 2.0, theme::TEXT_PRIMARY);
        // The text with the caret, wrapped in the tall box and kept to its end in the short one.
        let text = self.buffer.text();
        let caret = self.buffer.caret();
        // An API key is drawn as one dot per character, like a password field.
        let secret = match self.arg.target {
            TextTarget::StashBox(field) => field == crate::stash::stash_box::Field::ApiKey,
            TextTarget::Credential(field) => field.secret(),
            _ => false,
        };
        let shown = if secret {
            let dots = |s: &str| "\u{2022}".repeat(s.chars().count());
            format!("{}\u{2502}{}", dots(&text[..caret]), dots(&text[caret..]))
        } else {
            format!("{}\u{2502}{}", &text[..caret], &text[caret..])
        };
        let inner = Rect::new(field.x + PAD, field.y + PAD, field.w - 2.0 * PAD, field.h - 2.0 * PAD);
        if tall {
            let view = crate::ui::text_view::TextView::new(&shown, theme::size::BODY, theme::TEXT_PRIMARY);
            view.draw(p.clipped(inner), inner);
        } else {
            let line = CString::new(tail_that_fits(measure, &shown, inner.w)).unwrap_or_default();
            Label::new(line.as_ptr(), theme::size::HEADLINE, theme::TEXT_PRIMARY).draw(p.clipped(inner), inner);
        }
        let ink = match self.notice {
            Notice::BadDate | Notice::BadTime | Notice::BadNumber | Notice::Failed => theme::DANGER,
            _ => theme::TEXT_SECONDARY,
        };
        Label::new(self.line.as_ptr(), theme::size::BODY, ink).h(HAlign::Center)
            .v(VAlign::CapTop).draw(p, Rect::new(0.0, field.y + field.h + 40.0, w, 0.0));
    }
}

/// The editor's title: the field's name, or what is being looked for.
fn label_of(target: TextTarget, kind: crate::stash::edit::ItemKind) -> &'static str {
    match target {
        TextTarget::Field(field) => crate::screens::registry::field_label(field, kind),
        TextTarget::Find(Find::Link(Link::Studio)) => msg::settings_stash_edit_find_studio(),
        TextTarget::Find(Find::Link(Link::Performers)) => msg::settings_stash_edit_find_performer(),
        TextTarget::Find(Find::Link(Link::Tags) | Find::MarkerTag(_)) => msg::settings_stash_edit_find_tag(),
        TextTarget::Marker(MarkerField::Title, _) => msg::settings_stash_edit_marker_title(),
        TextTarget::Marker(MarkerField::Time, _) => msg::settings_stash_edit_marker_time(),
        TextTarget::ScrapeUrl => msg::settings_stash_edit_page_url(),
        // Titled with the setting's own label (see `TextEditScreen::new`).
        TextTarget::PluginSetting(..) => "",
        TextTarget::StashBox(field) => crate::screens::registry::stash_box_field_label(field),
        TextTarget::Credential(field) => crate::screens::registry::credential_label(field),
        // Titled with the field's own label (see `TextEditScreen::new`).
        TextTarget::Config(..) => "",
    }
}

/// A marker field's text as the editor opens on it: the marker's own (`0`: the one being made).
fn marker_text(fields: &ItemFields, item: Item, field: MarkerField, marker: u64) -> String {
    let (title, seconds) = if marker == 0 {
        edit::draft(item).map(|d| (d.title, d.seconds)).unwrap_or_default()
    } else {
        fields.markers.iter().find(|m| m.id == marker).map(|m| (m.title.clone(), Some(m.seconds))).unwrap_or_default()
    };
    match field {
        MarkerField::Title => title,
        MarkerField::Time => seconds.map(edit::format_time).unwrap_or_default(),
    }
}

/// The end of `text` that fits `width` at the single-line field's size, so the caret at the end of
/// a long title stays in view.
fn tail_that_fits(measure: &dyn nj_machine::machine::Measure, text: &str, width: f32) -> String {
    let fits = |s: &str| {
        let c = CString::new(s).unwrap_or_default();
        measure.width(&c, theme::size::HEADLINE, false) <= width
    };
    if fits(text) {
        return text.to_string();
    }
    let mut start = 0;
    for (i, _) in text.char_indices() {
        start = i;
        if fits(&format!("…{}", &text[i..])) {
            break;
        }
    }
    format!("…{}", &text[start..])
}

impl<H: crate::screens::registry::AppLike> Machine<H> for TextEditScreen {
    type Ev = crate::ui::screen::ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        use crate::ui::screen::ScreenEvent;
        match ev {
            ScreenEvent::Unmount | ScreenEvent::Suspend => {
                self.keyboard(false, fx);
                Handled::Yes
            }
            ScreenEvent::Tick(_) => {
                if !self.opened {
                    self.opened = true;
                    self.keyboard(true, fx);
                }
                if self.poll() {
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                if self.done {
                    self.keyboard(false, fx);
                    fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
                }
                Handled::Yes
            }
            ScreenEvent::Input(input) => {
                match &input.kind {
                    // The keyboard went down by itself (its own close key): keep editing; OK saves.
                    InputKind::SystemKeyboard(up) => self.keyboard = *up,
                    InputKind::Text(e) => self.edit(e),
                    InputKind::Key { key, sym, edge, .. } if *edge != Edge::Up => {
                        let press = *edge == Edge::Down;
                        match (*key, *sym) {
                            (Key::Left, _) => self.edit(&TextEdit::Left),
                            (Key::Right, _) => self.edit(&TextEdit::Right),
                            (_, crate::ui::consts::SDLK_BACKSPACE) => self.edit(&TextEdit::Backspace),
                            (_, crate::ui::consts::SDLK_CLEAR) => self.edit(&TextEdit::Clear),
                            (Key::Ok, _) if press => self.submit(),
                            (Key::Back, _) if press && self.keyboard => self.keyboard(false, fx),
                            (Key::Back, _) if press && self.save.is_none() => {
                                fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
                            }
                            // OK again with the keyboard down reopens it, as a field does.
                            _ => {}
                        }
                    }
                    InputKind::Click { .. } if !self.keyboard => self.keyboard(true, fx),
                    _ => {}
                }
                fx.invalidate(nj_machine::present::Provenance::Input);
                // Modal: nothing reaches the page underneath.
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

/// No engine-focusable element: the field is the whole surface.
impl<H: crate::screens::registry::AppLike> crate::ui::screen::Focusable<H> for TextEditScreen {
    fn groups(&self, _cx: &Cx<'_, H>, _out: &mut Vec<crate::ui::screen::GroupSpec>) {}
    fn group_of(&self, _key: &u32, _cx: &Cx<'_, H>) -> Option<GroupId> { None }
    fn neighbour(&self, _key: FocusKey<u32>, _dir: crate::ui::screen::Dir, _cx: &Cx<'_, H>) -> crate::ui::screen::Step<u32> {
        crate::ui::screen::Step::Edge
    }
    fn place(&self, _key: &u32, _cx: &Cx<'_, H>, _at: crate::ui::screen::At) -> Option<crate::ui::screen::Placed> { None }
    fn reconcile(&self, want: FocusKey<u32>, _cx: &Cx<'_, H>) -> FocusKey<u32> { want }
    fn seat(&self, _g: GroupId, _from: crate::ui::screen::Placed, _cx: &Cx<'_, H>) -> FocusKey<u32> {
        FocusKey { entry: self.entry, elem: 0 }
    }
}

impl LogicalState for TextEditScreen {
    fn write(&self, c: &mut Canon) {
        c.u8(self.arg.item.kind as u8).u64(self.arg.item.id).u8(self.arg.target.code()).u32(self.buffer.text().len() as u32)
            .bool(self.keyboard).u8(self.notice as u8).bool(self.save.is_some());
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("text-edit {:?} len={} keyboard={} notice={:?}",
            self.arg.target, self.buffer.text().len(), self.keyboard, self.notice));
    }
}

impl<H: crate::screens::registry::AppLike> crate::ui::screen::Screen<H> for TextEditScreen {
    fn name(&self) -> &'static str { NAME }
    fn state(&self) -> &dyn LogicalState { self }
    fn crumb(&self, _cx: &Cx<'_, H>) -> Option<std::borrow::Cow<'_, str>> { None }
    fn prepare(&mut self, _b: &mut crate::ui::frame::Budget, _cx: &Cx<'_, H>) {}
    fn draw(&mut self, f: &mut crate::ui::screen::DrawFrame<'_, '_, H>) {
        // A surface is never part of a blur source (`person_bio`'s draw says why).
        if nj_gfx::gfx::blur_source_pass() {
            return;
        }
        self.paint(f.painter, f.cx.measure);
    }
    fn render(&self) -> crate::ui::screen::RenderStrategy { crate::ui::screen::RenderStrategy::Page }
    fn focus_source(&self) -> crate::ui::screen::FocusSource { crate::ui::screen::FocusSource::Engine }
    fn hit_source(&self) -> crate::ui::screen::HitSource { crate::ui::screen::HitSource::Engine }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(field: TextField, text: &str) -> TextEditScreen {
        let _guard = nj_base::testlock::serial();
        edit::set_current(ItemFields { id: 5, title: text.into(), date: text.into(), ..Default::default() });
        TextEditScreen::new(EntryId(1), InstanceId(1), TextEditArg { item: Item::scene(5), target: TextTarget::Field(field) })
    }

    #[test]
    fn it_opens_on_the_current_text_with_the_caret_at_the_end() {
        let s = screen(TextField::Title, "Walk");
        assert_eq!((s.buffer.text(), s.buffer.caret()), ("Walk", 4));
        assert_eq!(s.title.to_str().unwrap(), msg::settings_stash_edit_title_field());
    }

    #[test]
    fn a_date_that_is_not_a_date_is_refused_before_anything_is_sent() {
        let mut s = screen(TextField::Date, "2024-13-01");
        s.submit();
        assert_eq!(s.notice, Notice::BadDate);
        assert!(s.save.is_none(), "nothing was sent");
        s.edit(&TextEdit::Backspace);
        assert_eq!(s.notice, Notice::Hint, "typing takes the warning away");
    }

    #[test]
    fn a_new_markers_time_is_checked_against_the_scene_and_kept_in_the_draft() {
        let _guard = nj_base::testlock::serial();
        edit::set_current(ItemFields { id: 5, duration: 60.0, ..Default::default() });
        edit::start_draft(Item::scene(5));
        let mut s = TextEditScreen::new(EntryId(1), InstanceId(1), TextEditArg { item: Item::scene(5), target: TextTarget::Marker(MarkerField::Time, 0) });
        s.edit(&TextEdit::Commit("1:30".into()));
        s.submit();
        assert_eq!(s.notice, Notice::BadTime, "past the end of a one-minute scene");
        s.edit(&TextEdit::Clear);
        s.edit(&TextEdit::Commit("0:42".into()));
        s.submit();
        assert!(s.done && s.save.is_none(), "kept, not sent");
        assert_eq!(edit::draft(Item::scene(5)).unwrap().seconds, Some(42.0));
        let reopened = TextEditScreen::new(EntryId(1), InstanceId(1), TextEditArg { item: Item::scene(5), target: TextTarget::Marker(MarkerField::Time, 0) });
        assert_eq!(reopened.buffer.text(), "0:42");
    }

    #[test]
    fn a_search_opens_empty_and_hands_its_name_to_the_links_page() {
        let _guard = nj_base::testlock::serial();
        edit::set_current(ItemFields { id: 5, title: "Walk".into(), ..Default::default() });
        let mut s = TextEditScreen::new(EntryId(1), InstanceId(1), TextEditArg { item: Item::scene(5), target: TextTarget::Find(Find::Link(Link::Tags)) });
        assert_eq!(s.buffer.text(), "");
        s.submit();
        assert!(!s.done, "an empty search is no search");
        s.edit(&TextEdit::Commit("  nig ".into()));
        s.submit();
        assert!(s.done && s.save.is_none(), "nothing is saved");
        assert_eq!(edit::take_query(Item::scene(5), Find::Link(Link::Tags)).as_deref(), Some("nig"));
    }
}
