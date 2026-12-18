use crate::checklist::ChecklistView;
use crate::models::{
    now_unix_secs, ChecklistItem, FormatTag, Note, NoteColor, NoteType, TextSpan,
};
use crate::note_manager::NoteManager;
use crate::x11_window::{self, BackendCapabilities};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

pub struct NoteWindow {
    window: gtk4::ApplicationWindow,
    frame: gtk4::Box,
    note: RefCell<Note>,
    text_buffer: Option<gtk4::TextBuffer>,
    checklist: Option<Rc<ChecklistView>>,
    pin_indicator: gtk4::Image,
    color_checkmarks: RefCell<Vec<(NoteColor, gtk4::Image)>>,
    popover_populated: Cell<bool>,
    manager: Weak<NoteManager>,
    capabilities: BackendCapabilities,
    syncing_ui: Cell<bool>,
}

impl NoteWindow {
    pub fn new(
        app: &gtk4::Application,
        initial_note: Note,
        initial_items: Vec<ChecklistItem>,
        manager: Weak<NoteManager>,
    ) -> Rc<Self> {
        let capabilities = BackendCapabilities::detect();
        let note_id = initial_note.id.clone();

        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .decorated(false)
            .resizable(true)
            .default_width(initial_note.width.max(200))
            .default_height(initial_note.height.max(170))
            .build();
        window.set_size_request(200, 170);
        window.add_css_class("sticky-window");

        let frame = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(0)
            .vexpand(true)
            .hexpand(true)
            .build();
        frame.add_css_class("sticky-frame");
        frame.add_css_class(initial_note.color.css_class());

        // Minimal header wrapped in WindowHandle for native Wayland/X11 desktop dragging
        let header_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .build();
        header_box.add_css_class("sticky-header");

        let pin_indicator = gtk4::Image::from_icon_name("view-pin-symbolic");
        pin_indicator.set_visible(initial_note.is_pinned);
        pin_indicator.set_opacity(0.65);

        let title_entry = gtk4::Entry::builder()
            .text(&initial_note.title)
            .placeholder_text("Title")
            .has_frame(false)
            .hexpand(true)
            .build();
        title_entry.add_css_class("sticky-title-entry");

        let min_btn = gtk4::Button::builder()
            .icon_name("window-minimize-symbolic")
            .has_frame(false)
            .tooltip_text("Minimize")
            .build();
        min_btn.add_css_class("sticky-icon-btn");

        let menu_btn = gtk4::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .has_frame(false)
            .tooltip_text("Note options")
            .build();
        menu_btn.add_css_class("sticky-icon-btn");

        header_box.append(&pin_indicator);
        header_box.append(&title_entry);
        header_box.append(&min_btn);
        header_box.append(&menu_btn);

        let window_handle = gtk4::WindowHandle::new();
        window_handle.set_child(Some(&header_box));

        // Lightweight empty popover; children are populated lazily on first click
        let popover = gtk4::Popover::new();
        popover.set_autohide(true);
        menu_btn.set_popover(Some(&popover));

        // Scrolled content area
        let scrolled = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .build();

        frame.append(&window_handle);
        frame.append(&scrolled);
        window.set_child(Some(&frame));

        let (text_buffer, checklist) = match initial_note.note_type {
            NoteType::Text => {
                let buffer = Self::create_formatted_buffer(&initial_note);
                let text_view = gtk4::TextView::with_buffer(&buffer);
                text_view.set_wrap_mode(gtk4::WrapMode::WordChar);
                text_view.set_hexpand(true);
                text_view.set_vexpand(true);
                text_view.add_css_class("sticky-textview");
                scrolled.set_child(Some(&text_view));
                Self::attach_text_shortcuts(&text_view, &buffer);
                (Some(buffer), None)
            }
            NoteType::Checklist => {
                let mgr_weak = Weak::clone(&manager);
                let nid = note_id.clone();
                let view = ChecklistView::new(note_id.clone(), initial_items, move || {
                    if let Some(mgr) = mgr_weak.upgrade() {
                        mgr.mark_dirty(&nid);
                    }
                });
                scrolled.set_child(Some(view.widget()));
                (None, Some(view))
            }
        };

        let instance = Rc::new(Self {
            window,
            frame,
            note: RefCell::new(initial_note),
            text_buffer,
            checklist,
            pin_indicator,
            color_checkmarks: RefCell::new(Vec::new()),
            popover_populated: Cell::new(false),
            manager,
            capabilities,
            syncing_ui: Cell::new(false),
        });

        instance.connect_signals(&title_entry, &min_btn, &popover);
        instance
    }

    pub fn window(&self) -> &gtk4::ApplicationWindow {
        &self.window
    }

    pub fn present_and_restore(self: &Rc<Self>) {
        self.present_and_restore_with_options(false);
    }

    pub fn present_and_restore_with_options(self: &Rc<Self>, force_minimized: bool) {
        let (pos_x, pos_y, is_minimized, always_on_top) = {
            let n = self.note.borrow();
            (n.pos_x, n.pos_y, n.is_minimized, n.always_on_top)
        };

        self.window.present();

        // Hook surface state notifications once mapped (minimize/restore + X11 position/stacking)
        let weak_self = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(this) = weak_self.upgrade() else {
                return;
            };
            if this.capabilities.supports_window_position {
                if let (Some(x), Some(y)) = (pos_x, pos_y) {
                    x11_window::apply_window_position(&this.window, x, y);
                }
            }
            if this.capabilities.supports_always_on_top && always_on_top {
                x11_window::set_always_on_top(&this.window, true);
            }
            this.attach_surface_watchers();
            if is_minimized || force_minimized {
                this.window.minimize();
            }
        });
    }

    pub fn restore_from_minimized(&self) {
        self.window.unminimize();
        self.window.present();
    }

    /// Captures latest title, text/formatting, dimensions, and X11 position into a Note snapshot.
    /// Invoked only when flushing to SQLite (not per keystroke).
    pub fn snapshot_note(&self) -> (Note, Option<Vec<ChecklistItem>>) {
        let mut note = self.note.borrow_mut();

        if let Some(buffer) = &self.text_buffer {
            let (start, end) = buffer.bounds();
            note.content = buffer.text(&start, &end, false).to_string();
            note.formatting = Self::extract_spans(buffer);
        }

        let (w, h) = self.current_dimensions();
        note.width = w;
        note.height = h;

        if self.capabilities.supports_window_position {
            if let Some((x, y)) = x11_window::read_window_position(&self.window) {
                note.pos_x = Some(x);
                note.pos_y = Some(y);
            }
        }

        let items = self.checklist.as_ref().map(|c| c.snapshot_items());
        (note.clone(), items)
    }

    fn current_dimensions(&self) -> (i32, i32) {
        let w = self.window.width();
        let h = self.window.height();
        if w >= 200 && h >= 170 {
            (w, h)
        } else {
            let (dw, dh) = self.window.default_size();
            (dw.max(200), dh.max(170))
        }
    }

    fn attach_surface_watchers(self: &Rc<Self>) {
        let Some(surface) = self.window.surface() else {
            return;
        };
        let Ok(toplevel) = surface.downcast::<gtk4::gdk::Toplevel>() else {
            return;
        };
        let weak_self = Rc::downgrade(self);
        toplevel.connect_state_notify(move |tl| {
            let Some(this) = weak_self.upgrade() else {
                return;
            };
            let minimized = tl.state().contains(gdk::ToplevelState::MINIMIZED);
            let changed = {
                let mut n = this.note.borrow_mut();
                if n.is_minimized != minimized {
                    n.is_minimized = minimized;
                    n.updated_at = now_unix_secs();
                    true
                } else {
                    false
                }
            };
            if changed {
                this.trigger_save();
            }
        });
    }

    fn connect_signals(
        self: &Rc<Self>,
        title_entry: &gtk4::Entry,
        min_btn: &gtk4::Button,
        popover: &gtk4::Popover,
    ) {
        // Lazy-populate popover menu only if the user opens it
        let weak_self = Rc::downgrade(self);
        popover.connect_show(move |pop| {
            if let Some(this) = weak_self.upgrade() {
                this.ensure_popover_populated(pop);
            }
        });

        // Title editing
        let weak_self = Rc::downgrade(self);
        title_entry.connect_changed(move |entry| {
            let Some(this) = weak_self.upgrade() else {
                return;
            };
            {
                let mut n = this.note.borrow_mut();
                n.title = entry.text().to_string();
                n.updated_at = now_unix_secs();
            }
            this.trigger_save();
        });

        // Body text editing & formatting changes
        if let Some(buffer) = &self.text_buffer {
            let weak_self = Rc::downgrade(self);
            buffer.connect_changed(move |_| {
                if let Some(this) = weak_self.upgrade() {
                    this.note.borrow_mut().updated_at = now_unix_secs();
                    this.trigger_save();
                }
            });

            let weak_self = Rc::downgrade(self);
            buffer.connect_apply_tag(move |_, _, _, _| {
                if let Some(this) = weak_self.upgrade() {
                    this.note.borrow_mut().updated_at = now_unix_secs();
                    this.trigger_save();
                }
            });

            let weak_self = Rc::downgrade(self);
            buffer.connect_remove_tag(move |_, _, _, _| {
                if let Some(this) = weak_self.upgrade() {
                    this.note.borrow_mut().updated_at = now_unix_secs();
                    this.trigger_save();
                }
            });
        }

        // Minimize button
        let weak_self = Rc::downgrade(self);
        min_btn.connect_clicked(move |_| {
            if let Some(this) = weak_self.upgrade() {
                this.minimize_note();
            }
        });

        // Persist size changes
        let weak_self = Rc::downgrade(self);
        self.window.connect_default_width_notify(move |_| {
            if let Some(this) = weak_self.upgrade() {
                this.record_geometry_change();
            }
        });
        let weak_self = Rc::downgrade(self);
        self.window.connect_default_height_notify(move |_| {
            if let Some(this) = weak_self.upgrade() {
                this.record_geometry_change();
            }
        });

        // Capture X11 position when window loses focus after being dragged
        let weak_self = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |win| {
            if !win.is_active() {
                if let Some(this) = weak_self.upgrade() {
                    if this.capabilities.supports_window_position {
                        this.record_geometry_change();
                    }
                }
            }
        });

        // Closing an individual note hides it and keeps it saved in SQLite (never deletes)
        let weak_self = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            let Some(this) = weak_self.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let Some(mgr) = this.manager.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if mgr.is_shutting_down() {
                return glib::Propagation::Proceed;
            }
            let id = this.note.borrow().id.clone();
            mgr.hide_note(&id);
            glib::Propagation::Stop
        });
    }

    fn ensure_popover_populated(self: &Rc<Self>, popover: &gtk4::Popover) {
        if self.popover_populated.replace(true) {
            return;
        }

        let (current_color, is_pinned, always_on_top) = {
            let n = self.note.borrow();
            (n.color, n.is_pinned, n.always_on_top)
        };

        let pop_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(8)
            .margin_end(8)
            .build();

        let swatch_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .homogeneous(true)
            .build();
        let mut checkmarks = Vec::with_capacity(NoteColor::ALL.len());
        for color in NoteColor::ALL {
            let check = gtk4::Image::from_icon_name("object-select-symbolic");
            check.set_visible(color == current_color);
            let btn = gtk4::Button::builder()
                .child(&check)
                .tooltip_text(color.display_name())
                .build();
            btn.add_css_class("color-swatch");
            btn.add_css_class(color.swatch_css_class());

            let weak_self = Rc::downgrade(self);
            let pop = popover.clone();
            btn.connect_clicked(move |_| {
                pop.popdown();
                if let Some(this) = weak_self.upgrade() {
                    this.set_color(color);
                }
            });

            swatch_row.append(&btn);
            checkmarks.push((color, check));
        }
        *self.color_checkmarks.borrow_mut() = checkmarks;

        pop_box.append(&swatch_row);
        pop_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

        let pin_check = gtk4::CheckButton::with_label("Pin note");
        pin_check.set_active(is_pinned);
        let weak_self = Rc::downgrade(self);
        pin_check.connect_toggled(move |cb| {
            let Some(this) = weak_self.upgrade() else {
                return;
            };
            if this.syncing_ui.get() {
                return;
            }
            let pinned = cb.is_active();
            this.pin_indicator.set_visible(pinned);
            {
                let mut n = this.note.borrow_mut();
                n.is_pinned = pinned;
                n.updated_at = now_unix_secs();
            }
            this.trigger_save();
        });
        pop_box.append(&pin_check);

        let on_top_check = gtk4::CheckButton::with_label("Always on top");
        on_top_check.set_active(always_on_top && self.capabilities.supports_always_on_top);
        if !self.capabilities.supports_always_on_top {
            on_top_check.set_sensitive(false);
            let reason = if self.capabilities.is_wayland {
                "Not supported natively on Wayland (use Alt+Space → Always on Top)"
            } else {
                "Build with --features x11 on X11 for Always on Top"
            };
            on_top_check.set_tooltip_text(Some(reason));
        }
        let weak_self = Rc::downgrade(self);
        on_top_check.connect_toggled(move |cb| {
            let Some(this) = weak_self.upgrade() else {
                return;
            };
            if this.syncing_ui.get() {
                return;
            }
            let enabled = cb.is_active();
            if x11_window::set_always_on_top(&this.window, enabled) {
                {
                    let mut n = this.note.borrow_mut();
                    n.always_on_top = enabled;
                    n.updated_at = now_unix_secs();
                }
                this.trigger_save();
            } else {
                this.syncing_ui.set(true);
                cb.set_active(false);
                this.syncing_ui.set(false);
            }
        });
        pop_box.append(&on_top_check);

        let pop_min_btn = gtk4::Button::with_label("Minimize");
        pop_min_btn.set_has_frame(false);
        let weak_self = Rc::downgrade(self);
        let pop = popover.clone();
        pop_min_btn.connect_clicked(move |_| {
            pop.popdown();
            if let Some(this) = weak_self.upgrade() {
                this.minimize_note();
            }
        });

        let pop_hide_btn = gtk4::Button::with_label("Hide from desktop");
        pop_hide_btn.set_has_frame(false);
        let weak_self = Rc::downgrade(self);
        let pop = popover.clone();
        pop_hide_btn.connect_clicked(move |_| {
            pop.popdown();
            if let Some(this) = weak_self.upgrade() {
                let id = this.note.borrow().id.clone();
                if let Some(mgr) = this.manager.upgrade() {
                    mgr.hide_note(&id);
                }
            }
        });

        let pop_archive_btn = gtk4::Button::with_label("Archive note");
        pop_archive_btn.set_has_frame(false);
        let weak_self = Rc::downgrade(self);
        let pop = popover.clone();
        pop_archive_btn.connect_clicked(move |_| {
            pop.popdown();
            if let Some(this) = weak_self.upgrade() {
                let id = this.note.borrow().id.clone();
                if let Some(mgr) = this.manager.upgrade() {
                    mgr.set_archived(&id, true);
                }
            }
        });

        pop_box.append(&pop_min_btn);
        pop_box.append(&pop_hide_btn);
        pop_box.append(&pop_archive_btn);
        pop_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

        let pop_delete_btn = gtk4::Button::with_label("Delete note...");
        pop_delete_btn.set_has_frame(false);
        pop_delete_btn.add_css_class("destructive-action");
        let weak_self = Rc::downgrade(self);
        let pop = popover.clone();
        pop_delete_btn.connect_clicked(move |_| {
            pop.popdown();
            if let Some(this) = weak_self.upgrade() {
                this.confirm_delete();
            }
        });
        pop_box.append(&pop_delete_btn);

        popover.set_child(Some(&pop_box));
    }

    fn record_geometry_change(&self) {
        let (w, h) = self.current_dimensions();
        let pos = if self.capabilities.supports_window_position {
            x11_window::read_window_position(&self.window)
        } else {
            None
        };

        let changed = {
            let mut n = self.note.borrow_mut();
            let mut dirty = false;
            if n.width != w || n.height != h {
                n.width = w;
                n.height = h;
                dirty = true;
            }
            if let Some((x, y)) = pos {
                if n.pos_x != Some(x) || n.pos_y != Some(y) {
                    n.pos_x = Some(x);
                    n.pos_y = Some(y);
                    dirty = true;
                }
            }
            dirty
        };

        if changed {
            self.trigger_save();
        }
    }

    fn minimize_note(&self) {
        {
            let mut n = self.note.borrow_mut();
            n.is_minimized = true;
            n.updated_at = now_unix_secs();
        }
        self.trigger_save();
        self.window.minimize();
    }

    fn set_color(&self, new_color: NoteColor) {
        for c in NoteColor::ALL {
            self.frame.remove_css_class(c.css_class());
        }
        self.frame.add_css_class(new_color.css_class());

        for (c, check) in self.color_checkmarks.borrow().iter() {
            check.set_visible(*c == new_color);
        }

        {
            let mut n = self.note.borrow_mut();
            n.color = new_color;
            n.updated_at = now_unix_secs();
        }
        self.trigger_save();
    }

    fn confirm_delete(self: &Rc<Self>) {
        let dialog = gtk4::AlertDialog::builder()
            .message("Delete this note?")
            .detail("This permanently removes the note from local storage.")
            .buttons(["Cancel", "Delete"])
            .cancel_button(0)
            .default_button(0)
            .modal(true)
            .build();

        let mgr_weak = Weak::clone(&self.manager);
        let note_id = self.note.borrow().id.clone();
        dialog.choose(
            Some(&self.window),
            None::<&gio::Cancellable>,
            move |result| {
                if matches!(result, Ok(1)) {
                    if let Some(mgr) = mgr_weak.upgrade() {
                        mgr.delete_note(&note_id);
                    }
                }
            },
        );
    }

    fn trigger_save(&self) {
        let note_id = self.note.borrow().id.clone();
        if let Some(mgr) = self.manager.upgrade() {
            mgr.mark_dirty(&note_id);
        }
    }

    fn create_formatted_buffer(note: &Note) -> gtk4::TextBuffer {
        let buffer = gtk4::TextBuffer::new(None);
        let bold = gtk4::TextTag::builder()
            .name(FormatTag::Bold.gtk_tag_name())
            .weight(700)
            .build();
        let italic = gtk4::TextTag::builder()
            .name(FormatTag::Italic.gtk_tag_name())
            .style(pango::Style::Italic)
            .build();
        let underline = gtk4::TextTag::builder()
            .name(FormatTag::Underline.gtk_tag_name())
            .underline(pango::Underline::Single)
            .build();

        let table = buffer.tag_table();
        table.add(&bold);
        table.add(&italic);
        table.add(&underline);

        // Populate text & formatting before enabling undo so opening isn't an undo step
        buffer.set_text(&note.content);
        let char_len = buffer.char_count();
        for span in &note.formatting {
            if span.start >= 0 && span.end > span.start && span.end <= char_len {
                let start = buffer.iter_at_offset(span.start);
                let end = buffer.iter_at_offset(span.end);
                buffer.apply_tag_by_name(span.tag.gtk_tag_name(), &start, &end);
            }
        }
        buffer.set_enable_undo(true);
        buffer
    }

    fn attach_text_shortcuts(text_view: &gtk4::TextView, buffer: &gtk4::TextBuffer) {
        let key_ctrl = gtk4::EventControllerKey::new();
        let buf = buffer.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            if !ctrl {
                return glib::Propagation::Proceed;
            }

            match key {
                gdk::Key::b | gdk::Key::B => {
                    Self::toggle_tag_on_selection(&buf, FormatTag::Bold);
                    glib::Propagation::Stop
                }
                gdk::Key::i | gdk::Key::I => {
                    Self::toggle_tag_on_selection(&buf, FormatTag::Italic);
                    glib::Propagation::Stop
                }
                gdk::Key::u | gdk::Key::U => {
                    Self::toggle_tag_on_selection(&buf, FormatTag::Underline);
                    glib::Propagation::Stop
                }
                gdk::Key::z | gdk::Key::Z => {
                    if mods.contains(gdk::ModifierType::SHIFT_MASK) {
                        if buf.can_redo() {
                            buf.redo();
                        }
                    } else if buf.can_undo() {
                        buf.undo();
                    }
                    glib::Propagation::Stop
                }
                gdk::Key::y | gdk::Key::Y => {
                    if buf.can_redo() {
                        buf.redo();
                    }
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        text_view.add_controller(key_ctrl);
    }

    fn toggle_tag_on_selection(buffer: &gtk4::TextBuffer, tag_kind: FormatTag) {
        let Some(tag) = buffer.tag_table().lookup(tag_kind.gtk_tag_name()) else {
            return;
        };
        let Some((start, end)) = buffer.selection_bounds() else {
            return;
        };

        let mut all_tagged = true;
        let mut cursor = start;
        while cursor.offset() < end.offset() {
            if !cursor.has_tag(&tag) {
                all_tagged = false;
                break;
            }
            if !cursor.forward_char() {
                break;
            }
        }

        buffer.begin_user_action();
        if all_tagged {
            buffer.remove_tag(&tag, &start, &end);
        } else {
            buffer.apply_tag(&tag, &start, &end);
        }
        buffer.end_user_action();
    }

    fn extract_spans(buffer: &gtk4::TextBuffer) -> Vec<TextSpan> {
        let mut spans = Vec::new();
        let table = buffer.tag_table();

        for tag_kind in [FormatTag::Bold, FormatTag::Italic, FormatTag::Underline] {
            let Some(tag) = table.lookup(tag_kind.gtk_tag_name()) else {
                continue;
            };
            let mut iter = buffer.start_iter();
            loop {
                if !iter.starts_tag(Some(&tag)) && !iter.has_tag(&tag) {
                    if !iter.forward_to_tag_toggle(Some(&tag)) {
                        break;
                    }
                }
                let start_offset = iter.offset();
                if !iter.forward_to_tag_toggle(Some(&tag)) {
                    let end_offset = buffer.end_iter().offset();
                    if end_offset > start_offset {
                        spans.push(TextSpan {
                            start: start_offset,
                            end: end_offset,
                            tag: tag_kind,
                        });
                    }
                    break;
                }
                let end_offset = iter.offset();
                if end_offset > start_offset {
                    spans.push(TextSpan {
                        start: start_offset,
                        end: end_offset,
                        tag: tag_kind,
                    });
                }
                if iter.is_end() {
                    break;
                }
            }
        }

        spans
    }
}
