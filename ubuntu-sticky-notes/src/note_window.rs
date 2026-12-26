use crate::calendar_view::CalendarView;
use crate::checklist::{ChecklistView, ItemsMode};
use crate::models::{
    now_unix_secs, ChecklistItem, FormatTag, ListStyle, Note, NoteColor, NoteType, TextSpan,
};
use crate::note_manager::NoteManager;
use crate::settings;
use crate::x11_window::{self, BackendCapabilities};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

const LINK_TAG_PREFIX: &str = "link-";

struct RichEditorState {
    text_view: gtk4::TextView,
    buffer: gtk4::TextBuffer,
    link_urls: RefCell<HashMap<String, String>>,
    next_link_id: Cell<u32>,
    pending_tags: RefCell<HashSet<FormatTag>>,
    last_insert: Cell<Option<(i32, i32)>>,
    applying_auto_format: Cell<bool>,
    syncing_toolbar: Cell<bool>,
    btn_h1: gtk4::ToggleButton,
    btn_h2: gtk4::ToggleButton,
    btn_bold: gtk4::ToggleButton,
    btn_italic: gtk4::ToggleButton,
    btn_underline: gtk4::ToggleButton,
    revealer: gtk4::Revealer,
    editor_focused: Cell<bool>,
    toolbar_focused: Cell<bool>,
    window_hovered: Cell<bool>,
}

impl RichEditorState {
    fn update_toolbar_visibility(&self) {
        let visible =
            self.editor_focused.get() || self.toolbar_focused.get() || self.window_hovered.get();
        self.revealer.set_reveal_child(visible);
    }

    fn ensure_link_tag(&self, url: &str) -> String {
        if let Some((existing_name, _)) = self
            .link_urls
            .borrow()
            .iter()
            .find(|(_, existing_url)| existing_url.as_str() == url)
        {
            return existing_name.clone();
        }
        let id = self.next_link_id.get();
        self.next_link_id.set(id + 1);
        let name = format!("{LINK_TAG_PREFIX}{id}");
        let tag = gtk4::TextTag::builder()
            .name(&name)
            .foreground("#1A5FB4")
            .underline(pango::Underline::Single)
            .build();
        self.buffer.tag_table().add(&tag);
        self.link_urls
            .borrow_mut()
            .insert(name.clone(), url.to_string());
        name
    }

    fn link_tag_at_iter(&self, iter: &gtk4::TextIter) -> Option<(gtk4::TextTag, String)> {
        let urls = self.link_urls.borrow();
        for tag in iter.tags() {
            if let Some(url) = tag.name().and_then(|name| urls.get(name.as_str())) {
                return Some((tag, url.clone()));
            }
        }
        None
    }

    fn link_bounds(
        &self,
        iter: &gtk4::TextIter,
        tag: &gtk4::TextTag,
    ) -> (gtk4::TextIter, gtk4::TextIter) {
        let mut start = *iter;
        if !start.starts_tag(Some(tag)) {
            start.backward_to_tag_toggle(Some(tag));
        }
        let mut end = *iter;
        if !end.ends_tag(Some(tag)) {
            end.forward_to_tag_toggle(Some(tag));
        }
        (start, end)
    }

    fn sync_toolbar_from_cursor(&self) {
        let cursor = self.buffer.iter_at_offset(self.buffer.cursor_position());
        let table = self.buffer.tag_table();
        let has_sel = self.buffer.has_selection();

        let is_active = |tag_kind: FormatTag| -> bool {
            if !has_sel && self.pending_tags.borrow().contains(&tag_kind) {
                return true;
            }
            table
                .lookup(tag_kind.gtk_tag_name())
                .map(|t| cursor.has_tag(&t))
                .unwrap_or(false)
        };

        self.syncing_toolbar.set(true);
        self.btn_h1.set_active(
            table
                .lookup(FormatTag::H1.gtk_tag_name())
                .map(|t| cursor.has_tag(&t))
                .unwrap_or(false),
        );
        self.btn_h2.set_active(
            table
                .lookup(FormatTag::H2.gtk_tag_name())
                .map(|t| cursor.has_tag(&t))
                .unwrap_or(false),
        );
        self.btn_bold.set_active(is_active(FormatTag::Bold));
        self.btn_italic.set_active(is_active(FormatTag::Italic));
        self.btn_underline
            .set_active(is_active(FormatTag::Underline));
        self.syncing_toolbar.set(false);
    }

    fn toggle_inline_tag(&self, tag_kind: FormatTag) {
        let Some(tag) = self.buffer.tag_table().lookup(tag_kind.gtk_tag_name()) else {
            return;
        };

        if let Some((start, end)) = self.buffer.selection_bounds() {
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

            self.buffer.begin_user_action();
            if all_tagged {
                self.buffer.remove_tag(&tag, &start, &end);
            } else {
                self.buffer.apply_tag(&tag, &start, &end);
            }
            self.buffer.end_user_action();
        } else {
            let mut pending = self.pending_tags.borrow_mut();
            if !pending.remove(&tag_kind) {
                pending.insert(tag_kind);
            }
        }
        self.sync_toolbar_from_cursor();
    }

    fn toggle_heading(&self, heading: FormatTag) {
        let table = self.buffer.tag_table();
        let Some(target_tag) = table.lookup(heading.gtk_tag_name()) else {
            return;
        };
        let other = if heading == FormatTag::H1 {
            FormatTag::H2
        } else {
            FormatTag::H1
        };
        let other_tag = table.lookup(other.gtk_tag_name());

        let (mut start, mut end) = self.buffer.selection_bounds().unwrap_or_else(|| {
            let iter = self.buffer.iter_at_offset(self.buffer.cursor_position());
            (iter, iter)
        });
        start.set_line_offset(0);
        if !end.ends_line() {
            end.forward_to_line_end();
        }

        let already_applied = start.has_tag(&target_tag);

        self.buffer.begin_user_action();
        if let Some(o_tag) = other_tag {
            self.buffer.remove_tag(&o_tag, &start, &end);
        }
        if already_applied {
            self.buffer.remove_tag(&target_tag, &start, &end);
        } else {
            self.buffer.apply_tag(&target_tag, &start, &end);
        }
        self.buffer.end_user_action();
        self.sync_toolbar_from_cursor();
    }

    fn remove_link_range(&self, start: &gtk4::TextIter, end: &gtk4::TextIter, tag: &gtk4::TextTag) {
        self.buffer.begin_user_action();
        self.buffer.remove_tag(tag, start, end);
        self.buffer.end_user_action();
    }

    fn try_autolink_trailing_url(&self) {
        let cursor = self.buffer.iter_at_offset(self.buffer.cursor_position());
        let mut line_start = cursor;
        line_start.set_line_offset(0);
        let text_before = self.buffer.text(&line_start, &cursor, false).to_string();
        let Some((char_start, char_end, url)) = detect_trailing_url(&text_before) else {
            return;
        };

        let start_offset = line_start.offset() + char_start as i32;
        let end_offset = line_start.offset() + char_end as i32;
        let start_iter = self.buffer.iter_at_offset(start_offset);
        let end_iter = self.buffer.iter_at_offset(end_offset);

        // Skip if already linked
        if self.link_tag_at_iter(&start_iter).is_some() {
            return;
        }

        let tag_name = self.ensure_link_tag(&url);
        if let Some(tag) = self.buffer.tag_table().lookup(&tag_name) {
            self.applying_auto_format.set(true);
            self.buffer.apply_tag(&tag, &start_iter, &end_iter);
            self.applying_auto_format.set(false);
        }
    }
}

pub struct NoteWindow {
    window: gtk4::ApplicationWindow,
    frame: gtk4::Box,
    note: RefCell<Note>,
    editor: Option<Rc<RichEditorState>>,
    checklist: Option<Rc<ChecklistView>>,
    calendar: Option<Rc<CalendarView>>,
    pin_indicator: gtk4::Image,
    color_checkmarks: RefCell<Vec<(NoteColor, gtk4::Image)>>,
    popover_populated: Cell<bool>,
    map_handled: Cell<bool>,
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
            .default_width(initial_note.width.max(220))
            .default_height(initial_note.height.max(190))
            .build();
        window.set_size_request(220, 190);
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
        if initial_note.note_type == NoteType::Calendar {
            let cal_icon = gtk4::Image::from_icon_name("x-office-calendar-symbolic");
            cal_icon.set_opacity(0.75);
            header_box.append(&cal_icon);
        }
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

        let (editor, checklist, calendar) = match initial_note.note_type {
            NoteType::Text => {
                let (editor_state, toolbar_revealer) =
                    Self::build_rich_editor(&initial_note, &window, &title_entry);
                frame.append(&toolbar_revealer);
                scrolled.set_child(Some(&editor_state.text_view));
                frame.append(&scrolled);
                (Some(editor_state), None, None)
            }
            NoteType::List => {
                let mgr_weak = Weak::clone(&manager);
                let nid = note_id.clone();
                let mgr_style = Weak::clone(&manager);
                let nid_style = note_id.clone();
                let view = ChecklistView::new(
                    note_id.clone(),
                    ItemsMode::List,
                    initial_note.list_style,
                    initial_items,
                    move || {
                        if let Some(mgr) = mgr_weak.upgrade() {
                            mgr.mark_dirty(&nid);
                        }
                    },
                    Some(move |style: ListStyle| {
                        if let Some(mgr) = mgr_style.upgrade() {
                            mgr.update_list_style(&nid_style, style);
                        }
                    }),
                );
                scrolled.set_child(Some(view.widget()));
                frame.append(&scrolled);
                (None, Some(view), None)
            }
            NoteType::Checklist => {
                let mgr_weak = Weak::clone(&manager);
                let nid = note_id.clone();
                let view = ChecklistView::new(
                    note_id.clone(),
                    ItemsMode::Checklist,
                    initial_note.list_style,
                    initial_items,
                    move || {
                        if let Some(mgr) = mgr_weak.upgrade() {
                            mgr.mark_dirty(&nid);
                        }
                    },
                    None::<fn(ListStyle)>,
                );
                scrolled.set_child(Some(view.widget()));
                frame.append(&scrolled);
                (None, Some(view), None)
            }
            NoteType::Calendar => {
                let view = CalendarView::new(note_id.clone(), &window, Weak::clone(&manager));
                frame.append(view.widget());
                (None, None, Some(view))
            }
        };

        window.set_child(Some(&frame));

        let instance = Rc::new(Self {
            window,
            frame,
            note: RefCell::new(initial_note),
            editor,
            checklist,
            calendar,
            pin_indicator,
            color_checkmarks: RefCell::new(Vec::new()),
            popover_populated: Cell::new(false),
            map_handled: Cell::new(false),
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

    pub fn set_list_style_in_memory(&self, style: ListStyle) {
        let mut n = self.note.borrow_mut();
        n.list_style = style;
        n.updated_at = now_unix_secs();
    }

    pub fn reload_calendar(&self) {
        if let Some(cal) = &self.calendar {
            cal.reload_from_db();
        }
    }

    pub fn present_and_restore_with_options(self: &Rc<Self>, force_minimized: bool) {
        let (pos_x, pos_y, is_minimized, always_on_top) = {
            let n = self.note.borrow();
            (n.pos_x, n.pos_y, n.is_minimized, n.always_on_top)
        };

        // Apply geometry, X11 stacking, surface watchers, and minimize only after map.
        let weak_self = Rc::downgrade(self);
        self.window.connect_map(move |_| {
            let Some(this) = weak_self.upgrade() else {
                return;
            };
            if this.map_handled.replace(true) {
                return;
            }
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
                let win = this.window.clone();
                glib::idle_add_local_once(move || {
                    win.minimize();
                });
            }
        });

        self.window.present();
    }

    pub fn restore_from_minimized(&self) {
        self.window.unminimize();
        self.window.present();
    }

    /// Captures latest title, text/formatting, dimensions, and X11 position into a Note snapshot.
    /// Invoked only when flushing to SQLite (not per keystroke).
    pub fn snapshot_note(&self) -> (Note, Option<Vec<ChecklistItem>>) {
        let mut note = self.note.borrow_mut();

        if let Some(editor) = &self.editor {
            let (start, end) = editor.buffer.bounds();
            note.content = editor.buffer.text(&start, &end, false).to_string();
            let urls = editor.link_urls.borrow();
            note.formatting = Self::extract_spans(&editor.buffer, &urls);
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
        if w >= 220 && h >= 190 {
            (w, h)
        } else {
            let (dw, dh) = self.window.default_size();
            (dw.max(220), dh.max(190))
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

        // Smooth focus transition from title -> content with Enter or Down arrow
        let weak_self = Rc::downgrade(self);
        title_entry.connect_activate(move |_| {
            if let Some(this) = weak_self.upgrade() {
                this.focus_content();
            }
        });

        let title_keys = gtk4::EventControllerKey::new();
        let weak_self = Rc::downgrade(self);
        title_keys.connect_key_pressed(move |_, key, _, mods| {
            if key == gdk::Key::Down
                && !mods.contains(gdk::ModifierType::ALT_MASK)
                && !mods.contains(gdk::ModifierType::CONTROL_MASK)
            {
                if let Some(this) = weak_self.upgrade() {
                    this.focus_content();
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        title_entry.add_controller(title_keys);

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

        // Body text editing, pending formatting application, auto-link, & cursor scrolling
        if let Some(editor) = &self.editor {
            let editor_ref = Rc::clone(editor);
            editor.buffer.connect_insert_text(move |buf, iter, text| {
                if editor_ref.applying_auto_format.get() {
                    return;
                }
                let char_len = text.chars().count() as i32;
                if char_len > 0 {
                    editor_ref.last_insert.set(Some((iter.offset(), char_len)));
                }
                let _ = buf;
            });

            let weak_self = Rc::downgrade(self);
            let editor_ref = Rc::clone(editor);
            editor.buffer.connect_changed(move |buf| {
                if editor_ref.applying_auto_format.get() {
                    return;
                }
                if let Some((start_off, len)) = editor_ref.last_insert.take() {
                    let pending: Vec<FormatTag> =
                        editor_ref.pending_tags.borrow().iter().copied().collect();
                    if !pending.is_empty() && len > 0 {
                        let end_off = (start_off + len).min(buf.char_count());
                        if start_off >= 0 && end_off > start_off {
                            let s = buf.iter_at_offset(start_off);
                            let e = buf.iter_at_offset(end_off);
                            editor_ref.applying_auto_format.set(true);
                            for tag_kind in pending {
                                buf.apply_tag_by_name(tag_kind.gtk_tag_name(), &s, &e);
                            }
                            editor_ref.applying_auto_format.set(false);
                        }
                    }

                    // Auto-detect URLs when user finishes a token with whitespace/newline
                    let end_off = (start_off + len).min(buf.char_count());
                    if end_off > 0 && end_off <= buf.char_count() {
                        let prev = buf.iter_at_offset(end_off - 1);
                        let cur = buf.iter_at_offset(end_off);
                        let last = buf.text(&prev, &cur, false);
                        if matches!(last.as_str(), " " | "\n" | "\t") {
                            editor_ref.try_autolink_trailing_url();
                        }
                    }
                }

                if let Some(this) = weak_self.upgrade() {
                    this.note.borrow_mut().updated_at = now_unix_secs();
                    this.trigger_save();
                }
            });

            let weak_self = Rc::downgrade(self);
            editor.buffer.connect_apply_tag(move |_, _, _, _| {
                if let Some(this) = weak_self.upgrade() {
                    this.note.borrow_mut().updated_at = now_unix_secs();
                    this.trigger_save();
                }
            });

            let weak_self = Rc::downgrade(self);
            editor.buffer.connect_remove_tag(move |_, _, _, _| {
                if let Some(this) = weak_self.upgrade() {
                    this.note.borrow_mut().updated_at = now_unix_secs();
                    this.trigger_save();
                }
            });

            // Hover reveals toolbar smoothly without cluttering unfocused notes
            let motion = gtk4::EventControllerMotion::new();
            let ed_enter = Rc::clone(editor);
            motion.connect_enter(move |_, _, _| {
                ed_enter.window_hovered.set(true);
                ed_enter.update_toolbar_visibility();
            });
            let ed_leave = Rc::clone(editor);
            motion.connect_leave(move |_| {
                ed_leave.window_hovered.set(false);
                ed_leave.update_toolbar_visibility();
            });
            self.window.add_controller(motion);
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

    fn focus_content(&self) {
        if let Some(editor) = &self.editor {
            editor.text_view.grab_focus();
        } else if let Some(list) = &self.checklist {
            list.focus_primary();
        } else if let Some(cal) = &self.calendar {
            cal.focus_primary();
        }
    }

    fn ensure_popover_populated(self: &Rc<Self>, popover: &gtk4::Popover) {
        if self.popover_populated.replace(true) {
            return;
        }

        let (current_color, current_type, is_pinned, always_on_top) = {
            let n = self.note.borrow();
            (n.color, n.note_type, n.is_pinned, n.always_on_top)
        };

        let pop_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(5)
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

        // Note type conversion buttons (kept between Text, List, and Checklist only)
        if current_type != NoteType::Calendar {
            for target_type in [NoteType::Text, NoteType::List, NoteType::Checklist] {
                if target_type == current_type {
                    continue;
                }
                let btn =
                    gtk4::Button::with_label(&format!("Convert to {}", target_type.display_name()));
                btn.set_has_frame(false);
                let weak_self = Rc::downgrade(self);
                let pop = popover.clone();
                btn.connect_clicked(move |_| {
                    pop.popdown();
                    if let Some(this) = weak_self.upgrade() {
                        this.request_type_conversion(target_type);
                    }
                });
                pop_box.append(&btn);
            }
            pop_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        }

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

    fn request_type_conversion(self: &Rc<Self>, target: NoteType) {
        let (note, items) = self.snapshot_note();
        let warning: Option<&str> = match (note.note_type, target) {
            (NoteType::Text, NoteType::List | NoteType::Checklist)
                if !note.formatting.is_empty() =>
            {
                Some(
                    "Text formatting (headings, bold, italic, underline, and links) \
                     will be converted into plain list items. No text will be deleted.",
                )
            }
            (NoteType::Checklist, NoteType::List)
                if items
                    .as_deref()
                    .map(|list| list.iter().any(|i| i.is_checked))
                    .unwrap_or(false) =>
            {
                Some(
                    "Completed checkmarks will be cleared when converting to a plain \
                     List Note. All item text will be kept.",
                )
            }
            (NoteType::Checklist, NoteType::Text)
                if items
                    .as_deref()
                    .map(|list| list.iter().any(|i| i.is_checked))
                    .unwrap_or(false) =>
            {
                Some(
                    "Checked items will be preserved with a \"[x] \" prefix in the \
                     Text Note. No content will be deleted.",
                )
            }
            _ => None,
        };

        let note_id = note.id.clone();
        if let Some(detail) = warning {
            let dialog = gtk4::AlertDialog::builder()
                .message(format!("Convert to {}?", target.display_name()))
                .detail(detail)
                .buttons(["Cancel", "Convert"])
                .cancel_button(0)
                .default_button(1)
                .modal(true)
                .build();
            let mgr_weak = Weak::clone(&self.manager);
            dialog.choose(Some(&self.window), None::<&gio::Cancellable>, move |res| {
                if matches!(res, Ok(1)) {
                    if let Some(mgr) = mgr_weak.upgrade() {
                        mgr.convert_note_type(&note_id, target);
                    }
                }
            });
        } else if let Some(mgr) = self.manager.upgrade() {
            mgr.convert_note_type(&note_id, target);
        }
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

    fn build_rich_editor(
        note: &Note,
        parent_window: &gtk4::ApplicationWindow,
        title_entry: &gtk4::Entry,
    ) -> (Rc<RichEditorState>, gtk4::Revealer) {
        let (buffer, link_urls, next_link_id) = Self::create_formatted_buffer(note);

        let text_view = gtk4::TextView::with_buffer(&buffer);
        text_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        text_view.set_hexpand(true);
        text_view.set_vexpand(true);
        text_view.set_left_margin(6);
        text_view.set_right_margin(6);
        text_view.set_top_margin(4);
        text_view.set_bottom_margin(6);
        text_view.set_cursor_visible(true);
        text_view.add_css_class("sticky-textview");

        // Compact formatting toolbar revealed on editor focus or window hover
        let toolbar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(2)
            .build();
        toolbar.add_css_class("format-toolbar");

        let btn_h1 = gtk4::ToggleButton::builder()
            .label("H1")
            .tooltip_text("Heading 1 (Ctrl+Alt+1)")
            .focus_on_click(false)
            .build();
        btn_h1.add_css_class("format-btn");

        let btn_h2 = gtk4::ToggleButton::builder()
            .label("H2")
            .tooltip_text("Heading 2 (Ctrl+Alt+2)")
            .focus_on_click(false)
            .build();
        btn_h2.add_css_class("format-btn");

        let btn_bold = gtk4::ToggleButton::builder()
            .label("B")
            .tooltip_text("Bold (Ctrl+B)")
            .focus_on_click(false)
            .build();
        btn_bold.add_css_class("format-btn");
        btn_bold.add_css_class("format-btn-bold");

        let btn_italic = gtk4::ToggleButton::builder()
            .label("I")
            .tooltip_text("Italic (Ctrl+I)")
            .focus_on_click(false)
            .build();
        btn_italic.add_css_class("format-btn");
        btn_italic.add_css_class("format-btn-italic");

        let btn_underline = gtk4::ToggleButton::builder()
            .label("U")
            .tooltip_text("Underline (Ctrl+U)")
            .focus_on_click(false)
            .build();
        btn_underline.add_css_class("format-btn");
        btn_underline.add_css_class("format-btn-underline");

        let btn_link = gtk4::Button::builder()
            .icon_name("insert-link-symbolic")
            .tooltip_text("Insert or edit hyperlink (Ctrl+K)")
            .focus_on_click(false)
            .build();
        btn_link.add_css_class("format-btn");

        toolbar.append(&btn_h1);
        toolbar.append(&btn_h2);
        toolbar.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
        toolbar.append(&btn_bold);
        toolbar.append(&btn_italic);
        toolbar.append(&btn_underline);
        toolbar.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
        toolbar.append(&btn_link);

        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::None)
            .reveal_child(false)
            .child(&toolbar)
            .build();

        let state = Rc::new(RichEditorState {
            text_view: text_view.clone(),
            buffer: buffer.clone(),
            link_urls: RefCell::new(link_urls),
            next_link_id: Cell::new(next_link_id),
            pending_tags: RefCell::new(HashSet::new()),
            last_insert: Cell::new(None),
            applying_auto_format: Cell::new(false),
            syncing_toolbar: Cell::new(false),
            btn_h1: btn_h1.clone(),
            btn_h2: btn_h2.clone(),
            btn_bold: btn_bold.clone(),
            btn_italic: btn_italic.clone(),
            btn_underline: btn_underline.clone(),
            revealer: revealer.clone(),
            editor_focused: Cell::new(false),
            toolbar_focused: Cell::new(false),
            window_hovered: Cell::new(false),
        });

        // Toolbar focus tracking
        let tb_focus = gtk4::EventControllerFocus::new();
        let st_enter = Rc::clone(&state);
        tb_focus.connect_enter(move |_| {
            st_enter.toolbar_focused.set(true);
            st_enter.update_toolbar_visibility();
        });
        let st_leave = Rc::clone(&state);
        tb_focus.connect_leave(move |_| {
            st_leave.toolbar_focused.set(false);
            st_leave.update_toolbar_visibility();
        });
        toolbar.add_controller(tb_focus);

        // Editor focus tracking
        let ed_focus = gtk4::EventControllerFocus::new();
        let st_enter = Rc::clone(&state);
        ed_focus.connect_enter(move |_| {
            st_enter.editor_focused.set(true);
            st_enter.update_toolbar_visibility();
            st_enter.sync_toolbar_from_cursor();
        });
        let st_leave = Rc::clone(&state);
        ed_focus.connect_leave(move |_| {
            st_leave.editor_focused.set(false);
            st_leave.update_toolbar_visibility();
        });
        text_view.add_controller(ed_focus);

        // Auto-scroll to keep cursor visible & sync active formatting state
        let st_cursor = Rc::clone(&state);
        buffer.connect_notify_local(Some("cursor-position"), move |buf, _| {
            let mark = buf.get_insert();
            st_cursor.text_view.scroll_mark_onscreen(&mark);
            st_cursor.sync_toolbar_from_cursor();
        });

        // Toolbar button signals
        let st = Rc::clone(&state);
        btn_h1.connect_toggled(move |_| {
            if !st.syncing_toolbar.get() {
                st.toggle_heading(FormatTag::H1);
            }
        });
        let st = Rc::clone(&state);
        btn_h2.connect_toggled(move |_| {
            if !st.syncing_toolbar.get() {
                st.toggle_heading(FormatTag::H2);
            }
        });
        let st = Rc::clone(&state);
        btn_bold.connect_toggled(move |_| {
            if !st.syncing_toolbar.get() {
                st.toggle_inline_tag(FormatTag::Bold);
            }
        });
        let st = Rc::clone(&state);
        btn_italic.connect_toggled(move |_| {
            if !st.syncing_toolbar.get() {
                st.toggle_inline_tag(FormatTag::Italic);
            }
        });
        let st = Rc::clone(&state);
        btn_underline.connect_toggled(move |_| {
            if !st.syncing_toolbar.get() {
                st.toggle_inline_tag(FormatTag::Underline);
            }
        });

        let st = Rc::clone(&state);
        let win_weak = parent_window.downgrade();
        btn_link.connect_clicked(move |_| {
            if let Some(win) = win_weak.upgrade() {
                Self::open_link_dialog(&win, &st, None);
            }
        });

        // Clicking a hyperlink opens an action popover (or opens directly with Ctrl+Click)
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        let st = Rc::clone(&state);
        let win_weak = parent_window.downgrade();
        click.connect_released(move |gesture, n_press, x, y| {
            if n_press != 1 {
                return;
            }
            let (bx, by) = st.text_view.window_to_buffer_coords(
                gtk4::TextWindowType::Text,
                x as i32,
                y as i32,
            );
            let Some(iter) = st.text_view.iter_at_location(bx, by) else {
                return;
            };
            let Some((tag, url)) = st.link_tag_at_iter(&iter) else {
                return;
            };
            let mods = gesture.current_event_state();
            if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                open_external_url(&url);
                return;
            }
            if let Some(win) = win_weak.upgrade() {
                Self::show_link_actions_popover(&st, &win, iter, tag, url, x as i32, y as i32);
            }
        });
        text_view.add_controller(click);

        // Keyboard shortcuts: B, I, U, Ctrl+Alt+1/2, Ctrl+K, Z, Y, and Up -> title
        let key_ctrl = gtk4::EventControllerKey::new();
        let st = Rc::clone(&state);
        let win_weak = parent_window.downgrade();
        let title_ref = title_entry.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            let alt = mods.contains(gdk::ModifierType::ALT_MASK);
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);

            if ctrl && alt {
                return match key {
                    gdk::Key::_1 | gdk::Key::exclam => {
                        st.toggle_heading(FormatTag::H1);
                        glib::Propagation::Stop
                    }
                    gdk::Key::_2 | gdk::Key::at => {
                        st.toggle_heading(FormatTag::H2);
                        glib::Propagation::Stop
                    }
                    _ => glib::Propagation::Proceed,
                };
            }

            if ctrl && !alt {
                return match key {
                    gdk::Key::b | gdk::Key::B if !shift => {
                        st.toggle_inline_tag(FormatTag::Bold);
                        glib::Propagation::Stop
                    }
                    gdk::Key::i | gdk::Key::I if !shift => {
                        st.toggle_inline_tag(FormatTag::Italic);
                        glib::Propagation::Stop
                    }
                    gdk::Key::u | gdk::Key::U if !shift => {
                        st.toggle_inline_tag(FormatTag::Underline);
                        glib::Propagation::Stop
                    }
                    gdk::Key::k | gdk::Key::K if !shift => {
                        if let Some(win) = win_weak.upgrade() {
                            Self::open_link_dialog(&win, &st, None);
                        }
                        glib::Propagation::Stop
                    }
                    gdk::Key::z | gdk::Key::Z => {
                        if shift {
                            if st.buffer.can_redo() {
                                st.buffer.redo();
                            }
                        } else if st.buffer.can_undo() {
                            st.buffer.undo();
                        }
                        st.sync_toolbar_from_cursor();
                        glib::Propagation::Stop
                    }
                    gdk::Key::y | gdk::Key::Y if !shift => {
                        if st.buffer.can_redo() {
                            st.buffer.redo();
                        }
                        st.sync_toolbar_from_cursor();
                        glib::Propagation::Stop
                    }
                    // Let Ctrl+A, Ctrl+C, Ctrl+V, Ctrl+Shift+Left/Right pass natively
                    _ => glib::Propagation::Proceed,
                };
            }

            if !ctrl && !alt && !shift && key == gdk::Key::Up {
                let iter = st.buffer.iter_at_offset(st.buffer.cursor_position());
                if iter.line() == 0 && !st.buffer.has_selection() {
                    title_ref.grab_focus();
                    title_ref.set_position(-1);
                    return glib::Propagation::Stop;
                }
            }

            glib::Propagation::Proceed
        });
        text_view.add_controller(key_ctrl);

        (state, revealer)
    }

    fn show_link_actions_popover(
        state: &Rc<RichEditorState>,
        parent_window: &gtk4::ApplicationWindow,
        iter: gtk4::TextIter,
        tag: gtk4::TextTag,
        url: String,
        x: i32,
        y: i32,
    ) {
        let (start, end) = state.link_bounds(&iter, &tag);
        let popover = gtk4::Popover::builder()
            .autohide(true)
            .pointing_to(&gdk::Rectangle::new(x, y, 1, 1))
            .build();
        popover.set_parent(&state.text_view);

        let container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(4)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(8)
            .margin_end(8)
            .build();

        let url_label = gtk4::Label::builder()
            .label(&url)
            .ellipsize(pango::EllipsizeMode::Middle)
            .max_width_chars(32)
            .xalign(0.0)
            .build();
        url_label.add_css_class("settings-hint");
        container.append(&url_label);

        let row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .build();
        let open_btn = gtk4::Button::with_label("Open");
        let edit_btn = gtk4::Button::with_label("Edit");
        let remove_btn = gtk4::Button::with_label("Remove");
        remove_btn.add_css_class("destructive-action");
        row.append(&open_btn);
        row.append(&edit_btn);
        row.append(&remove_btn);
        container.append(&row);

        popover.set_child(Some(&container));

        let pop_close = popover.clone();
        popover.connect_closed(move |p| {
            p.unparent();
        });

        let url_open = url.clone();
        let pop = popover.clone();
        open_btn.connect_clicked(move |_| {
            pop.popdown();
            open_external_url(&url_open);
        });

        let st = Rc::clone(state);
        let win_weak = parent_window.downgrade();
        let pop = popover.clone();
        let edit_url = url;
        let start_off = start.offset();
        let end_off = end.offset();
        let tag_edit = tag.clone();
        edit_btn.connect_clicked(move |_| {
            pop.popdown();
            if let Some(win) = win_weak.upgrade() {
                Self::open_link_dialog(
                    &win,
                    &st,
                    Some((start_off, end_off, edit_url.clone(), tag_edit.clone())),
                );
            }
        });

        let st = Rc::clone(state);
        remove_btn.connect_clicked(move |_| {
            pop_close.popdown();
            let s = st.buffer.iter_at_offset(start_off);
            let e = st.buffer.iter_at_offset(end_off);
            st.remove_link_range(&s, &e, &tag);
        });

        popover.popup();
    }

    fn open_link_dialog(
        parent_window: &gtk4::ApplicationWindow,
        state: &Rc<RichEditorState>,
        existing: Option<(i32, i32, String, gtk4::TextTag)>,
    ) {
        let is_editing = existing.is_some();
        let (sel_start, sel_end, initial_text, initial_url, old_tag) =
            if let Some((s, e, url, tag)) = existing {
                let si = state.buffer.iter_at_offset(s);
                let ei = state.buffer.iter_at_offset(e);
                let txt = state.buffer.text(&si, &ei, false).to_string();
                (s, e, txt, url, Some(tag))
            } else if let Some((si, ei)) = state.buffer.selection_bounds() {
                let txt = state.buffer.text(&si, &ei, false).to_string();
                let maybe_url = state
                    .link_tag_at_iter(&si)
                    .map(|(_, u)| u)
                    .unwrap_or_default();
                (si.offset(), ei.offset(), txt, maybe_url, None)
            } else {
                let pos = state.buffer.cursor_position();
                (pos, pos, String::new(), String::new(), None)
            };

        let dialog = gtk4::Window::builder()
            .title(if is_editing {
                "Edit Hyperlink"
            } else {
                "Insert Hyperlink"
            })
            .transient_for(parent_window)
            .modal(true)
            .resizable(false)
            .default_width(340)
            .build();

        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .margin_top(14)
            .margin_bottom(14)
            .margin_start(14)
            .margin_end(14)
            .build();

        let text_entry = gtk4::Entry::builder()
            .placeholder_text("Link text")
            .text(&initial_text)
            .build();
        let url_entry = gtk4::Entry::builder()
            .placeholder_text("https://example.com")
            .text(&initial_url)
            .build();
        let error_label = gtk4::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .visible(false)
            .build();
        error_label.add_css_class("error");

        let btn_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .halign(gtk4::Align::End)
            .build();
        let cancel_btn = gtk4::Button::with_label("Cancel");
        let apply_btn = gtk4::Button::with_label(if is_editing { "Save" } else { "Insert" });
        apply_btn.add_css_class("suggested-action");

        if is_editing {
            let remove_btn = gtk4::Button::with_label("Remove");
            remove_btn.add_css_class("destructive-action");
            let st_rm = Rc::clone(state);
            let dlg_rm = dialog.clone();
            let old_tag_rm = old_tag.clone();
            remove_btn.connect_clicked(move |_| {
                if let Some(tag) = &old_tag_rm {
                    let s = st_rm.buffer.iter_at_offset(sel_start);
                    let e = st_rm.buffer.iter_at_offset(sel_end);
                    st_rm.remove_link_range(&s, &e, tag);
                }
                dlg_rm.close();
            });
            btn_row.append(&remove_btn);
        }
        btn_row.append(&cancel_btn);
        btn_row.append(&apply_btn);

        root.append(&gtk4::Label::builder().label("Text").xalign(0.0).build());
        root.append(&text_entry);
        root.append(&gtk4::Label::builder().label("URL").xalign(0.0).build());
        root.append(&url_entry);
        root.append(&error_label);
        root.append(&btn_row);
        dialog.set_child(Some(&root));

        let dlg_cancel = dialog.clone();
        cancel_btn.connect_clicked(move |_| {
            dlg_cancel.close();
        });

        let apply_link = {
            let st = Rc::clone(state);
            let dlg = dialog.clone();
            let text_e = text_entry.clone();
            let url_e = url_entry.clone();
            let err_l = error_label;
            let old_tag_apply = old_tag;
            Rc::new(move || {
                let raw_url = url_e.text().to_string();
                let Some(valid_url) = normalize_and_validate_url(&raw_url) else {
                    err_l.set_text("Enter a valid http://, https://, or mailto: URL.");
                    err_l.set_visible(true);
                    return;
                };
                let label_text = {
                    let t = text_e.text().trim().to_string();
                    if t.is_empty() {
                        valid_url.clone()
                    } else {
                        t
                    }
                };
                let tag_name = st.ensure_link_tag(&valid_url);
                let Some(new_tag) = st.buffer.tag_table().lookup(&tag_name) else {
                    return;
                };

                st.buffer.begin_user_action();
                let mut start_iter = st.buffer.iter_at_offset(sel_start);
                let mut end_iter = st.buffer.iter_at_offset(sel_end);
                if let Some(old) = &old_tag_apply {
                    st.buffer.remove_tag(old, &start_iter, &end_iter);
                }
                if sel_start == sel_end
                    || st.buffer.text(&start_iter, &end_iter, false) != label_text
                {
                    if sel_end > sel_start {
                        st.buffer.delete(&mut start_iter, &mut end_iter);
                    }
                    let insert_off = start_iter.offset();
                    st.applying_auto_format.set(true);
                    st.buffer.insert(&mut start_iter, &label_text);
                    st.applying_auto_format.set(false);
                    let new_start = st.buffer.iter_at_offset(insert_off);
                    let new_end = st
                        .buffer
                        .iter_at_offset(insert_off + label_text.chars().count() as i32);
                    st.buffer.apply_tag(&new_tag, &new_start, &new_end);
                } else {
                    st.buffer.apply_tag(&new_tag, &start_iter, &end_iter);
                }
                st.buffer.end_user_action();
                dlg.close();
            })
        };

        let apply_click = Rc::clone(&apply_link);
        apply_btn.connect_clicked(move |_| apply_click());
        let apply_enter = Rc::clone(&apply_link);
        url_entry.connect_activate(move |_| apply_enter());

        let key_ctrl = gtk4::EventControllerKey::new();
        let dlg_esc = dialog.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                dlg_esc.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        dialog.add_controller(key_ctrl);

        dialog.present();
        if initial_text.is_empty() && !initial_url.is_empty() {
            text_entry.grab_focus();
        } else {
            url_entry.grab_focus();
        }
    }

    fn create_formatted_buffer(note: &Note) -> (gtk4::TextBuffer, HashMap<String, String>, u32) {
        let buffer = gtk4::TextBuffer::new(None);
        let h1 = gtk4::TextTag::builder()
            .name(FormatTag::H1.gtk_tag_name())
            .scale(1.42)
            .weight(700)
            .build();
        let h2 = gtk4::TextTag::builder()
            .name(FormatTag::H2.gtk_tag_name())
            .scale(1.20)
            .weight(650)
            .build();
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
        table.add(&h1);
        table.add(&h2);
        table.add(&bold);
        table.add(&italic);
        table.add(&underline);

        // Populate text & formatting before enabling undo so opening isn't an undo step
        buffer.set_text(&note.content);
        let char_len = buffer.char_count();
        let mut link_urls: HashMap<String, String> = HashMap::new();
        let mut next_link_id: u32 = 0;

        for span in &note.formatting {
            if span.start < 0 || span.end <= span.start || span.end > char_len {
                continue;
            }
            let start = buffer.iter_at_offset(span.start);
            let end = buffer.iter_at_offset(span.end);
            if span.tag == FormatTag::Link {
                let Some(raw_url) = &span.url else {
                    continue;
                };
                let Some(valid_url) = normalize_and_validate_url(raw_url) else {
                    continue;
                };
                let tag_name = if let Some((existing, _)) =
                    link_urls.iter().find(|(_, u)| u.as_str() == valid_url)
                {
                    existing.clone()
                } else {
                    let name = format!("{LINK_TAG_PREFIX}{next_link_id}");
                    next_link_id += 1;
                    let link_tag = gtk4::TextTag::builder()
                        .name(&name)
                        .foreground("#1A5FB4")
                        .underline(pango::Underline::Single)
                        .build();
                    table.add(&link_tag);
                    link_urls.insert(name.clone(), valid_url);
                    name
                };
                buffer.apply_tag_by_name(&tag_name, &start, &end);
            } else {
                buffer.apply_tag_by_name(span.tag.gtk_tag_name(), &start, &end);
            }
        }
        buffer.set_enable_undo(true);
        (buffer, link_urls, next_link_id)
    }

    fn extract_spans(
        buffer: &gtk4::TextBuffer,
        link_urls: &HashMap<String, String>,
    ) -> Vec<TextSpan> {
        let mut spans = Vec::new();
        let table = buffer.tag_table();

        for tag_kind in [
            FormatTag::H1,
            FormatTag::H2,
            FormatTag::Bold,
            FormatTag::Italic,
            FormatTag::Underline,
        ] {
            if let Some(tag) = table.lookup(tag_kind.gtk_tag_name()) {
                collect_tag_spans(buffer, &tag, tag_kind, None, &mut spans);
            }
        }

        for (tag_name, url) in link_urls {
            if let Some(tag) = table.lookup(tag_name) {
                collect_tag_spans(
                    buffer,
                    &tag,
                    FormatTag::Link,
                    Some(url.as_str()),
                    &mut spans,
                );
            }
        }

        spans.sort_by_key(|s| (s.start, s.end, s.tag.gtk_tag_name()));
        spans
    }
}

fn collect_tag_spans(
    buffer: &gtk4::TextBuffer,
    tag: &gtk4::TextTag,
    tag_kind: FormatTag,
    url: Option<&str>,
    out: &mut Vec<TextSpan>,
) {
    let mut iter = buffer.start_iter();
    loop {
        if !iter.starts_tag(Some(tag))
            && !iter.has_tag(tag)
            && !iter.forward_to_tag_toggle(Some(tag))
        {
            break;
        }
        let start_offset = iter.offset();
        if !iter.forward_to_tag_toggle(Some(tag)) {
            let end_offset = buffer.end_iter().offset();
            if end_offset > start_offset {
                out.push(TextSpan {
                    start: start_offset,
                    end: end_offset,
                    tag: tag_kind,
                    url: url.map(ToString::to_string),
                });
            }
            break;
        }
        let end_offset = iter.offset();
        if end_offset > start_offset {
            out.push(TextSpan {
                start: start_offset,
                end: end_offset,
                tag: tag_kind,
                url: url.map(ToString::to_string),
            });
        }
        if iter.is_end() {
            break;
        }
    }
}

fn open_external_url(url: &str) {
    let Some(safe_url) = normalize_and_validate_url(url) else {
        settings::log_startup(&format!("Blocked invalid URL open request: {url}"));
        return;
    };
    if let Err(err) =
        gio::AppInfo::launch_default_for_uri(&safe_url, None::<&gio::AppLaunchContext>)
    {
        settings::log_startup(&format!("Failed to open URL {safe_url}: {err}"));
    }
}

/// Validates and normalizes user-entered or auto-detected URLs.
/// Rejects empty strings, whitespace, and unsafe schemes (`javascript:`, `file:`, `data:`).
pub fn normalize_and_validate_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let rest = trimmed.split_once("://")?.1;
        let host = rest.split(['/', '?', '#']).next()?;
        if host.is_empty() || (!host.contains('.') && host != "localhost") {
            return None;
        }
        return Some(trimmed.to_string());
    }
    if lower.starts_with("mailto:") {
        let addr = &trimmed[7..];
        if addr.contains('@') && addr.contains('.') {
            return Some(trimmed.to_string());
        }
        return None;
    }
    if lower.starts_with("www.") && trimmed.len() > 6 && trimmed[4..].contains('.') {
        return Some(format!("https://{trimmed}"));
    }

    None
}

/// Finds a trailing URL token right before whitespace (returns char indices & normalized URL).
pub fn detect_trailing_url(text_before_cursor: &str) -> Option<(usize, usize, String)> {
    let trimmed_end = text_before_cursor.trim_end_matches(char::is_whitespace);
    if trimmed_end.is_empty() {
        return None;
    }
    let token_start_byte = trimmed_end
        .rfind(char::is_whitespace)
        .map(|i| i + 1)
        .unwrap_or(0);
    let raw_token = &trimmed_end[token_start_byte..];
    let stripped = raw_token.trim_end_matches(['.', ',', ';', ':', ')', ']', '!']);
    if stripped.is_empty() {
        return None;
    }
    let url = normalize_and_validate_url(stripped)?;
    let char_start = text_before_cursor[..token_start_byte].chars().count();
    let char_end = char_start + stripped.chars().count();
    Some((char_start, char_end, url))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation_accepts_safe_urls_and_rejects_unsafe() {
        assert_eq!(
            normalize_and_validate_url("https://ubuntu.com/desktop"),
            Some("https://ubuntu.com/desktop".into())
        );
        assert_eq!(
            normalize_and_validate_url("www.gtk.org"),
            Some("https://www.gtk.org".into())
        );
        assert_eq!(
            normalize_and_validate_url("mailto:dev@example.com"),
            Some("mailto:dev@example.com".into())
        );
        assert_eq!(normalize_and_validate_url("javascript:alert(1)"), None);
        assert_eq!(normalize_and_validate_url("file:///etc/passwd"), None);
        assert_eq!(normalize_and_validate_url("not a url"), None);
    }

    #[test]
    fn trailing_url_detection_strips_punctuation() {
        let hit = detect_trailing_url("Check out https://rust-lang.org, ").expect("url found");
        assert_eq!(hit.0, 10);
        assert_eq!(hit.1, 31);
        assert_eq!(hit.2, "https://rust-lang.org");
    }
}
