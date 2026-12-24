//! **The image viewer**: a Stash gallery's images, full screen, one at a time.
//!
//! Presented over the page a gallery's *Play* was pressed on (the loop presents it from
//! `stash::galleries::take_request`; the playback door, `route::request_play_inner`, starts no
//! video for a gallery). The surface:
//!
//! * reads the gallery's image ids on a worker (`stash::galleries::image_ids`), so the frame never
//!   waits on the network;
//! * draws the current image whole and centred on black, at the screen's size, through the same
//!   artwork pipeline every card uses (`widgets::resolve_card_art`), and the one after it off
//!   screen so it is ready when asked for;
//! * moves with **Left/Right**, runs a **slideshow** with OK, Play or Pause (an image every
//!   [`SLIDE_MS`]; Left/Right stop it), and closes with **Back**.
//!
//! The only text it draws is the position, `3 / 20`, which needs no translation.
use std::ffi::CString;
use std::sync::mpsc::{Receiver, TryRecvError};
use crate::ui::consts::{self, Key as AppKey};
use crate::ui::label::{Label, VAlign};
use crate::ui::theme;
use crate::ui::widgets::{self, Art};
use crate::ui::{Painter, Rect};
use nj_machine::machine::{Canon, Cx, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled, InputKind, LogicalState, Machine, NavOp};

/// How long the slideshow shows each image, in milliseconds of the frame clock.
pub(crate) const SLIDE_MS: u32 = 5_000;
/// The size images are asked for at: the authored canvas, so a large photo is decoded to what the
/// screen can show rather than at full resolution.
const SCREEN_RES: (std::os::raw::c_int, std::os::raw::c_int) = (1920, 1080);

/// What the viewer opens: the gallery, on its server (`stash::galleries::ViewerRequest`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ImageViewerArg {
    pub(crate) sid: u16,
    pub(crate) gallery: u64,
}

impl LogicalState for ImageViewerArg {
    fn write(&self, c: &mut Canon) {
        c.u32(u32::from(self.sid)).u64(self.gallery);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("image-viewer gallery={}", self.gallery));
    }
}

/// Where the image list is.
enum Images {
    /// On its way from the server.
    Loading(Receiver<Result<Vec<u64>, ()>>),
    Ready(Vec<u64>),
    /// The list could not be read (the viewer closes itself).
    Failed,
}

pub(crate) struct ImageViewerScreen {
    entry: EntryId,
    arg: ImageViewerArg,
    images: Images,
    index: usize,
    slideshow: bool,
    /// When the slideshow last moved, on the frame clock.
    shown_at: u32,
    /// The frame clock at the last tick.
    now: u32,
    /// The current and next images' artwork paths, rebuilt when the index moves.
    path: String,
    next_path: String,
    /// The position caption, `3 / 20`.
    caption: CString,
}

impl ImageViewerScreen {
    pub(crate) fn new(entry: EntryId, arg: ImageViewerArg) -> Self {
        let (reply, answer) = std::sync::mpsc::channel();
        let gallery = arg.gallery;
        let started = nj_base::task::spawn_small("gallery-images", move || {
            let read = crate::catalog::client_opt().ok_or(())
                .and_then(|client| crate::stash::galleries::image_ids(client, gallery).map_err(|_| ()));
            let _ = reply.send(read);
        });
        let mut screen = Self {
            entry,
            arg,
            images: if started { Images::Loading(answer) } else { Images::Failed },
            index: 0,
            slideshow: false,
            shown_at: 0,
            now: 0,
            path: String::new(),
            next_path: String::new(),
            caption: CString::default(),
        };
        screen.moved();
        screen
    }

    fn count(&self) -> usize {
        match &self.images { Images::Ready(ids) => ids.len(), _ => 0 }
    }

    /// Rebuild what depends on the index: the two paths and the caption.
    fn moved(&mut self) {
        let Images::Ready(ids) = &self.images else {
            self.path.clear();
            self.next_path.clear();
            self.caption = CString::default();
            return;
        };
        self.path = ids.get(self.index).map(|&id| crate::stash::galleries::image_path(id)).unwrap_or_default();
        self.next_path = ids.get(self.index + 1).map(|&id| crate::stash::galleries::image_path(id)).unwrap_or_default();
        self.caption = CString::new(format!("{} / {}", self.index + 1, ids.len())).unwrap_or_default();
    }

    /// Move by `step` images, staying inside the gallery. `true` when the index changed.
    fn step(&mut self, step: isize) -> bool {
        let n = self.count();
        if n == 0 {
            return false;
        }
        let to = (self.index as isize + step).clamp(0, n as isize - 1) as usize;
        if to == self.index {
            return false;
        }
        self.index = to;
        self.shown_at = self.now;
        self.moved();
        true
    }

    /// Drain the image list. `true` when something changed.
    fn poll(&mut self) -> bool {
        let Images::Loading(answer) = &self.images else { return false };
        self.images = match answer.try_recv() {
            Ok(Ok(ids)) if !ids.is_empty() => Images::Ready(ids),
            Ok(_) | Err(TryRecvError::Disconnected) => Images::Failed,
            Err(TryRecvError::Empty) => return false,
        };
        if matches!(self.images, Images::Failed) {
            nj_base::eventlog::log("stash: a gallery's images could not be read; closing the viewer");
        }
        self.index = 0;
        self.shown_at = self.now;
        self.moved();
        true
    }

    /// The slideshow's clock: the next image once the current one has been up [`SLIDE_MS`]; it
    /// stops on the last one.
    fn advance(&mut self) -> bool {
        if !self.slideshow || self.now.wrapping_sub(self.shown_at) < SLIDE_MS {
            return false;
        }
        if !self.step(1) {
            self.slideshow = false;
            return true;
        }
        true
    }

    fn paint(&self, p: Painter) {
        p.rrect(Rect::FULL, 0.0, 0.0, [0.0, 0.0, 0.0, 1.0]);
        if self.path.is_empty() {
            return;
        }
        let sid = self.arg.sid;
        let art = Art::Thumb { sid, key: &self.path, res: SCREEN_RES };
        let (tex, w, h) = widgets::resolve_card_art(p, Rect::FULL, &art);
        if tex != 0 {
            p.tex(tex, contain(Rect::FULL, w, h), 0.0, theme::TINT_WHITE);
        }
        // Ask for the next image now, so Right (or the slideshow) finds it ready. Drawn nowhere.
        if !self.next_path.is_empty() {
            let next = Art::Thumb { sid, key: &self.next_path, res: SCREEN_RES };
            let _ = widgets::resolve_card_art(p, Rect::FULL, &next);
        }
        // The position, bottom right over a soft plate so it reads on a white photo too.
        let plate = Rect::new(1920.0 - 96.0 - 200.0, 1080.0 - 54.0 - 52.0, 200.0, 52.0);
        p.rrect(plate, 26.0, 26.0, [0.0, 0.0, 0.0, 0.55]);
        Label::new(self.caption.as_ptr(), theme::size::LABEL, theme::TEXT_PRIMARY)
            .v(VAlign::CapTop).draw(p, Rect::new(plate.x + 24.0, plate.y + 14.0, plate.w - 48.0, 0.0));
        if self.slideshow {
            crate::ui::icons::draw(p, crate::ui::icons::Icon::Play, Rect::new(plate.x - 56.0, plate.y + 10.0, 32.0, 32.0), theme::TEXT_PRIMARY);
        }
    }
}

/// `frame`'s largest rectangle with a `w`×`h` picture's shape, centred: the whole image, never
/// cropped.
pub(crate) fn contain(frame: Rect, w: f32, h: f32) -> Rect {
    if !(w > 0.0) || !(h > 0.0) {
        return frame;
    }
    let k = (frame.w / w).min(frame.h / h);
    let (cw, ch) = (w * k, h * k);
    Rect::new(frame.x + (frame.w - cw) * 0.5, frame.y + (frame.h - ch) * 0.5, cw, ch)
}

impl<H: crate::screens::registry::AppLike> Machine<H> for ImageViewerScreen {
    type Ev = crate::ui::screen::ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, _cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        use crate::ui::screen::ScreenEvent;
        match ev {
            ScreenEvent::Tick(t) => {
                self.now = t.ms;
                let changed = self.poll() | self.advance();
                if matches!(self.images, Images::Failed) {
                    fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
                }
                if changed {
                    fx.invalidate(nj_machine::present::Provenance::Input);
                }
                Handled::Yes
            }
            ScreenEvent::Input(input) => match &input.kind {
                InputKind::Key { key, sym, wcode, edge, .. } if *edge != Edge::Up => {
                    let changed = match consts::classify_input(*key, *sym, *wcode) {
                        AppKey::Back | AppKey::Stop if *edge == Edge::Down => {
                            fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
                            false
                        }
                        AppKey::Left { .. } => { self.slideshow = false; self.step(-1); true }
                        AppKey::Right { .. } => { self.slideshow = false; self.step(1); true }
                        AppKey::Ok | AppKey::Play | AppKey::Pause | AppKey::PlayPause if *edge == Edge::Down => {
                            self.slideshow = match consts::classify_input(*key, *sym, *wcode) {
                                AppKey::Play => true,
                                AppKey::Pause => false,
                                _ => !self.slideshow,
                            };
                            self.shown_at = self.now;
                            true
                        }
                        _ => false,
                    };
                    if changed {
                        fx.invalidate(nj_machine::present::Provenance::Input);
                    }
                    Handled::Yes
                }
                // Modal: nothing reaches the page underneath.
                _ => Handled::Yes,
            },
            _ => Handled::No,
        }
    }
}

/// No focusable element: the one cursor is the image index, moved by the screen's own `step`.
impl<H: crate::screens::registry::AppLike> crate::ui::screen::Focusable<H> for ImageViewerScreen {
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

impl LogicalState for ImageViewerScreen {
    fn write(&self, c: &mut Canon) {
        c.u64(self.arg.gallery).u32(self.index as u32).u32(self.count() as u32).bool(self.slideshow);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("image-viewer {}/{} slideshow={}", self.index + 1, self.count(), self.slideshow));
    }
}

impl<H: crate::screens::registry::AppLike> crate::ui::screen::Screen<H> for ImageViewerScreen {
    fn name(&self) -> &'static str { "image_viewer" }
    fn state(&self) -> &dyn LogicalState { self }
    fn crumb(&self, _cx: &Cx<'_, H>) -> Option<std::borrow::Cow<'_, str>> { None }
    fn prepare(&mut self, _b: &mut crate::ui::frame::Budget, _cx: &Cx<'_, H>) {}
    fn draw(&mut self, f: &mut crate::ui::screen::DrawFrame<'_, '_, H>) {
        // A surface is never part of a blur source (`person_bio`'s draw says why).
        if nj_gfx::gfx::blur_source_pass() {
            return;
        }
        self.paint(f.painter);
    }
    fn render(&self) -> crate::ui::screen::RenderStrategy { crate::ui::screen::RenderStrategy::Page }
    fn focus_source(&self) -> crate::ui::screen::FocusSource { crate::ui::screen::FocusSource::Engine }
    fn hit_source(&self) -> crate::ui::screen::HitSource { crate::ui::screen::HitSource::Engine }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(n: u64) -> ImageViewerScreen {
        let (_reply, answer) = std::sync::mpsc::channel();
        let mut s = ImageViewerScreen {
            entry: EntryId(1), arg: ImageViewerArg { sid: 1, gallery: 7 }, images: Images::Loading(answer),
            index: 0, slideshow: false, shown_at: 0, now: 0, path: String::new(), next_path: String::new(), caption: CString::default(),
        };
        s.images = Images::Ready((1..=n).collect());
        s.moved();
        s
    }

    #[test]
    fn left_and_right_stay_inside_the_gallery_and_the_caption_follows() {
        let mut s = ready(3);
        assert_eq!(s.caption.to_str().unwrap(), "1 / 3");
        assert!(!s.step(-1), "nothing before the first");
        assert!(s.step(1) && s.step(1));
        assert_eq!(s.caption.to_str().unwrap(), "3 / 3");
        assert!(!s.step(1), "nothing after the last");
        assert!(s.path.contains(&crate::stash::ids::guid(crate::stash::ids::Kind::Image, 3)));
        assert!(s.next_path.is_empty(), "no next after the last");
    }

    #[test]
    fn the_slideshow_moves_on_its_clock_and_stops_on_the_last_image() {
        let mut s = ready(2);
        s.slideshow = true;
        s.now = SLIDE_MS - 1;
        assert!(!s.advance());
        s.now = SLIDE_MS;
        assert!(s.advance());
        assert_eq!(s.index, 1);
        s.now = 2 * SLIDE_MS;
        assert!(s.advance());
        assert!(!s.slideshow, "it stops at the end");
    }

    #[test]
    fn a_picture_is_shown_whole_and_centred() {
        let r = contain(Rect::new(0.0, 0.0, 1920.0, 1080.0), 1000.0, 1000.0);
        assert_eq!((r.x, r.y, r.w, r.h), (420.0, 0.0, 1080.0, 1080.0));
        let wide = contain(Rect::new(0.0, 0.0, 1920.0, 1080.0), 4000.0, 1000.0);
        assert_eq!((wide.w, wide.h), (1920.0, 480.0));
    }
}
