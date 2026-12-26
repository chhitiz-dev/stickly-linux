use crate::calendar_logic::{
    current_local_datetime, expand_schedules_in_range, format_reminders_summary, split_datetime,
    CivilDate, RecurrenceRule, ScheduleOccurrence,
};
use crate::calendar_view::show_schedule_form_dialog;
use crate::models::{
    CalendarReminder, CalendarSchedule, DateFormat, ListStyle, NoteType, NoteWithItems, TimeFormat,
};
use crate::note_manager::NoteManager;
use crate::oauth::CalendarProvider;
use crate::settings;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::time::Duration;

const SEARCH_DEBOUNCE_MS: u64 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspacePage {
    Scheduled,
    CalendarDay,
    TextNotes,
    ListNotes,
    ChecklistNotes,
    CalendarNotes,
    Settings,
}

impl WorkspacePage {
    fn title(self) -> &'static str {
        match self {
            Self::Scheduled => "Scheduled",
            Self::CalendarDay => "Calendar / Day",
            Self::TextNotes => "Text Notes",
            Self::ListNotes => "List Notes",
            Self::ChecklistNotes => "Checklist Notes",
            Self::CalendarNotes => "Calendar Notes",
            Self::Settings => "Settings",
        }
    }

    fn stack_name(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::CalendarDay => "calendar_day",
            Self::TextNotes | Self::ListNotes | Self::ChecklistNotes | Self::CalendarNotes => {
                "notes"
            }
            Self::Settings => "settings",
        }
    }

    fn note_type(self) -> Option<NoteType> {
        match self {
            Self::TextNotes => Some(NoteType::Text),
            Self::ListNotes => Some(NoteType::List),
            Self::ChecklistNotes => Some(NoteType::Checklist),
            Self::CalendarNotes => Some(NoteType::Calendar),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScheduledFilter {
    All,
    Today,
    Upcoming,
    Past,
}

impl ScheduledFilter {
    fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Today,
            2 => Self::Upcoming,
            3 => Self::Past,
            _ => Self::All,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalendarViewMode {
    Today,
    Upcoming,
}

pub struct WorkspaceWindow {
    window: gtk4::ApplicationWindow,
    manager: Weak<NoteManager>,
    header_title: gtk4::Label,
    stack: gtk4::Stack,
    active_page: Cell<WorkspacePage>,
    nav_buttons: RefCell<Vec<(WorkspacePage, gtk4::Button)>>,

    // Scheduled page widgets
    sched_count_label: gtk4::Label,
    sched_search: gtk4::SearchEntry,
    sched_filter: gtk4::DropDown,
    sched_list_box: gtk4::Box,
    sched_search_timer: RefCell<Option<glib::SourceId>>,

    // Calendar / Day page widgets
    cal_date_label: gtk4::Label,
    cal_widget: gtk4::Calendar,
    cal_selected_date: Cell<CivilDate>,
    cal_mode: Cell<CalendarViewMode>,
    cal_syncing: Cell<bool>,
    cal_list_box: gtk4::Box,

    // Shared Notes browsing page widgets
    notes_heading: gtk4::Label,
    notes_count_label: gtk4::Label,
    notes_create_btn: gtk4::Button,
    notes_search: gtk4::SearchEntry,
    notes_filter: gtk4::DropDown,
    notes_stack: gtk4::Stack,
    notes_empty_label: gtk4::Label,
    notes_flow_box: gtk4::FlowBox,
    notes_search_timer: RefCell<Option<glib::SourceId>>,
}

impl WorkspaceWindow {
    pub fn new(manager: &Rc<NoteManager>) -> Rc<Self> {
        let (today, _, _) = current_local_datetime();

        let window = gtk4::ApplicationWindow::builder()
            .application(manager.app())
            .title("Stickly")
            .default_width(940)
            .default_height(620)
            .build();
        window.set_size_request(620, 420);
        window.add_css_class("workspace-window");

        // Header bar with sidebar collapse toggle
        let header = gtk4::HeaderBar::new();
        let sidebar_toggle = gtk4::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .active(true)
            .tooltip_text("Toggle Sidebar")
            .build();
        header.pack_start(&sidebar_toggle);

        let header_title = gtk4::Label::builder()
            .label(WorkspacePage::Scheduled.title())
            .build();
        header_title.add_css_class("title");
        header.set_title_widget(Some(&header_title));
        window.set_titlebar(Some(&header));

        // Root horizontal layout: collapsible sidebar + main stack
        let root_hbox = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .hexpand(true)
            .vexpand(true)
            .build();

        let sidebar_revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideRight)
            .reveal_child(true)
            .build();

        let sidebar_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .width_request(232)
            .vexpand(true)
            .build();
        sidebar_box.add_css_class("workspace-sidebar");

        // Sidebar top bar: brand + Create New menu
        let brand_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(10)
            .margin_top(14)
            .margin_bottom(10)
            .margin_start(12)
            .margin_end(12)
            .build();

        let brand_lbl = gtk4::Label::builder().label("Stickly").xalign(0.0).build();
        brand_lbl.add_css_class("workspace-brand");

        let create_menu_btn = build_create_menu_button(Rc::downgrade(manager));
        brand_box.append(&brand_lbl);
        brand_box.append(&create_menu_btn);
        sidebar_box.append(&brand_box);

        // Scrollable nav sections
        let nav_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .build();
        let nav_inner = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(2)
            .margin_start(8)
            .margin_end(8)
            .margin_top(4)
            .margin_bottom(8)
            .build();

        let mut nav_buttons: Vec<(WorkspacePage, gtk4::Button)> = Vec::new();

        nav_inner.append(&sidebar_section_label("SCHEDULES"));
        let btn_scheduled =
            build_nav_button("view-list-symbolic", WorkspacePage::Scheduled.title());
        nav_inner.append(&btn_scheduled);
        nav_buttons.push((WorkspacePage::Scheduled, btn_scheduled));

        let btn_cal_day = build_nav_button(
            "x-office-calendar-symbolic",
            WorkspacePage::CalendarDay.title(),
        );
        nav_inner.append(&btn_cal_day);
        nav_buttons.push((WorkspacePage::CalendarDay, btn_cal_day));

        let notes_section = sidebar_section_label("STICKY NOTES");
        notes_section.set_margin_top(12);
        nav_inner.append(&notes_section);

        let btn_text = build_nav_button("document-edit-symbolic", WorkspacePage::TextNotes.title());
        nav_inner.append(&btn_text);
        nav_buttons.push((WorkspacePage::TextNotes, btn_text));

        let btn_list = build_nav_button("view-list-symbolic", WorkspacePage::ListNotes.title());
        nav_inner.append(&btn_list);
        nav_buttons.push((WorkspacePage::ListNotes, btn_list));

        let btn_checklist = build_nav_button(
            "checkbox-checked-symbolic",
            WorkspacePage::ChecklistNotes.title(),
        );
        nav_inner.append(&btn_checklist);
        nav_buttons.push((WorkspacePage::ChecklistNotes, btn_checklist));

        let btn_cal_notes = build_nav_button(
            "x-office-calendar-symbolic",
            WorkspacePage::CalendarNotes.title(),
        );
        nav_inner.append(&btn_cal_notes);
        nav_buttons.push((WorkspacePage::CalendarNotes, btn_cal_notes));

        nav_scroll.set_child(Some(&nav_inner));
        sidebar_box.append(&nav_scroll);

        // Pinned Settings footer
        let settings_sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
        let settings_wrap = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .margin_start(8)
            .margin_end(8)
            .margin_top(6)
            .margin_bottom(10)
            .build();
        let btn_settings =
            build_nav_button("emblem-system-symbolic", WorkspacePage::Settings.title());
        settings_wrap.append(&btn_settings);
        nav_buttons.push((WorkspacePage::Settings, btn_settings));

        sidebar_box.append(&settings_sep);
        sidebar_box.append(&settings_wrap);

        sidebar_revealer.set_child(Some(&sidebar_box));

        let revealer_ref = sidebar_revealer.clone();
        sidebar_toggle.connect_toggled(move |btn| {
            revealer_ref.set_reveal_child(btn.is_active());
        });

        let sidebar_sep = gtk4::Separator::new(gtk4::Orientation::Vertical);

        // Main content Stack
        let stack = gtk4::Stack::builder()
            .transition_type(gtk4::StackTransitionType::None)
            .hexpand(true)
            .vexpand(true)
            .build();

        // Build Scheduled page
        let (
            sched_page,
            sched_count_label,
            sched_search,
            sched_filter,
            sched_sync_btn,
            sched_add_btn,
            sched_list_box,
        ) = build_scheduled_page();
        stack.add_named(&sched_page, Some("scheduled"));

        // Build Calendar / Day page
        let (
            cal_page,
            cal_today_btn,
            cal_prev_btn,
            cal_next_btn,
            cal_date_label,
            cal_mode_today_btn,
            cal_mode_upcoming_btn,
            cal_add_btn,
            cal_widget,
            cal_list_box,
        ) = build_calendar_day_page(today);
        stack.add_named(&cal_page, Some("calendar_day"));

        // Build shared Notes browsing page
        let (
            notes_page,
            notes_heading,
            notes_count_label,
            notes_create_btn,
            notes_search,
            notes_filter,
            notes_stack,
            notes_empty_label,
            notes_flow_box,
        ) = build_notes_page();
        stack.add_named(&notes_page, Some("notes"));

        // Build embedded Settings page reusing shared panel
        let settings_panel =
            settings::build_settings_panel(window.upcast_ref::<gtk4::Window>(), manager);
        stack.add_named(&settings_panel, Some("settings"));

        root_hbox.append(&sidebar_revealer);
        root_hbox.append(&sidebar_sep);
        root_hbox.append(&stack);
        window.set_child(Some(&root_hbox));

        let ws = Rc::new(Self {
            window: window.clone(),
            manager: Rc::downgrade(manager),
            header_title,
            stack,
            active_page: Cell::new(WorkspacePage::Scheduled),
            nav_buttons: RefCell::new(nav_buttons),
            sched_count_label,
            sched_search,
            sched_filter,
            sched_list_box,
            sched_search_timer: RefCell::new(None),
            cal_date_label,
            cal_widget,
            cal_selected_date: Cell::new(today),
            cal_mode: Cell::new(CalendarViewMode::Today),
            cal_syncing: Cell::new(false),
            cal_list_box,
            notes_heading,
            notes_count_label,
            notes_create_btn,
            notes_search,
            notes_filter,
            notes_stack,
            notes_empty_label,
            notes_flow_box,
            notes_search_timer: RefCell::new(None),
        });

        // Wire sidebar nav buttons
        for (page, btn) in ws.nav_buttons.borrow().iter() {
            let ws_weak = Rc::downgrade(&ws);
            let target = *page;
            btn.connect_clicked(move |_| {
                if let Some(w) = ws_weak.upgrade() {
                    w.select_page(target);
                }
            });
        }

        // Wire Scheduled page controls
        {
            let ws_weak = Rc::downgrade(&ws);
            let sync_weak = sched_sync_btn.downgrade();
            sched_sync_btn.connect_clicked(move |_| {
                let Some(w) = ws_weak.upgrade() else {
                    return;
                };
                let Some(mgr) = w.manager.upgrade() else {
                    return;
                };
                if mgr.is_calendar_syncing(CalendarProvider::Google) {
                    return;
                }
                if let Some(btn) = sync_weak.upgrade() {
                    btn.set_sensitive(false);
                    btn.set_label("Syncing...");
                }
                let btn_done = sync_weak.clone();
                let ws_done = ws_weak.clone();
                mgr.sync_calendar_provider(CalendarProvider::Google, move |res| {
                    if let Some(btn) = btn_done.upgrade() {
                        btn.set_sensitive(true);
                        btn.set_label("Sync");
                    }
                    if let Some(w) = ws_done.upgrade() {
                        if let Err(err) = res {
                            w.sched_count_label.set_text(&err);
                        }
                    }
                });
            });
        }
        {
            let ws_weak = Rc::downgrade(&ws);
            sched_add_btn.connect_clicked(move |_| {
                if let Some(w) = ws_weak.upgrade() {
                    let (d, _, _) = current_local_datetime();
                    w.open_new_schedule(d);
                }
            });
        }
        {
            let ws_weak = Rc::downgrade(&ws);
            ws.sched_search.connect_search_changed(move |_| {
                if let Some(w) = ws_weak.upgrade() {
                    w.schedule_sched_search_refresh();
                }
            });
        }
        {
            let ws_weak = Rc::downgrade(&ws);
            ws.sched_filter.connect_selected_notify(move |_| {
                if let Some(w) = ws_weak.upgrade() {
                    w.render_scheduled_page();
                }
            });
        }

        // Wire Calendar / Day controls
        {
            let ws_weak = Rc::downgrade(&ws);
            cal_today_btn.connect_clicked(move |_| {
                if let Some(w) = ws_weak.upgrade() {
                    let (d, _, _) = current_local_datetime();
                    w.set_calendar_date(d);
                }
            });
        }
        {
            let ws_weak = Rc::downgrade(&ws);
            cal_prev_btn.connect_clicked(move |_| {
                if let Some(w) = ws_weak.upgrade() {
                    w.set_calendar_date(w.cal_selected_date.get().add_days(-1));
                }
            });
        }
        {
            let ws_weak = Rc::downgrade(&ws);
            cal_next_btn.connect_clicked(move |_| {
                if let Some(w) = ws_weak.upgrade() {
                    w.set_calendar_date(w.cal_selected_date.get().add_days(1));
                }
            });
        }
        {
            let ws_weak = Rc::downgrade(&ws);
            cal_mode_today_btn.connect_toggled(move |btn| {
                if btn.is_active() {
                    if let Some(w) = ws_weak.upgrade() {
                        w.cal_mode.set(CalendarViewMode::Today);
                        w.render_calendar_day_page();
                    }
                }
            });
        }
        {
            let ws_weak = Rc::downgrade(&ws);
            cal_mode_upcoming_btn.connect_toggled(move |btn| {
                if btn.is_active() {
                    if let Some(w) = ws_weak.upgrade() {
                        w.cal_mode.set(CalendarViewMode::Upcoming);
                        w.render_calendar_day_page();
                    }
                }
            });
        }
        {
            let ws_weak = Rc::downgrade(&ws);
            cal_add_btn.connect_clicked(move |_| {
                if let Some(w) = ws_weak.upgrade() {
                    w.open_new_schedule(w.cal_selected_date.get());
                }
            });
        }
        {
            let ws_weak = Rc::downgrade(&ws);
            ws.cal_widget.connect_day_selected(move |cal| {
                if let Some(w) = ws_weak.upgrade() {
                    if w.cal_syncing.get() {
                        return;
                    }
                    let dt = cal.date();
                    if let Some(d) =
                        CivilDate::new(dt.year(), dt.month() as u8, dt.day_of_month() as u8)
                    {
                        w.cal_selected_date.set(d);
                        w.render_calendar_day_page();
                    }
                }
            });
        }

        // Wire Notes page controls
        {
            let ws_weak = Rc::downgrade(&ws);
            ws.notes_create_btn.connect_clicked(move |_| {
                if let Some(w) = ws_weak.upgrade() {
                    if let (Some(nt), Some(mgr)) =
                        (w.active_page.get().note_type(), w.manager.upgrade())
                    {
                        mgr.create_note(nt);
                    }
                }
            });
        }
        {
            let ws_weak = Rc::downgrade(&ws);
            ws.notes_search.connect_search_changed(move |_| {
                if let Some(w) = ws_weak.upgrade() {
                    w.schedule_notes_search_refresh();
                }
            });
        }
        {
            let ws_weak = Rc::downgrade(&ws);
            ws.notes_filter.connect_selected_notify(move |_| {
                if let Some(w) = ws_weak.upgrade() {
                    w.render_notes_page();
                }
            });
        }

        // Cleanup timers & clear reference on close
        let ws_weak = Rc::downgrade(&ws);
        let mgr_weak = Rc::downgrade(manager);
        window.connect_close_request(move |_| {
            if let Some(w) = ws_weak.upgrade() {
                if let Some(id) = w.sched_search_timer.borrow_mut().take() {
                    id.remove();
                }
                if let Some(id) = w.notes_search_timer.borrow_mut().take() {
                    id.remove();
                }
                while let Some(child) = w.notes_flow_box.first_child() {
                    w.notes_flow_box.remove(&child);
                }
            }
            if let Some(mgr) = mgr_weak.upgrade() {
                mgr.clear_workspace_window();
            }
            glib::Propagation::Proceed
        });

        ws.select_page(WorkspacePage::Scheduled);
        ws
    }

    pub fn window(&self) -> &gtk4::ApplicationWindow {
        &self.window
    }

    pub fn present(&self) {
        self.window.set_visible(true);
        self.window.present();
    }

    pub fn refresh(&self) {
        match self.active_page.get() {
            WorkspacePage::Scheduled => self.render_scheduled_page(),
            WorkspacePage::CalendarDay => self.render_calendar_day_page(),
            WorkspacePage::TextNotes
            | WorkspacePage::ListNotes
            | WorkspacePage::ChecklistNotes
            | WorkspacePage::CalendarNotes => self.render_notes_page(),
            WorkspacePage::Settings => {}
        }
    }

    fn select_page(&self, page: WorkspacePage) {
        self.active_page.set(page);
        self.header_title.set_text(page.title());
        self.stack.set_visible_child_name(page.stack_name());

        for (p, btn) in self.nav_buttons.borrow().iter() {
            if *p == page {
                btn.add_css_class("sidebar-nav-active");
            } else {
                btn.remove_css_class("sidebar-nav-active");
            }
        }

        if let Some(nt) = page.note_type() {
            self.notes_heading.set_text(page.title());
            self.notes_create_btn
                .set_label(&format!("New {}", nt.display_name()));
            self.notes_search
                .set_placeholder_text(Some(&format!("Search {}...", page.title().to_lowercase())));
            self.notes_search.set_text("");
        }

        self.refresh();
    }

    fn open_new_schedule(&self, default_date: CivilDate) {
        let Some(mgr) = self.manager.upgrade() else {
            return;
        };
        let Some(note_id) = mgr.ensure_default_calendar_note_id() else {
            return;
        };
        show_schedule_form_dialog(
            &self.window,
            &note_id,
            None,
            default_date,
            self.manager.clone(),
        );
    }

    fn set_calendar_date(&self, date: CivilDate) {
        self.cal_selected_date.set(date);
        self.cal_syncing.set(true);
        if let Ok(dt) = glib::DateTime::from_local(
            date.year,
            i32::from(date.month),
            i32::from(date.day),
            0,
            0,
            0.0,
        ) {
            self.cal_widget.select_day(&dt);
        }
        self.cal_syncing.set(false);
        self.render_calendar_day_page();
    }

    fn schedule_sched_search_refresh(self: &Rc<Self>) {
        if let Some(old) = self.sched_search_timer.borrow_mut().take() {
            old.remove();
        }
        let weak = Rc::downgrade(self);
        let id =
            glib::timeout_add_local_once(Duration::from_millis(SEARCH_DEBOUNCE_MS), move || {
                if let Some(w) = weak.upgrade() {
                    w.sched_search_timer.borrow_mut().take();
                    w.render_scheduled_page();
                }
            });
        *self.sched_search_timer.borrow_mut() = Some(id);
    }

    fn schedule_notes_search_refresh(self: &Rc<Self>) {
        if let Some(old) = self.notes_search_timer.borrow_mut().take() {
            old.remove();
        }
        let weak = Rc::downgrade(self);
        let id =
            glib::timeout_add_local_once(Duration::from_millis(SEARCH_DEBOUNCE_MS), move || {
                if let Some(w) = weak.upgrade() {
                    w.notes_search_timer.borrow_mut().take();
                    w.render_notes_page();
                }
            });
        *self.notes_search_timer.borrow_mut() = Some(id);
    }

    fn render_scheduled_page(&self) {
        clear_box(&self.sched_list_box);

        let Some(mgr) = self.manager.upgrade() else {
            return;
        };
        let st = mgr.current_settings();
        let (today, _, _) = current_local_datetime();
        let query = self.sched_search.text().to_string();
        let query_lower = query.trim().to_lowercase();
        let filter = ScheduledFilter::from_index(self.sched_filter.selected());
        let all_entries = mgr.list_all_active_calendar_schedules();

        let items: Vec<(CivilDate, CalendarSchedule, Vec<CalendarReminder>)> = match filter {
            ScheduledFilter::All => all_entries
                .into_iter()
                .filter(|(s, _)| matches_schedule_query(s, &query_lower))
                .map(|(s, r)| {
                    let sd = split_datetime(&s.start_datetime)
                        .map(|(d, _)| d)
                        .unwrap_or(today);
                    (sd, s, r)
                })
                .collect(),
            ScheduledFilter::Today => {
                let q_opt = (!query_lower.is_empty()).then_some(query_lower.as_str());
                expand_schedules_in_range(&all_entries, today, today, q_opt)
                    .into_iter()
                    .map(|o| (o.display_date, o.schedule, o.reminders))
                    .collect()
            }
            ScheduledFilter::Upcoming => {
                let q_opt = (!query_lower.is_empty()).then_some(query_lower.as_str());
                let future_occs = expand_schedules_in_range(
                    &all_entries,
                    today.add_days(1),
                    today.add_days(365),
                    q_opt,
                );
                let mut seen = HashSet::new();
                let mut out = Vec::new();
                for occ in future_occs {
                    if seen.insert(occ.schedule.id.clone()) {
                        out.push((occ.display_date, occ.schedule, occ.reminders));
                    }
                }
                for (s, r) in all_entries {
                    if seen.contains(&s.id) || !matches_schedule_query(&s, &query_lower) {
                        continue;
                    }
                    let sd = split_datetime(&s.start_datetime)
                        .map(|(d, _)| d)
                        .unwrap_or(today);
                    let ed = split_datetime(&s.end_datetime)
                        .map(|(d, _)| d)
                        .unwrap_or(sd);
                    if ed > today || sd > today {
                        out.push((sd, s, r));
                    }
                }
                out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.title.cmp(&b.1.title)));
                out
            }
            ScheduledFilter::Past => {
                let q_opt = (!query_lower.is_empty()).then_some(query_lower.as_str());
                let active_or_future: HashSet<String> =
                    expand_schedules_in_range(&all_entries, today, today.add_days(365), q_opt)
                        .into_iter()
                        .map(|o| o.schedule.id)
                        .collect();
                let mut out: Vec<_> = all_entries
                    .into_iter()
                    .filter(|(s, _)| {
                        !active_or_future.contains(&s.id) && matches_schedule_query(s, &query_lower)
                    })
                    .filter_map(|(s, r)| {
                        let sd = split_datetime(&s.start_datetime)
                            .map(|(d, _)| d)
                            .unwrap_or(today);
                        let ed = split_datetime(&s.end_datetime)
                            .map(|(d, _)| d)
                            .unwrap_or(sd);
                        (ed < today).then_some((sd, s, r))
                    })
                    .collect();
                out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.title.cmp(&b.1.title)));
                out
            }
        };

        let count = items.len();
        self.sched_count_label.set_text(&if count == 1 {
            "1 schedule".to_string()
        } else {
            format!("{count} schedules")
        });

        if items.is_empty() {
            let msg = if query_lower.is_empty() {
                "No schedules match this filter"
            } else {
                "No schedules match your search"
            };
            self.sched_list_box.append(&empty_placeholder(msg));
            return;
        }

        let provider_map = mgr.list_synced_provider_map();
        for (display_date, sched, rems) in items {
            let source = provider_map.get(&sched.id).map(String::as_str);
            let row = self.build_schedule_row(
                display_date,
                &sched,
                &rems,
                st.date_format,
                st.time_format,
                None,
                source,
            );
            self.sched_list_box.append(&row);
        }
    }

    fn render_calendar_day_page(&self) {
        clear_box(&self.cal_list_box);

        let Some(mgr) = self.manager.upgrade() else {
            return;
        };
        let st = mgr.current_settings();
        let (now_date, now_time, _) = current_local_datetime();
        let selected = self.cal_selected_date.get();
        let mode = self.cal_mode.get();
        let entries = mgr.list_all_active_calendar_schedules();

        let (range_start, range_end) = match mode {
            CalendarViewMode::Today => {
                self.cal_date_label
                    .set_text(&selected.format_with_pref(st.date_format));
                (selected, selected)
            }
            CalendarViewMode::Upcoming => {
                let end = selected.add_days(30);
                self.cal_date_label.set_text(&format!(
                    "{} – {}",
                    selected.format_with_pref(st.date_format),
                    end.format_with_pref(st.date_format)
                ));
                (selected, end)
            }
        };

        let occurrences = expand_schedules_in_range(&entries, range_start, range_end, None);
        if occurrences.is_empty() {
            let msg = match mode {
                CalendarViewMode::Today => "No schedules for this day",
                CalendarViewMode::Upcoming => "No upcoming schedules in the next 30 days",
            };
            self.cal_list_box.append(&empty_placeholder(msg));
            return;
        }

        let provider_map = mgr.list_synced_provider_map();
        match mode {
            CalendarViewMode::Today => {
                let all_day: Vec<&ScheduleOccurrence> =
                    occurrences.iter().filter(|o| o.is_all_day).collect();
                let timed: Vec<&ScheduleOccurrence> =
                    occurrences.iter().filter(|o| !o.is_all_day).collect();

                if !all_day.is_empty() {
                    self.cal_list_box.append(&group_heading("ALL DAY"));
                    for occ in &all_day {
                        let source = provider_map.get(&occ.schedule.id).map(String::as_str);
                        let row = self.build_occurrence_row(
                            occ,
                            st.time_format,
                            now_date,
                            now_time,
                            source,
                        );
                        self.cal_list_box.append(&row);
                    }
                }
                if !timed.is_empty() {
                    if !all_day.is_empty() {
                        self.cal_list_box.append(&group_heading("SCHEDULED"));
                    }
                    for occ in timed {
                        let source = provider_map.get(&occ.schedule.id).map(String::as_str);
                        let row = self.build_occurrence_row(
                            occ,
                            st.time_format,
                            now_date,
                            now_time,
                            source,
                        );
                        self.cal_list_box.append(&row);
                    }
                }
            }
            CalendarViewMode::Upcoming => {
                let mut current_date: Option<CivilDate> = None;
                for occ in &occurrences {
                    if current_date != Some(occ.display_date) {
                        current_date = Some(occ.display_date);
                        let hdr = occ.display_date.format_group_header(now_date);
                        self.cal_list_box.append(&group_heading(&hdr));
                    }
                    let source = provider_map.get(&occ.schedule.id).map(String::as_str);
                    let row =
                        self.build_occurrence_row(occ, st.time_format, now_date, now_time, source);
                    self.cal_list_box.append(&row);
                }
            }
        }
    }

    fn build_occurrence_row(
        &self,
        occ: &ScheduleOccurrence,
        time_fmt: TimeFormat,
        now_date: CivilDate,
        now_time: crate::calendar_logic::CivilTime,
        source_provider: Option<&str>,
    ) -> gtk4::Box {
        let badge = occ.status_badge(now_date, now_time);
        let time_text = occ.time_label_with_format(time_fmt);
        self.build_schedule_row_inner(
            occ.display_date,
            &occ.schedule,
            &occ.reminders,
            &time_text,
            badge,
            source_provider,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build_schedule_row(
        &self,
        display_date: CivilDate,
        sched: &CalendarSchedule,
        rems: &[CalendarReminder],
        date_fmt: DateFormat,
        time_fmt: TimeFormat,
        badge: Option<&'static str>,
        source_provider: Option<&str>,
    ) -> gtk4::Box {
        let time_str = format_schedule_when(display_date, sched, date_fmt, time_fmt);
        self.build_schedule_row_inner(
            display_date,
            sched,
            rems,
            &time_str,
            badge,
            source_provider,
        )
    }

    fn build_schedule_row_inner(
        &self,
        display_date: CivilDate,
        sched: &CalendarSchedule,
        rems: &[CalendarReminder],
        when_label: &str,
        badge: Option<&'static str>,
        source_provider: Option<&str>,
    ) -> gtk4::Box {
        let card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .build();
        card.add_css_class("scheduled-row");

        let accent = gtk4::Box::builder().width_request(3).build();
        accent.add_css_class("calendar-accent-bar");
        if sched.is_all_day {
            accent.add_css_class("calendar-accent-allday");
        } else if badge == Some("Ongoing") {
            accent.add_css_class("calendar-accent-ongoing");
        } else if badge == Some("Overdue") {
            accent.add_css_class("calendar-accent-overdue");
            card.add_css_class("calendar-schedule-overdue");
        }
        card.append(&accent);

        let body = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();

        let top_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();

        let when_lbl = gtk4::Label::builder().label(when_label).xalign(0.0).build();
        when_lbl.add_css_class("calendar-item-time");
        top_row.append(&when_lbl);

        if let Some(status) = badge {
            let b = gtk4::Label::new(Some(status));
            b.add_css_class("calendar-status-badge");
            if status == "Ongoing" {
                b.add_css_class("calendar-badge-ongoing");
            } else {
                b.add_css_class("calendar-badge-overdue");
            }
            top_row.append(&b);
        }

        if source_provider == Some("google") {
            let g_badge = gtk4::Label::new(Some("Google"));
            g_badge.add_css_class("calendar-status-badge");
            g_badge.add_css_class("calendar-badge-google");
            top_row.append(&g_badge);
        }

        let spacer = gtk4::Box::builder().hexpand(true).build();
        top_row.append(&spacer);

        if let Some(rule_str) = sched.recurrence_rule.as_deref() {
            let tip = RecurrenceRule::parse(rule_str)
                .map(|r| r.human_label())
                .unwrap_or_else(|| "Recurring".to_string());
            let icon = gtk4::Image::from_icon_name("view-refresh-symbolic");
            icon.set_pixel_size(12);
            icon.set_opacity(0.65);
            icon.set_tooltip_text(Some(&tip));
            top_row.append(&icon);
        }

        if !rems.is_empty() {
            let tip = format_reminders_summary(rems);
            let icon = gtk4::Image::from_icon_name("alarm-symbolic");
            icon.set_pixel_size(12);
            icon.set_opacity(0.65);
            icon.set_tooltip_text(Some(&tip));
            top_row.append(&icon);
        }

        let title_lbl = gtk4::Label::builder()
            .label(&sched.title)
            .xalign(0.0)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        title_lbl.add_css_class("scheduled-row-title");

        body.append(&top_row);
        body.append(&title_lbl);

        if !sched.description.trim().is_empty() {
            let first_line = sched.description.lines().next().unwrap_or("").trim();
            let desc_lbl = gtk4::Label::builder()
                .label(first_line)
                .xalign(0.0)
                .ellipsize(gtk4::pango::EllipsizeMode::End)
                .build();
            desc_lbl.add_css_class("settings-hint");
            body.append(&desc_lbl);
        }

        card.append(&body);

        // Clicking opens the unified edit/delete/duplicate schedule form
        let click = gtk4::GestureClick::new();
        let parent_win = self.window.clone();
        let mgr_weak = self.manager.clone();
        let sched_owned = sched.clone();
        let rems_owned = rems.to_vec();
        click.connect_released(move |_, _, _, _| {
            show_schedule_form_dialog(
                &parent_win,
                &sched_owned.note_id,
                Some((sched_owned.clone(), rems_owned.clone())),
                display_date,
                mgr_weak.clone(),
            );
        });
        card.add_controller(click);

        card
    }

    fn render_notes_page(&self) {
        let Some(note_type) = self.active_page.get().note_type() else {
            return;
        };
        let Some(mgr) = self.manager.upgrade() else {
            return;
        };
        let st = mgr.current_settings();

        while let Some(child) = self.notes_flow_box.first_child() {
            self.notes_flow_box.remove(&child);
        }

        let archived = self.notes_filter.selected() == 1;
        let query = self.notes_search.text().to_string();
        let notes = mgr.list_notes_by_type(archived, &query, note_type);

        let count = notes.len();
        self.notes_count_label.set_text(&if count == 1 {
            "1 note".to_string()
        } else {
            format!("{count} notes")
        });

        if notes.is_empty() {
            let msg = if archived {
                format!(
                    "No archived {}",
                    self.active_page.get().title().to_lowercase()
                )
            } else {
                format!("No {} yet", self.active_page.get().title().to_lowercase())
            };
            self.notes_empty_label.set_text(&msg);
            self.notes_stack.set_visible_child_name("empty");
            return;
        }

        self.notes_stack.set_visible_child_name("grid");
        for entry in &notes {
            let card = self.build_note_card(entry, &mgr, st.time_format);
            self.notes_flow_box.insert(&card, -1);
        }
    }

    fn build_note_card(
        &self,
        entry: &NoteWithItems,
        mgr: &Rc<NoteManager>,
        time_fmt: TimeFormat,
    ) -> gtk4::Box {
        let note = &entry.note;
        let card = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .build();
        card.add_css_class("note-card");
        card.add_css_class(note.color.css_class());

        let header = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .build();

        if note.is_pinned {
            let pin = gtk4::Image::from_icon_name("view-pin-symbolic");
            pin.set_opacity(0.65);
            header.append(&pin);
        }

        let title_text = if note.title.trim().is_empty() {
            match note.note_type {
                NoteType::Text => "Untitled note",
                NoteType::List => "List note",
                NoteType::Checklist => "Checklist",
                NoteType::Calendar => "Calendar",
            }
        } else {
            note.title.as_str()
        };

        let title_label = gtk4::Label::builder()
            .label(title_text)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        title_label.add_css_class("note-card-title");

        let menu_btn = gtk4::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .has_frame(false)
            .build();
        menu_btn.add_css_class("sticky-icon-btn");

        let pop = gtk4::Popover::new();
        let pop_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(4)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();

        let open_btn = gtk4::Button::with_label(if note.is_archived {
            "Restore & Open"
        } else {
            "Open Note"
        });
        open_btn.set_has_frame(false);
        pop_box.append(&open_btn);

        let arch_btn = gtk4::Button::with_label(if note.is_archived {
            "Unarchive"
        } else {
            "Archive"
        });
        arch_btn.set_has_frame(false);
        pop_box.append(&arch_btn);

        let del_btn = gtk4::Button::with_label("Delete...");
        del_btn.set_has_frame(false);
        del_btn.add_css_class("destructive-action");
        pop_box.append(&del_btn);

        pop.set_child(Some(&pop_box));
        menu_btn.set_popover(Some(&pop));

        header.append(&title_label);
        header.append(&menu_btn);

        let (preview_text, footer_text) = match note.note_type {
            NoteType::Text => (
                note.content.lines().take(4).collect::<Vec<_>>().join("\n"),
                "Text Note".to_string(),
            ),
            NoteType::List => {
                let text = entry
                    .items
                    .iter()
                    .take(4)
                    .enumerate()
                    .map(|(idx, i)| match note.list_style {
                        ListStyle::Bullet => format!("• {}", i.text),
                        ListStyle::Numbered => format!("{}. {}", idx + 1, i.text),
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let total = entry.items.len();
                let footer = if total == 1 {
                    "1 item".to_string()
                } else {
                    format!("{total} items")
                };
                (text, footer)
            }
            NoteType::Checklist => {
                let text = entry
                    .items
                    .iter()
                    .take(4)
                    .map(|i| {
                        let mark = if i.is_checked { "✓" } else { "☐" };
                        format!("{mark} {}", i.text)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let done = entry.items.iter().filter(|i| i.is_checked).count();
                let total = entry.items.len();
                (text, format!("{done}/{total} done"))
            }
            NoteType::Calendar => {
                let (today, _, _) = current_local_datetime();
                let schedules = mgr.list_calendar_schedules(&note.id);
                let upcoming =
                    expand_schedules_in_range(&schedules, today, today.add_days(6), None);
                let preview = if upcoming.is_empty() {
                    "No upcoming schedules".to_string()
                } else {
                    upcoming
                        .iter()
                        .take(3)
                        .map(|o| {
                            format!(
                                "• {} {}",
                                o.time_label_with_format(time_fmt),
                                o.schedule.title
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                let count = schedules.len();
                let footer = if count == 1 {
                    "1 schedule".to_string()
                } else {
                    format!("{count} schedules")
                };
                (preview, footer)
            }
        };

        let preview_label = gtk4::Label::builder()
            .label(if preview_text.is_empty() {
                "Empty note"
            } else {
                &preview_text
            })
            .xalign(0.0)
            .yalign(0.0)
            .wrap(true)
            .lines(4)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        preview_label.add_css_class("note-card-preview");

        let footer_label = gtk4::Label::builder()
            .label(footer_text)
            .xalign(0.0)
            .build();
        footer_label.add_css_class("note-card-type");

        card.append(&header);
        card.append(&preview_label);
        card.append(&footer_label);

        let click = gtk4::GestureClick::new();
        let weak_mgr = Rc::downgrade(mgr);
        let note_id = note.id.clone();
        click.connect_released(move |_, _, _, _| {
            if let Some(m) = weak_mgr.upgrade() {
                m.open_or_focus_note(&note_id);
            }
        });
        preview_label.add_controller(click);

        let weak_mgr = Rc::downgrade(mgr);
        let note_id = note.id.clone();
        let p = pop.clone();
        open_btn.connect_clicked(move |_| {
            p.popdown();
            if let Some(m) = weak_mgr.upgrade() {
                m.open_or_focus_note(&note_id);
            }
        });

        let weak_mgr = Rc::downgrade(mgr);
        let note_id = note.id.clone();
        let target_archived = !note.is_archived;
        let p = pop.clone();
        arch_btn.connect_clicked(move |_| {
            p.popdown();
            if let Some(m) = weak_mgr.upgrade() {
                m.set_archived(&note_id, target_archived);
            }
        });

        let weak_mgr = Rc::downgrade(mgr);
        let note_id = note.id.clone();
        let parent = self.window.clone();
        del_btn.connect_clicked(move |_| {
            pop.popdown();
            let dialog = gtk4::AlertDialog::builder()
                .message("Delete this note?")
                .detail("This permanently removes the note from local storage.")
                .buttons(["Cancel", "Delete"])
                .cancel_button(0)
                .default_button(0)
                .modal(true)
                .build();
            let mgr_inner = weak_mgr.clone();
            let id = note_id.clone();
            dialog.choose(Some(&parent), None::<&gio::Cancellable>, move |res| {
                if matches!(res, Ok(1)) {
                    if let Some(m) = mgr_inner.upgrade() {
                        m.delete_note(&id);
                    }
                }
            });
        });

        card
    }
}

fn build_create_menu_button(mgr_weak: Weak<NoteManager>) -> gtk4::MenuButton {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .halign(gtk4::Align::Center)
        .build();
    row.append(&gtk4::Image::from_icon_name("list-add-symbolic"));
    row.append(&gtk4::Label::new(Some("Create New")));

    let btn = gtk4::MenuButton::builder()
        .child(&row)
        .hexpand(true)
        .tooltip_text("Create a new floating sticky note")
        .build();
    btn.add_css_class("workspace-create-btn");

    let pop = gtk4::Popover::new();
    let pop_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();

    let options = [
        ("document-edit-symbolic", "Text Note", NoteType::Text),
        ("view-list-symbolic", "List Note", NoteType::List),
        (
            "checkbox-checked-symbolic",
            "Checklist Note",
            NoteType::Checklist,
        ),
        (
            "x-office-calendar-symbolic",
            "Calendar Note",
            NoteType::Calendar,
        ),
    ];

    for (icon, label, note_type) in options {
        let item_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .build();
        item_row.append(&gtk4::Image::from_icon_name(icon));
        item_row.append(&gtk4::Label::builder().label(label).xalign(0.0).build());
        let item_btn = gtk4::Button::builder()
            .child(&item_row)
            .has_frame(false)
            .build();
        item_btn.add_css_class("sidebar-nav-btn");
        let p = pop.clone();
        let w = mgr_weak.clone();
        item_btn.connect_clicked(move |_| {
            p.popdown();
            if let Some(m) = w.upgrade() {
                m.create_note(note_type);
            }
        });
        pop_box.append(&item_btn);
    }

    pop.set_child(Some(&pop_box));
    btn.set_popover(Some(&pop));
    btn
}

fn sidebar_section_label(text: &str) -> gtk4::Label {
    let lbl = gtk4::Label::builder()
        .label(text)
        .xalign(0.0)
        .margin_start(10)
        .margin_top(6)
        .margin_bottom(2)
        .build();
    lbl.add_css_class("sidebar-section-label");
    lbl
}

fn build_nav_button(icon_name: &str, label: &str) -> gtk4::Button {
    let row = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let img = gtk4::Image::from_icon_name(icon_name);
    img.set_pixel_size(16);
    row.append(&img);
    row.append(&gtk4::Label::builder().label(label).xalign(0.0).build());
    let btn = gtk4::Button::builder()
        .child(&row)
        .has_frame(false)
        .hexpand(true)
        .build();
    btn.add_css_class("sidebar-nav-btn");
    btn
}

#[allow(clippy::type_complexity)]
fn build_scheduled_page() -> (
    gtk4::Box,
    gtk4::Label,
    gtk4::SearchEntry,
    gtk4::DropDown,
    gtk4::Button,
    gtk4::Button,
    gtk4::Box,
) {
    let page = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(22)
        .margin_end(22)
        .hexpand(true)
        .vexpand(true)
        .build();

    let header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let titles = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let heading = gtk4::Label::builder()
        .label("Scheduled")
        .xalign(0.0)
        .build();
    heading.add_css_class("workspace-header");
    let count_lbl = gtk4::Label::builder()
        .label("0 schedules")
        .xalign(0.0)
        .build();
    count_lbl.add_css_class("settings-hint");
    titles.append(&heading);
    titles.append(&count_lbl);

    let sync_btn = gtk4::Button::builder()
        .label("Sync")
        .valign(gtk4::Align::Center)
        .tooltip_text("Pull meetings and events from connected Google Calendar")
        .build();

    let add_btn = gtk4::Button::builder()
        .label("Add Schedule")
        .valign(gtk4::Align::Center)
        .build();
    add_btn.add_css_class("suggested-action");

    header.append(&titles);
    header.append(&sync_btn);
    header.append(&add_btn);

    let controls = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let search = gtk4::SearchEntry::builder()
        .placeholder_text("Search schedules...")
        .hexpand(true)
        .build();
    let filter = gtk4::DropDown::from_strings(&["All", "Today", "Upcoming", "Past"]);
    controls.append(&search);
    controls.append(&filter);

    let list_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .build();
    let scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&list_box)
        .build();

    page.append(&header);
    page.append(&controls);
    page.append(&scroll);
    (page, count_lbl, search, filter, sync_btn, add_btn, list_box)
}

#[allow(clippy::type_complexity)]
fn build_calendar_day_page(
    today: CivilDate,
) -> (
    gtk4::Box,
    gtk4::Button,
    gtk4::Button,
    gtk4::Button,
    gtk4::Label,
    gtk4::ToggleButton,
    gtk4::ToggleButton,
    gtk4::Button,
    gtk4::Calendar,
    gtk4::Box,
) {
    let page = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(22)
        .margin_end(22)
        .hexpand(true)
        .vexpand(true)
        .build();

    let header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let heading = gtk4::Label::builder()
        .label("Calendar / Day")
        .xalign(0.0)
        .build();
    heading.add_css_class("workspace-header");

    let spacer = gtk4::Box::builder().hexpand(true).build();
    let add_btn = gtk4::Button::builder().label("Add Schedule").build();
    add_btn.add_css_class("suggested-action");
    header.append(&heading);
    header.append(&spacer);
    header.append(&add_btn);

    let nav_bar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .build();
    let today_btn = gtk4::Button::with_label("Today");
    let prev_btn = gtk4::Button::from_icon_name("go-previous-symbolic");
    prev_btn.set_tooltip_text(Some("Previous day"));
    let next_btn = gtk4::Button::from_icon_name("go-next-symbolic");
    next_btn.set_tooltip_text(Some("Next day"));

    let date_lbl = gtk4::Label::builder()
        .label(today.format_long())
        .xalign(0.0)
        .hexpand(true)
        .margin_start(6)
        .build();
    date_lbl.add_css_class("calendar-date-heading");

    let mode_today = gtk4::ToggleButton::builder()
        .label("Today")
        .active(true)
        .build();
    let mode_upcoming = gtk4::ToggleButton::builder().label("Upcoming").build();
    mode_upcoming.set_group(Some(&mode_today));

    nav_bar.append(&today_btn);
    nav_bar.append(&prev_btn);
    nav_bar.append(&next_btn);
    nav_bar.append(&date_lbl);
    nav_bar.append(&mode_today);
    nav_bar.append(&mode_upcoming);

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(18)
        .vexpand(true)
        .build();

    let cal_widget = gtk4::Calendar::builder().valign(gtk4::Align::Start).build();
    cal_widget.add_css_class("workspace-calendar");

    let list_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(8)
        .hexpand(true)
        .build();
    let scroll = gtk4::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&list_box)
        .build();

    body.append(&cal_widget);
    body.append(&scroll);

    page.append(&header);
    page.append(&nav_bar);
    page.append(&body);

    (
        page,
        today_btn,
        prev_btn,
        next_btn,
        date_lbl,
        mode_today,
        mode_upcoming,
        add_btn,
        cal_widget,
        list_box,
    )
}

#[allow(clippy::type_complexity)]
fn build_notes_page() -> (
    gtk4::Box,
    gtk4::Label,
    gtk4::Label,
    gtk4::Button,
    gtk4::SearchEntry,
    gtk4::DropDown,
    gtk4::Stack,
    gtk4::Label,
    gtk4::FlowBox,
) {
    let page = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(22)
        .margin_end(22)
        .hexpand(true)
        .vexpand(true)
        .build();

    let header = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .build();
    let titles = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let heading = gtk4::Label::builder()
        .label("Text Notes")
        .xalign(0.0)
        .build();
    heading.add_css_class("workspace-header");
    let count_lbl = gtk4::Label::builder().label("0 notes").xalign(0.0).build();
    count_lbl.add_css_class("settings-hint");
    titles.append(&heading);
    titles.append(&count_lbl);

    let create_btn = gtk4::Button::builder()
        .label("New Text Note")
        .valign(gtk4::Align::Center)
        .build();
    create_btn.add_css_class("suggested-action");

    header.append(&titles);
    header.append(&create_btn);

    let controls = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(10)
        .build();
    let search = gtk4::SearchEntry::builder()
        .placeholder_text("Search notes...")
        .hexpand(true)
        .build();
    let filter = gtk4::DropDown::from_strings(&["Active", "Archived"]);
    controls.append(&search);
    controls.append(&filter);

    let notes_stack = gtk4::Stack::builder()
        .transition_type(gtk4::StackTransitionType::None)
        .vexpand(true)
        .build();

    let empty_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .valign(gtk4::Align::Center)
        .halign(gtk4::Align::Center)
        .build();
    let empty_label = gtk4::Label::new(Some("No notes yet"));
    empty_label.add_css_class("settings-hint");
    empty_box.append(&empty_label);

    let flow_box = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .max_children_per_line(4)
        .row_spacing(12)
        .column_spacing(12)
        .valign(gtk4::Align::Start)
        .build();

    let scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&flow_box)
        .build();

    notes_stack.add_named(&empty_box, Some("empty"));
    notes_stack.add_named(&scroll, Some("grid"));

    page.append(&header);
    page.append(&controls);
    page.append(&notes_stack);

    (
        page,
        heading,
        count_lbl,
        create_btn,
        search,
        filter,
        notes_stack,
        empty_label,
        flow_box,
    )
}

fn clear_box(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn group_heading(text: &str) -> gtk4::Label {
    let lbl = gtk4::Label::builder().label(text).xalign(0.0).build();
    lbl.add_css_class("calendar-group-header");
    lbl
}

fn empty_placeholder(text: &str) -> gtk4::Label {
    let lbl = gtk4::Label::builder()
        .label(text)
        .halign(gtk4::Align::Center)
        .margin_top(48)
        .build();
    lbl.add_css_class("settings-hint");
    lbl
}

fn matches_schedule_query(sched: &CalendarSchedule, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    sched.title.to_lowercase().contains(query_lower)
        || sched.description.to_lowercase().contains(query_lower)
}

fn format_schedule_when(
    display_date: CivilDate,
    sched: &CalendarSchedule,
    date_fmt: DateFormat,
    time_fmt: TimeFormat,
) -> String {
    let date_str = display_date.format_with_pref(date_fmt);
    if sched.is_all_day {
        return format!("{date_str}  •  All day");
    }
    let fmt_t = |t: crate::calendar_logic::CivilTime| match time_fmt {
        TimeFormat::H12 => t.format_12h(),
        TimeFormat::H24 => t.format_24h(),
    };
    let st = split_datetime(&sched.start_datetime).and_then(|(_, t)| t);
    let et = split_datetime(&sched.end_datetime).and_then(|(_, t)| t);
    match (st, et) {
        (Some(s), Some(e)) if s == e => format!("{date_str}  •  {}", fmt_t(s)),
        (Some(s), Some(e)) => format!("{date_str}  •  {} – {}", fmt_t(s), fmt_t(e)),
        (Some(s), None) => format!("{date_str}  •  {}", fmt_t(s)),
        _ => date_str,
    }
}
