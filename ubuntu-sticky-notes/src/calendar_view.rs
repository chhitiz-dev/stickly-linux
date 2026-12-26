use crate::calendar_logic::{
    current_local_datetime, expand_schedules_in_range, format_datetime, format_reminders_summary,
    split_datetime, validate_schedule_times, CivilDate, CivilTime, RecurrenceFreq, RecurrenceRule,
    ScheduleOccurrence,
};
use crate::models::{now_unix_secs, CalendarReminder, CalendarSchedule, TimeFormat};
use crate::note_manager::NoteManager;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgendaMode {
    Today,
    Upcoming,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpcomingRange {
    Days7,
    Days14,
    Days30,
    All,
}

impl UpcomingRange {
    fn from_index(idx: u32) -> Self {
        match idx {
            0 => Self::Days7,
            1 => Self::Days14,
            2 => Self::Days30,
            _ => Self::All,
        }
    }

    fn span_days(self) -> i64 {
        match self {
            Self::Days7 => 6,
            Self::Days14 => 13,
            Self::Days30 => 29,
            // Bounded 1-year lookahead for "All" to keep dynamic RRULE expansion fast.
            Self::All => 365,
        }
    }
}

const SEARCH_DEBOUNCE_MS: u64 = 180;

pub struct CalendarView {
    root: gtk4::Box,
    note_id: String,
    parent_window: glib::WeakRef<gtk4::ApplicationWindow>,
    manager: Weak<NoteManager>,
    selected_date: Cell<CivilDate>,
    mode: Cell<AgendaMode>,
    upcoming_range: Cell<UpcomingRange>,
    search_query: RefCell<String>,
    search_timer: RefCell<Option<glib::SourceId>>,
    date_label: gtk4::Label,
    today_btn: gtk4::ToggleButton,
    upcoming_btn: gtk4::ToggleButton,
    range_dropdown: gtk4::DropDown,
    list_box: gtk4::Box,
    cached_entries: RefCell<Vec<(CalendarSchedule, Vec<CalendarReminder>)>>,
}

impl CalendarView {
    pub fn new(
        note_id: String,
        parent_window: &gtk4::ApplicationWindow,
        manager: Weak<NoteManager>,
    ) -> Rc<Self> {
        let (today, _, _) = current_local_datetime();

        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .vexpand(true)
            .hexpand(true)
            .build();
        root.add_css_class("calendar-container");

        // Top navigation bar: Prev / Today / Next + date + search toggle + quick-add
        let nav_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .build();

        let prev_btn = gtk4::Button::builder()
            .icon_name("go-previous-symbolic")
            .has_frame(false)
            .tooltip_text("Previous day")
            .build();
        prev_btn.add_css_class("sticky-icon-btn");

        let go_today_btn = gtk4::Button::builder()
            .label("Today")
            .has_frame(false)
            .tooltip_text("Jump to today")
            .build();
        go_today_btn.add_css_class("calendar-chip-btn");

        let next_btn = gtk4::Button::builder()
            .icon_name("go-next-symbolic")
            .has_frame(false)
            .tooltip_text("Next day")
            .build();
        next_btn.add_css_class("sticky-icon-btn");

        let date_label = gtk4::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        date_label.add_css_class("calendar-date-heading");

        let search_toggle = gtk4::ToggleButton::builder()
            .icon_name("system-search-symbolic")
            .has_frame(false)
            .tooltip_text("Search schedules")
            .build();
        search_toggle.add_css_class("sticky-icon-btn");

        let add_btn = gtk4::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text("New Schedule")
            .build();
        add_btn.add_css_class("calendar-add-btn");

        nav_row.append(&prev_btn);
        nav_row.append(&go_today_btn);
        nav_row.append(&next_btn);
        nav_row.append(&date_label);
        nav_row.append(&search_toggle);
        nav_row.append(&add_btn);

        // View mode switcher: Today | Upcoming + optional range selector
        let mode_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();

        let today_btn = gtk4::ToggleButton::builder()
            .label("Today")
            .active(true)
            .build();
        today_btn.add_css_class("calendar-mode-btn");

        let upcoming_btn = gtk4::ToggleButton::builder()
            .label("Upcoming")
            .active(false)
            .build();
        upcoming_btn.add_css_class("calendar-mode-btn");
        upcoming_btn.set_group(Some(&today_btn));

        let spacer = gtk4::Box::builder().hexpand(true).build();
        let range_dropdown =
            gtk4::DropDown::from_strings(&["7 days", "14 days", "30 days", "All (1y)"]);
        range_dropdown.set_selected(0);
        range_dropdown.set_visible(false);
        range_dropdown.add_css_class("calendar-range-dropdown");

        mode_row.append(&today_btn);
        mode_row.append(&upcoming_btn);
        mode_row.append(&spacer);
        mode_row.append(&range_dropdown);

        // Collapsible debounced search bar
        let search_revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::None)
            .reveal_child(false)
            .build();
        let search_entry = gtk4::SearchEntry::builder()
            .placeholder_text("Search titles or descriptions...")
            .hexpand(true)
            .build();
        search_entry.add_css_class("calendar-search-entry");
        search_revealer.set_child(Some(&search_entry));

        // Scrollable agenda list
        let list_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .vexpand(true)
            .hexpand(true)
            .build();
        let scrolled = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&list_box)
            .build();

        root.append(&nav_row);
        root.append(&mode_row);
        root.append(&search_revealer);
        root.append(&scrolled);

        let view = Rc::new(Self {
            root,
            note_id,
            parent_window: parent_window.downgrade(),
            manager,
            selected_date: Cell::new(today),
            mode: Cell::new(AgendaMode::Today),
            upcoming_range: Cell::new(UpcomingRange::Days7),
            search_query: RefCell::new(String::new()),
            search_timer: RefCell::new(None),
            date_label,
            today_btn: today_btn.clone(),
            upcoming_btn: upcoming_btn.clone(),
            range_dropdown: range_dropdown.clone(),
            list_box,
            cached_entries: RefCell::new(Vec::new()),
        });

        // Navigation signals
        let weak = Rc::downgrade(&view);
        prev_btn.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.selected_date.set(v.selected_date.get().add_days(-1));
                v.render_agenda();
            }
        });

        let weak = Rc::downgrade(&view);
        next_btn.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.selected_date.set(v.selected_date.get().add_days(1));
                v.render_agenda();
            }
        });

        let weak = Rc::downgrade(&view);
        go_today_btn.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                let (now_date, _, _) = current_local_datetime();
                v.selected_date.set(now_date);
                v.render_agenda();
            }
        });

        let weak = Rc::downgrade(&view);
        today_btn.connect_toggled(move |btn| {
            if btn.is_active() {
                if let Some(v) = weak.upgrade() {
                    v.mode.set(AgendaMode::Today);
                    v.range_dropdown.set_visible(false);
                    v.render_agenda();
                }
            }
        });

        let weak = Rc::downgrade(&view);
        upcoming_btn.connect_toggled(move |btn| {
            if btn.is_active() {
                if let Some(v) = weak.upgrade() {
                    v.mode.set(AgendaMode::Upcoming);
                    v.range_dropdown.set_visible(true);
                    v.render_agenda();
                }
            }
        });

        let weak = Rc::downgrade(&view);
        range_dropdown.connect_selected_notify(move |dd| {
            if let Some(v) = weak.upgrade() {
                v.upcoming_range
                    .set(UpcomingRange::from_index(dd.selected()));
                v.render_agenda();
            }
        });

        let rev = search_revealer.clone();
        let entry_focus = search_entry.clone();
        let weak = Rc::downgrade(&view);
        search_toggle.connect_toggled(move |btn| {
            let open = btn.is_active();
            rev.set_reveal_child(open);
            if open {
                entry_focus.grab_focus();
            } else {
                entry_focus.set_text("");
                if let Some(v) = weak.upgrade() {
                    v.search_query.borrow_mut().clear();
                    v.render_agenda();
                }
            }
        });

        let weak = Rc::downgrade(&view);
        search_entry.connect_search_changed(move |entry| {
            let Some(v) = weak.upgrade() else {
                return;
            };
            if let Some(old) = v.search_timer.borrow_mut().take() {
                old.remove();
            }
            let text = entry.text().to_string();
            let weak_inner = Rc::downgrade(&v);
            let source_id =
                glib::timeout_add_local_once(Duration::from_millis(SEARCH_DEBOUNCE_MS), move || {
                    if let Some(inner) = weak_inner.upgrade() {
                        inner.search_timer.borrow_mut().take();
                        *inner.search_query.borrow_mut() = text;
                        inner.render_agenda();
                    }
                });
            *v.search_timer.borrow_mut() = Some(source_id);
        });

        let weak = Rc::downgrade(&view);
        add_btn.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                let default_date = v.selected_date.get();
                v.open_schedule_dialog(None, default_date);
            }
        });

        view.reload_from_db();
        view
    }

    pub fn widget(&self) -> &gtk4::Box {
        &self.root
    }

    pub fn focus_primary(&self) {
        if self.mode.get() == AgendaMode::Today {
            self.today_btn.grab_focus();
        } else {
            self.upcoming_btn.grab_focus();
        }
    }

    pub fn reload_from_db(&self) {
        let entries = if let Some(mgr) = self.manager.upgrade() {
            mgr.list_calendar_schedules(&self.note_id)
        } else {
            Vec::new()
        };
        *self.cached_entries.borrow_mut() = entries;
        self.render_agenda();
    }

    fn render_agenda(&self) {
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        let (now_date, now_time, _) = current_local_datetime();
        let selected = self.selected_date.get();
        let mode = self.mode.get();
        let query = self.search_query.borrow().clone();
        let entries = self.cached_entries.borrow();

        let (range_start, range_end) = match mode {
            AgendaMode::Today => {
                let date_pref = self
                    .manager
                    .upgrade()
                    .map(|m| m.current_settings().date_format)
                    .unwrap_or_default();
                self.date_label
                    .set_text(&selected.format_with_pref(date_pref));
                (selected, selected)
            }
            AgendaMode::Upcoming => {
                let span = self.upcoming_range.get().span_days();
                let end = selected.add_days(span);
                self.date_label.set_text(&format!(
                    "{} {} – {} {}",
                    selected.day,
                    &selected.month_name()[..3],
                    end.day,
                    &end.month_name()[..3]
                ));
                (selected, end)
            }
        };

        let occurrences = expand_schedules_in_range(
            &entries,
            range_start,
            range_end,
            if query.trim().is_empty() {
                None
            } else {
                Some(query.as_str())
            },
        );

        if occurrences.is_empty() {
            self.render_empty_state(mode, !query.trim().is_empty());
            return;
        }

        match mode {
            AgendaMode::Today => {
                let all_day: Vec<&ScheduleOccurrence> =
                    occurrences.iter().filter(|o| o.is_all_day).collect();
                let timed: Vec<&ScheduleOccurrence> =
                    occurrences.iter().filter(|o| !o.is_all_day).collect();

                if !all_day.is_empty() {
                    let lbl = gtk4::Label::builder()
                        .label("ALL DAY")
                        .xalign(0.0)
                        .build();
                    lbl.add_css_class("calendar-group-header");
                    self.list_box.append(&lbl);
                    for occ in all_day {
                        self.list_box.append(&self.build_schedule_row(occ, now_date, now_time));
                    }
                }
                for occ in timed {
                    self.list_box
                        .append(&self.build_schedule_row(occ, now_date, now_time));
                }
            }
            AgendaMode::Upcoming => {
                let mut current_group: Option<CivilDate> = None;
                for occ in &occurrences {
                    if current_group != Some(occ.display_date) {
                        current_group = Some(occ.display_date);
                        let hdr = gtk4::Label::builder()
                            .label(occ.display_date.format_group_header(now_date))
                            .xalign(0.0)
                            .build();
                        hdr.add_css_class("calendar-group-header");
                        self.list_box.append(&hdr);
                    }
                    self.list_box
                        .append(&self.build_schedule_row(occ, now_date, now_time));
                }
            }
        }
    }

    fn render_empty_state(&self, mode: AgendaMode, is_search: bool) {
        let box_wrap = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .valign(gtk4::Align::Center)
            .halign(gtk4::Align::Center)
            .margin_top(24)
            .margin_bottom(24)
            .build();
        let icon = gtk4::Image::from_icon_name("x-office-calendar-symbolic");
        icon.set_pixel_size(28);
        icon.set_opacity(0.45);
        let msg = if is_search {
            "No matching schedules"
        } else if mode == AgendaMode::Today {
            "No schedules for this day"
        } else {
            "No upcoming schedules"
        };
        let label = gtk4::Label::new(Some(msg));
        label.add_css_class("calendar-empty-label");
        let hint = gtk4::Label::new(Some("Click + to add a schedule"));
        hint.add_css_class("settings-hint");
        box_wrap.append(&icon);
        box_wrap.append(&label);
        box_wrap.append(&hint);
        self.list_box.append(&box_wrap);
    }

    fn build_schedule_row(
        &self,
        occ: &ScheduleOccurrence,
        now_date: CivilDate,
        now_time: CivilTime,
    ) -> gtk4::Button {
        let row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();

        let status = occ.status_badge(now_date, now_time);
        let accent = gtk4::Box::builder()
            .width_request(3)
            .vexpand(true)
            .build();
        accent.add_css_class("calendar-accent-bar");
        if occ.is_all_day {
            accent.add_css_class("calendar-accent-allday");
        } else if status == Some("Ongoing") {
            accent.add_css_class("calendar-accent-ongoing");
        } else if status == Some("Overdue") {
            accent.add_css_class("calendar-accent-overdue");
        }

        let body = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();

        let top_line = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        let time_fmt = self
            .manager
            .upgrade()
            .map(|m| m.current_settings().time_format)
            .unwrap_or(TimeFormat::H12);
        let time_lbl = gtk4::Label::builder()
            .label(occ.time_label_with_format(time_fmt))
            .xalign(0.0)
            .build();
        time_lbl.add_css_class("calendar-item-time");
        top_line.append(&time_lbl);

        if let Some(badge_text) = status {
            let badge = gtk4::Label::builder().label(badge_text).build();
            badge.add_css_class("calendar-status-badge");
            if badge_text == "Ongoing" {
                badge.add_css_class("calendar-badge-ongoing");
            } else {
                badge.add_css_class("calendar-badge-overdue");
            }
            top_line.append(&badge);
        }

        if occ.is_recurring {
            let rep_icon = gtk4::Image::from_icon_name("view-refresh-symbolic");
            rep_icon.set_pixel_size(12);
            rep_icon.set_opacity(0.6);
            top_line.append(&rep_icon);
        }

        let title_lbl = gtk4::Label::builder()
            .label(&occ.schedule.title)
            .xalign(0.0)
            .wrap(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        title_lbl.add_css_class("calendar-item-title");

        body.append(&top_line);
        body.append(&title_lbl);

        if !occ.schedule.description.trim().is_empty() {
            let first_line = occ.schedule.description.lines().next().unwrap_or("");
            let desc_lbl = gtk4::Label::builder()
                .label(first_line)
                .xalign(0.0)
                .ellipsize(gtk4::pango::EllipsizeMode::End)
                .build();
            desc_lbl.add_css_class("calendar-item-desc");
            body.append(&desc_lbl);
        }

        row.append(&accent);
        row.append(&body);

        let btn = gtk4::Button::builder().child(&row).has_frame(false).build();
        btn.add_css_class("calendar-schedule-card");
        if status == Some("Overdue") {
            btn.add_css_class("calendar-schedule-overdue");
        }

        let sched_clone = occ.schedule.clone();
        let rems_clone = occ.reminders.clone();
        let default_date = occ.display_date;
        let note_id = self.note_id.clone();
        let mgr_weak = self.manager.clone();
        let win_weak = self.parent_window.clone();
        btn.connect_clicked(move |_| {
            let Some(win) = win_weak.upgrade() else {
                return;
            };
            show_schedule_form_dialog(
                &win,
                &note_id,
                Some((sched_clone.clone(), rems_clone.clone())),
                default_date,
                mgr_weak.clone(),
            );
        });

        btn
    }

    fn open_schedule_dialog(
        &self,
        existing: Option<(CalendarSchedule, Vec<CalendarReminder>)>,
        default_date: CivilDate,
    ) {
        let Some(win) = self.parent_window.upgrade() else {
            return;
        };
        show_schedule_form_dialog(
            &win,
            &self.note_id,
            existing,
            default_date,
            self.manager.clone(),
        );
    }
}

/// Unified Schedule Creation / Edit / Details dialog (single Schedule form, zero tabs).
pub fn show_schedule_form_dialog(
    parent_window: &gtk4::ApplicationWindow,
    note_id: &str,
    existing: Option<(CalendarSchedule, Vec<CalendarReminder>)>,
    default_date: CivilDate,
    manager: Weak<NoteManager>,
) {
    let is_editing = existing.is_some();
    let (_, now_time, local_tz) = current_local_datetime();
    let default_start_time = CivilTime::new((now_time.hour + 1).min(23), 0)
        .unwrap_or(CivilTime { hour: 9, minute: 0 });
    let default_end_time = CivilTime::new((default_start_time.hour + 1).min(23), 0)
        .unwrap_or(CivilTime {
            hour: 10,
            minute: 0,
        });

    let (
        init_title,
        init_desc,
        init_all_day,
        init_sd,
        init_st,
        init_ed,
        init_et,
        init_tz,
        init_rule,
        init_until,
        init_count,
        init_rem_min,
        existing_id,
        created_at,
    ) = if let Some((sched, rems)) = existing {
        let (sd, st) = split_datetime(&sched.start_datetime).unwrap_or((default_date, None));
        let (ed, et) = split_datetime(&sched.end_datetime).unwrap_or((sd, st));
        let parsed_rule = sched
            .recurrence_rule
            .as_deref()
            .and_then(RecurrenceRule::parse);
        let first_rem = rems.first().map(|r| r.reminder_offset_min);
        (
            sched.title,
            sched.description,
            sched.is_all_day,
            sd,
            st.unwrap_or(default_start_time),
            ed,
            et.unwrap_or(default_end_time),
            if sched.timezone.is_empty() {
                local_tz.clone()
            } else {
                sched.timezone
            },
            parsed_rule,
            sched.recurrence_end_date,
            sched.recurrence_count,
            first_rem,
            Some(sched.id),
            sched.created_at,
        )
    } else {
        let default_rem = manager
            .upgrade()
            .map(|m| m.current_settings().default_reminder_min)
            .unwrap_or(Some(15));
        (
            String::new(),
            String::new(),
            false,
            default_date,
            default_start_time,
            default_date,
            default_end_time,
            local_tz,
            None,
            None,
            None,
            default_rem,
            None,
            now_unix_secs(),
        )
    };

    let dialog = gtk4::Window::builder()
        .title(if is_editing {
            "Edit Schedule"
        } else {
            "New Schedule"
        })
        .transient_for(parent_window)
        .modal(true)
        .default_width(390)
        .resizable(true)
        .build();

    let outer = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .max_content_height(600)
        .propagate_natural_height(true)
        .build();

    let root = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_top(14)
        .margin_bottom(14)
        .margin_start(14)
        .margin_end(14)
        .build();

    let title_entry = gtk4::Entry::builder()
        .placeholder_text("Schedule title (required)")
        .text(&init_title)
        .build();

    let desc_buf = gtk4::TextBuffer::new(None);
    desc_buf.set_text(&init_desc);
    let desc_view = gtk4::TextView::builder()
        .buffer(&desc_buf)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .height_request(64)
        .build();
    let desc_frame = gtk4::Frame::builder().child(&desc_view).build();

    let all_day_check = gtk4::CheckButton::builder()
        .label("All day")
        .active(init_all_day)
        .build();

    let (start_date_row, start_date_entry) = build_date_entry_row("Start date", init_sd);
    let start_time_entry = gtk4::Entry::builder()
        .placeholder_text("HH:MM")
        .text(init_st.format_24h())
        .width_chars(6)
        .build();
    let start_time_row = build_labeled_row("Start time", &start_time_entry);

    let (end_date_row, end_date_entry) = build_date_entry_row("End date", init_ed);
    let end_time_entry = gtk4::Entry::builder()
        .placeholder_text("HH:MM")
        .text(init_et.format_24h())
        .width_chars(6)
        .build();
    let end_time_row = build_labeled_row("End time", &end_time_entry);

    start_time_row.set_visible(!init_all_day);
    end_time_row.set_visible(!init_all_day);

    let st_row_c = start_time_row.clone();
    let et_row_c = end_time_row.clone();
    all_day_check.connect_toggled(move |cb| {
        let show_time = !cb.is_active();
        st_row_c.set_visible(show_time);
        et_row_c.set_visible(show_time);
    });

    // Repeat dropdown
    let repeat_dd = gtk4::DropDown::from_strings(&[
        "Does not repeat",
        "Daily",
        "Weekly",
        "Monthly",
        "Annually",
        "Every weekday (Mon–Fri)",
        "Custom...",
    ]);

    let initial_repeat_idx = match &init_rule {
        None => 0,
        Some(r) if r.is_every_weekday() => 5,
        Some(r)
            if r.freq == RecurrenceFreq::Daily
                && r.interval == 1
                && init_until.is_none()
                && init_count.is_none() =>
        {
            1
        }
        Some(r)
            if r.freq == RecurrenceFreq::Weekly
                && r.interval == 1
                && r.by_days.is_empty()
                && init_until.is_none()
                && init_count.is_none() =>
        {
            2
        }
        Some(r)
            if r.freq == RecurrenceFreq::Monthly
                && r.interval == 1
                && r.by_month_day.is_none()
                && init_until.is_none()
                && init_count.is_none() =>
        {
            3
        }
        Some(r)
            if r.freq == RecurrenceFreq::Yearly
                && r.interval == 1
                && init_until.is_none()
                && init_count.is_none() =>
        {
            4
        }
        Some(_) => 6,
    };
    repeat_dd.set_selected(initial_repeat_idx);
    let repeat_row = build_labeled_row("Repeat", &repeat_dd);

    // Custom recurrence section
    let custom_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .margin_start(8)
        .visible(initial_repeat_idx == 6)
        .build();

    let interval_spin = gtk4::SpinButton::with_range(1.0, 99.0, 1.0);
    interval_spin.set_value(
        init_rule
            .as_ref()
            .map(|r| f64::from(r.interval.max(1)))
            .unwrap_or(1.0),
    );
    let freq_dd = gtk4::DropDown::from_strings(&["day(s)", "week(s)", "month(s)", "year(s)"]);
    let init_freq_idx = match init_rule.as_ref().map(|r| r.freq) {
        Some(RecurrenceFreq::Weekly) => 1,
        Some(RecurrenceFreq::Monthly) => 2,
        Some(RecurrenceFreq::Yearly) => 3,
        _ => 0,
    };
    freq_dd.set_selected(init_freq_idx);

    let every_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    every_row.append(&gtk4::Label::new(Some("Every")));
    every_row.append(&interval_spin);
    every_row.append(&freq_dd);
    custom_box.append(&every_row);

    // Weekday toggles for custom weekly recurrence
    let weekday_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(3)
        .visible(init_freq_idx == 1)
        .build();
    let day_labels = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];
    let mut weekday_btns = Vec::with_capacity(7);
    for (idx, lbl) in day_labels.iter().enumerate() {
        let active = init_rule
            .as_ref()
            .map(|r| r.by_days.contains(&(idx as u8)))
            .unwrap_or(false);
        let btn = gtk4::ToggleButton::builder()
            .label(*lbl)
            .active(active)
            .build();
        btn.add_css_class("calendar-weekday-btn");
        weekday_row.append(&btn);
        weekday_btns.push(btn);
    }
    custom_box.append(&weekday_row);

    // Specific day of month for custom monthly recurrence
    let month_day_spin = gtk4::SpinButton::with_range(1.0, 31.0, 1.0);
    month_day_spin.set_value(
        init_rule
            .as_ref()
            .and_then(|r| r.by_month_day)
            .map(f64::from)
            .unwrap_or(f64::from(init_sd.day)),
    );
    let month_day_row = build_labeled_row("Day of month", &month_day_spin);
    month_day_row.set_visible(init_freq_idx == 2);
    custom_box.append(&month_day_row);

    // End condition
    let end_mode_dd = gtk4::DropDown::from_strings(&["Never", "On date", "After occurrences"]);
    let init_end_mode = if init_until.is_some() {
        1
    } else if init_count.is_some() {
        2
    } else {
        0
    };
    end_mode_dd.set_selected(init_end_mode);
    custom_box.append(&build_labeled_row("Ends", &end_mode_dd));

    let until_entry = gtk4::Entry::builder()
        .placeholder_text("YYYY-MM-DD")
        .text(init_until.as_deref().unwrap_or(""))
        .visible(init_end_mode == 1)
        .build();
    let count_spin = gtk4::SpinButton::with_range(1.0, 999.0, 1.0);
    count_spin.set_value(init_count.map(f64::from).unwrap_or(10.0));
    count_spin.set_visible(init_end_mode == 2);
    custom_box.append(&until_entry);
    custom_box.append(&count_spin);

    let wd_c = weekday_row.clone();
    let md_c = month_day_row.clone();
    freq_dd.connect_selected_notify(move |dd| {
        wd_c.set_visible(dd.selected() == 1);
        md_c.set_visible(dd.selected() == 2);
    });

    let u_c = until_entry.clone();
    let cnt_c = count_spin.clone();
    end_mode_dd.connect_selected_notify(move |dd| {
        u_c.set_visible(dd.selected() == 1);
        cnt_c.set_visible(dd.selected() == 2);
    });

    let cb_c = custom_box.clone();
    repeat_dd.connect_selected_notify(move |dd| {
        cb_c.set_visible(dd.selected() == 6);
    });

    // Reminder dropdown
    let reminder_dd = gtk4::DropDown::from_strings(&[
        "No reminder",
        "At time of schedule",
        "5 minutes before",
        "10 minutes before",
        "15 minutes before",
        "30 minutes before",
        "1 hour before",
        "1 day before",
        "Custom minutes...",
    ]);
    let custom_rem_spin = gtk4::SpinButton::with_range(1.0, 10080.0, 5.0);
    let (init_rem_idx, init_custom_val) = match init_rem_min {
        None => (0, 15.0),
        Some(0) => (1, 15.0),
        Some(5) => (2, 15.0),
        Some(10) => (3, 15.0),
        Some(15) => (4, 15.0),
        Some(30) => (5, 15.0),
        Some(60) => (6, 15.0),
        Some(1440) => (7, 15.0),
        Some(n) => (8, f64::from(n.max(1))),
    };
    reminder_dd.set_selected(init_rem_idx);
    custom_rem_spin.set_value(init_custom_val);
    custom_rem_spin.set_visible(init_rem_idx == 8);

    let rem_spin_c = custom_rem_spin.clone();
    reminder_dd.connect_selected_notify(move |dd| {
        rem_spin_c.set_visible(dd.selected() == 8);
    });

    let reminder_row = build_labeled_row("Reminder", &reminder_dd);

    // Sync, recurrence & timezone info
    let meta_text = match &init_rule {
        Some(r) => format!(
            "Repeats: {}  •  Time zone: {init_tz}  •  Sync: Local only",
            r.human_label()
        ),
        None => format!("Time zone: {init_tz}  •  Sync: Local only"),
    };
    let meta_info = gtk4::Label::builder()
        .label(meta_text)
        .xalign(0.0)
        .wrap(true)
        .build();
    meta_info.add_css_class("settings-hint");

    let error_label = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .build();
    error_label.add_css_class("error");

    // Action buttons
    let btn_row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();

    if let Some(ref id_for_actions) = existing_id {
        let del_btn = gtk4::Button::with_label("Delete");
        del_btn.add_css_class("destructive-action");
        let mgr_del = manager.clone();
        let id_del = id_for_actions.clone();
        let nid_del = note_id.to_string();
        let dlg_del = dialog.clone();
        let is_rec = init_rule.is_some();
        del_btn.connect_clicked(move |_| {
            let detail = if is_rec {
                "This deletes the entire recurring schedule series from local storage."
            } else {
                "This permanently removes the schedule from local storage."
            };
            let confirm = gtk4::AlertDialog::builder()
                .message("Delete this schedule?")
                .detail(detail)
                .buttons(["Cancel", "Delete"])
                .cancel_button(0)
                .default_button(0)
                .modal(true)
                .build();
            let mgr_inner = mgr_del.clone();
            let id_inner = id_del.clone();
            let nid_inner = nid_del.clone();
            let dlg_inner = dlg_del.clone();
            confirm.choose(Some(&dlg_del), None::<&gio::Cancellable>, move |res| {
                if matches!(res, Ok(1)) {
                    if let Some(mgr) = mgr_inner.upgrade() {
                        mgr.delete_calendar_schedule(&nid_inner, &id_inner);
                    }
                    dlg_inner.close();
                }
            });
        });
        btn_row.append(&del_btn);

        let dup_btn = gtk4::Button::with_label("Duplicate");
        let mgr_dup = manager.clone();
        let nid_dup = note_id.to_string();
        let dlg_dup = dialog.clone();
        let t_dup = title_entry.clone();
        let d_dup = desc_buf.clone();
        let ad_dup = all_day_check.clone();
        let sd_dup = start_date_entry.clone();
        let st_dup = start_time_entry.clone();
        let ed_dup = end_date_entry.clone();
        let et_dup = end_time_entry.clone();
        let tz_dup = init_tz.clone();
        let rep_dup = init_rule.as_ref().map(RecurrenceRule::to_rrule_string);
        let rem_dup = init_rem_min;
        dup_btn.connect_clicked(move |_| {
            let Some(sd) = CivilDate::parse(&sd_dup.text()) else {
                return;
            };
            let Some(ed) = CivilDate::parse(&ed_dup.text()) else {
                return;
            };
            let all_day = ad_dup.is_active();
            let (s_str, e_str) = if all_day {
                (format_datetime(sd, None), format_datetime(ed, None))
            } else {
                let st = CivilTime::parse(&st_dup.text()).unwrap_or(CivilTime {
                    hour: 9,
                    minute: 0,
                });
                let et = CivilTime::parse(&et_dup.text()).unwrap_or(st);
                (format_datetime(sd, Some(st)), format_datetime(ed, Some(et)))
            };
            let now = now_unix_secs();
            let (ds, de) = d_dup.bounds();
            let new_id = Uuid::new_v4().to_string();
            let copy = CalendarSchedule {
                id: new_id.clone(),
                note_id: nid_dup.clone(),
                title: format!("{} (copy)", t_dup.text().trim()),
                description: d_dup.text(&ds, &de, false).to_string(),
                start_datetime: s_str,
                end_datetime: e_str,
                is_all_day: all_day,
                timezone: tz_dup.clone(),
                recurrence_rule: rep_dup.clone(),
                recurrence_end_date: None,
                recurrence_count: None,
                parent_schedule_id: None,
                exception_date: None,
                is_cancelled: false,
                created_at: now,
                updated_at: now,
            };
            let rems = rem_dup
                .map(|m| vec![CalendarReminder::new(&new_id, m)])
                .unwrap_or_default();
            if let Some(mgr) = mgr_dup.upgrade() {
                mgr.save_calendar_schedule(&copy, &rems);
            }
            dlg_dup.close();
        });
        btn_row.append(&dup_btn);
    }

    let spacer = gtk4::Box::builder().hexpand(true).build();
    let cancel_btn = gtk4::Button::with_label("Cancel");
    let save_btn = gtk4::Button::with_label("Save");
    save_btn.add_css_class("suggested-action");
    btn_row.append(&spacer);
    btn_row.append(&cancel_btn);
    btn_row.append(&save_btn);

    // Reminder preview hint when editing
    if is_editing {
        if let Some(offset) = init_rem_min {
            let dummy = vec![CalendarReminder::new("preview", offset)];
            let hint = gtk4::Label::builder()
                .label(format!("Reminder: {}", format_reminders_summary(&dummy)))
                .xalign(0.0)
                .build();
            hint.add_css_class("settings-hint");
            root.append(&hint);
        }
    }

    root.append(&title_entry);
    root.append(&desc_frame);
    root.append(&all_day_check);
    root.append(&start_date_row);
    root.append(&start_time_row);
    root.append(&end_date_row);
    root.append(&end_time_row);
    root.append(&repeat_row);
    root.append(&custom_box);
    root.append(&reminder_row);
    root.append(&custom_rem_spin);
    root.append(&meta_info);
    root.append(&error_label);
    root.append(&btn_row);

    outer.set_child(Some(&root));
    dialog.set_child(Some(&outer));

    let dlg_cancel = dialog.clone();
    cancel_btn.connect_clicked(move |_| {
        dlg_cancel.close();
    });

    let dlg_save = dialog.clone();
    let nid_save = note_id.to_string();
    let tz_save = init_tz;
    save_btn.connect_clicked(move |_| {
        let title = title_entry.text().trim().to_string();
        let Some(sd) = CivilDate::parse(&start_date_entry.text()) else {
            error_label.set_text("Start date must be in YYYY-MM-DD format.");
            error_label.set_visible(true);
            return;
        };
        let Some(ed) = CivilDate::parse(&end_date_entry.text()) else {
            error_label.set_text("End date must be in YYYY-MM-DD format.");
            error_label.set_visible(true);
            return;
        };
        let is_all_day = all_day_check.is_active();
        let st = if is_all_day {
            None
        } else {
            CivilTime::parse(&start_time_entry.text())
        };
        let et = if is_all_day {
            None
        } else {
            CivilTime::parse(&end_time_entry.text())
        };

        if let Err(msg) = validate_schedule_times(&title, sd, st, ed, et, is_all_day) {
            error_label.set_text(&msg);
            error_label.set_visible(true);
            return;
        }

        let (rule_str, rec_until, rec_count) = match repeat_dd.selected() {
            1 => (Some("FREQ=DAILY".to_string()), None, None),
            2 => (Some("FREQ=WEEKLY".to_string()), None, None),
            3 => (Some("FREQ=MONTHLY".to_string()), None, None),
            4 => (Some("FREQ=YEARLY".to_string()), None, None),
            5 => (
                Some(RecurrenceRule::every_weekday().to_rrule_string()),
                None,
                None,
            ),
            6 => {
                let freq = match freq_dd.selected() {
                    1 => RecurrenceFreq::Weekly,
                    2 => RecurrenceFreq::Monthly,
                    3 => RecurrenceFreq::Yearly,
                    _ => RecurrenceFreq::Daily,
                };
                let by_days = if freq == RecurrenceFreq::Weekly {
                    weekday_btns
                        .iter()
                        .enumerate()
                        .filter_map(|(i, b)| if b.is_active() { Some(i as u8) } else { None })
                        .collect()
                } else {
                    Vec::new()
                };
                let by_month_day = if freq == RecurrenceFreq::Monthly {
                    Some(month_day_spin.value_as_int().clamp(1, 31) as u8)
                } else {
                    None
                };
                let rule = RecurrenceRule {
                    freq,
                    interval: interval_spin.value_as_int().max(1) as u32,
                    by_days,
                    by_month_day,
                };
                let until = if end_mode_dd.selected() == 1 {
                    let raw = until_entry.text();
                    let Some(parsed) = CivilDate::parse(&raw) else {
                        error_label.set_text("Recurrence end date must be YYYY-MM-DD.");
                        error_label.set_visible(true);
                        return;
                    };
                    Some(parsed.format_iso())
                } else {
                    None
                };
                let count = if end_mode_dd.selected() == 2 {
                    Some(count_spin.value_as_int().max(1))
                } else {
                    None
                };
                (Some(rule.to_rrule_string()), until, count)
            }
            _ => (None, None, None),
        };

        let reminder_offset = match reminder_dd.selected() {
            1 => Some(0),
            2 => Some(5),
            3 => Some(10),
            4 => Some(15),
            5 => Some(30),
            6 => Some(60),
            7 => Some(1440),
            8 => Some(custom_rem_spin.value_as_int().max(1)),
            _ => None,
        };

        let (ds, de) = desc_buf.bounds();
        let description = desc_buf.text(&ds, &de, false).to_string();
        let id = existing_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let now = now_unix_secs();

        let schedule = CalendarSchedule {
            id: id.clone(),
            note_id: nid_save.clone(),
            title,
            description,
            start_datetime: format_datetime(sd, st),
            end_datetime: format_datetime(ed, et),
            is_all_day,
            timezone: tz_save.clone(),
            recurrence_rule: rule_str,
            recurrence_end_date: rec_until,
            recurrence_count: rec_count,
            parent_schedule_id: None,
            exception_date: None,
            is_cancelled: false,
            created_at,
            updated_at: now,
        };

        let reminders = reminder_offset
            .map(|offset| vec![CalendarReminder::new(&id, offset)])
            .unwrap_or_default();

        if let Some(mgr) = manager.upgrade() {
            mgr.save_calendar_schedule(&schedule, &reminders);
        }
        dlg_save.close();
    });

    title_entry.grab_focus();
    dialog.present();
}

fn build_labeled_row(label_text: &str, widget: &impl IsA<gtk4::Widget>) -> gtk4::Box {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let label = gtk4::Label::builder()
        .label(label_text)
        .xalign(0.0)
        .width_chars(12)
        .build();
    row.append(&label);
    row.append(widget);
    row
}

fn build_date_entry_row(label_text: &str, initial: CivilDate) -> (gtk4::Box, gtk4::Entry) {
    let holder = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(4)
        .hexpand(true)
        .build();

    let entry = gtk4::Entry::builder()
        .placeholder_text("YYYY-MM-DD")
        .text(initial.format_iso())
        .width_chars(11)
        .build();

    let pick_btn = gtk4::MenuButton::builder()
        .icon_name("x-office-calendar-symbolic")
        .has_frame(false)
        .tooltip_text("Pick date")
        .build();
    let pop = gtk4::Popover::new();
    let cal = gtk4::Calendar::new();
    let entry_clone = entry.clone();
    let pop_clone = pop.clone();
    cal.connect_day_selected(move |c| {
        let dt = c.date();
        if let Some(d) = CivilDate::new(dt.year(), dt.month() as u8, dt.day_of_month() as u8) {
            entry_clone.set_text(&d.format_iso());
        }
        pop_clone.popdown();
    });
    pop.set_child(Some(&cal));
    pick_btn.set_popover(Some(&pop));

    holder.append(&entry);
    holder.append(&pick_btn);

    let row = build_labeled_row(label_text, &holder);
    (row, entry)
}
