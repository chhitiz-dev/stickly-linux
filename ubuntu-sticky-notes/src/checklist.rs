use crate::models::{now_unix_secs, ChecklistItem};
use gtk4::gdk;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

type ChangeCallback = Rc<dyn Fn()>;

pub struct ChecklistView {
    container: gtk4::Box,
    note_id: String,
    items: Rc<RefCell<Vec<ChecklistItem>>>,
    pending_list: gtk4::ListBox,
    completed_list: gtk4::ListBox,
    completed_separator: gtk4::Separator,
    completed_header: gtk4::Label,
    on_change: ChangeCallback,
}

impl ChecklistView {
    pub fn new(
        note_id: String,
        initial_items: Vec<ChecklistItem>,
        on_change: impl Fn() + 'static,
    ) -> Rc<Self> {
        let container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .vexpand(true)
            .build();
        container.add_css_class("checklist-container");

        let pending_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .build();
        pending_list.add_css_class("checklist-list");

        // Inline "+ Add item..." entry row
        let add_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .build();
        let add_icon = gtk4::Image::from_icon_name("list-add-symbolic");
        add_icon.set_opacity(0.65);
        let add_entry = gtk4::Entry::builder()
            .placeholder_text("Add item...")
            .has_frame(false)
            .hexpand(true)
            .build();
        add_entry.add_css_class("checklist-entry");
        add_row.append(&add_icon);
        add_row.append(&add_entry);

        let completed_separator = gtk4::Separator::new(gtk4::Orientation::Horizontal);
        let completed_header = gtk4::Label::builder().xalign(0.0).build();
        completed_header.add_css_class("checklist-section-header");

        let completed_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .build();
        completed_list.add_css_class("checklist-completed");

        container.append(&pending_list);
        container.append(&add_row);
        container.append(&completed_separator);
        container.append(&completed_header);
        container.append(&completed_list);

        let view = Rc::new(Self {
            container,
            note_id,
            items: Rc::new(RefCell::new(initial_items)),
            pending_list,
            completed_list,
            completed_separator,
            completed_header,
            on_change: Rc::new(on_change),
        });

        let view_weak = Rc::downgrade(&view);
        add_entry.connect_activate(move |entry| {
            let text = entry.text().trim().to_string();
            if text.is_empty() {
                return;
            }
            if let Some(v) = view_weak.upgrade() {
                v.add_item(text);
                entry.set_text("");
                entry.grab_focus();
            }
        });

        view.rebuild_lists(None);
        view
    }

    pub fn widget(&self) -> &gtk4::Box {
        &self.container
    }

    pub fn snapshot_items(&self) -> Vec<ChecklistItem> {
        self.items.borrow().clone()
    }

    pub fn add_item(self: &Rc<Self>, text: String) {
        {
            let mut items = self.items.borrow_mut();
            let next_pos = items
                .iter()
                .map(|i| i.position)
                .max()
                .map(|m| m + 1)
                .unwrap_or(0);
            items.push(ChecklistItem::new(&self.note_id, text, next_pos));
        }
        self.rebuild_lists(None);
        self.notify_change();
    }

    fn insert_item_after(self: &Rc<Self>, after_id: &str) {
        let new_id = {
            let mut items = self.items.borrow_mut();
            insert_blank_item_after(&mut items, &self.note_id, after_id)
        };
        self.rebuild_lists(Some(&new_id));
        self.notify_change();
    }

    fn toggle_item(self: &Rc<Self>, item_id: &str, checked: bool) {
        {
            let mut items = self.items.borrow_mut();
            if let Some(item) = items.iter_mut().find(|i| i.id == item_id) {
                item.is_checked = checked;
                item.updated_at = now_unix_secs();
            }
        }
        self.rebuild_lists(None);
        self.notify_change();
    }

    fn delete_item(self: &Rc<Self>, item_id: &str) {
        {
            let mut items = self.items.borrow_mut();
            items.retain(|i| i.id != item_id);
        }
        self.rebuild_lists(None);
        self.notify_change();
    }

    fn move_pending_item(self: &Rc<Self>, item_id: &str, delta: isize) {
        let changed = {
            let mut items = self.items.borrow_mut();
            reorder_pending_item(&mut items, item_id, delta)
        };

        if changed {
            self.rebuild_lists(None);
            self.notify_change();
        }
    }

    fn rebuild_lists(self: &Rc<Self>, focus_item_id: Option<&str>) {
        while let Some(child) = self.pending_list.first_child() {
            self.pending_list.remove(&child);
        }
        while let Some(child) = self.completed_list.first_child() {
            self.completed_list.remove(&child);
        }

        let (pending, completed) = {
            let items = self.items.borrow();
            partition_and_sort_items(&items)
        };

        let pending_len = pending.len();
        let mut entry_to_focus: Option<gtk4::Entry> = None;
        for (idx, item) in pending.into_iter().enumerate() {
            let should_focus = focus_item_id == Some(item.id.as_str());
            let (row, entry) = self.build_pending_row(item, idx > 0, idx + 1 < pending_len);
            self.pending_list.append(&row);
            if should_focus {
                entry_to_focus = Some(entry);
            }
        }

        if let Some(entry) = entry_to_focus {
            glib::idle_add_local_once(move || {
                entry.grab_focus();
            });
        }

        let has_completed = !completed.is_empty();
        self.completed_separator.set_visible(has_completed);
        self.completed_header.set_visible(has_completed);
        self.completed_list.set_visible(has_completed);

        if has_completed {
            self.completed_header
                .set_text(&format!("Completed ({})", completed.len()));
            for item in completed {
                let row = self.build_completed_row(item);
                self.completed_list.append(&row);
            }
        }
    }

    fn build_pending_row(
        self: &Rc<Self>,
        item: ChecklistItem,
        can_move_up: bool,
        can_move_down: bool,
    ) -> (gtk4::ListBoxRow, gtk4::Entry) {
        let row_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .build();

        let check = gtk4::CheckButton::builder().active(false).build();
        let entry = gtk4::Entry::builder()
            .text(&item.text)
            .has_frame(false)
            .hexpand(true)
            .build();
        entry.add_css_class("checklist-entry");

        let up_btn = gtk4::Button::builder()
            .icon_name("go-up-symbolic")
            .has_frame(false)
            .sensitive(can_move_up)
            .tooltip_text("Move up (Alt+Up)")
            .build();
        up_btn.add_css_class("sticky-icon-btn");

        let down_btn = gtk4::Button::builder()
            .icon_name("go-down-symbolic")
            .has_frame(false)
            .sensitive(can_move_down)
            .tooltip_text("Move down (Alt+Down)")
            .build();
        down_btn.add_css_class("sticky-icon-btn");

        let del_btn = gtk4::Button::builder()
            .icon_name("window-close-symbolic")
            .has_frame(false)
            .tooltip_text("Delete item")
            .build();
        del_btn.add_css_class("sticky-icon-btn");

        // Inline text edits update the model without rebuilding the row or cloning items
        let items_ref = Rc::clone(&self.items);
        let on_change_ref = Rc::clone(&self.on_change);
        let item_id_edit = item.id.clone();
        entry.connect_changed(move |e| {
            let new_text = e.text().to_string();
            {
                let mut items = items_ref.borrow_mut();
                if let Some(found) = items.iter_mut().find(|i| i.id == item_id_edit) {
                    found.text = new_text;
                    found.updated_at = now_unix_secs();
                }
            }
            on_change_ref();
        });

        // Enter on an existing pending item adds a new checklist item right below it
        let view_weak = Rc::downgrade(self);
        let item_id_enter = item.id.clone();
        entry.connect_activate(move |_| {
            if let Some(v) = view_weak.upgrade() {
                v.insert_item_after(&item_id_enter);
            }
        });

        // Alt+Up / Alt+Down keyboard reordering while leaving Backspace normal
        let key_ctrl = gtk4::EventControllerKey::new();
        let view_weak = Rc::downgrade(self);
        let item_id_keys = item.id.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            if !mods.contains(gdk::ModifierType::ALT_MASK) {
                return glib::Propagation::Proceed;
            }
            match key {
                gdk::Key::Up => {
                    if let Some(v) = view_weak.upgrade() {
                        v.move_pending_item(&item_id_keys, -1);
                    }
                    glib::Propagation::Stop
                }
                gdk::Key::Down => {
                    if let Some(v) = view_weak.upgrade() {
                        v.move_pending_item(&item_id_keys, 1);
                    }
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        entry.add_controller(key_ctrl);

        let view_weak = Rc::downgrade(self);
        let item_id_check = item.id.clone();
        check.connect_toggled(move |cb| {
            if let Some(v) = view_weak.upgrade() {
                v.toggle_item(&item_id_check, cb.is_active());
            }
        });

        let view_weak = Rc::downgrade(self);
        let item_id_up = item.id.clone();
        up_btn.connect_clicked(move |_| {
            if let Some(v) = view_weak.upgrade() {
                v.move_pending_item(&item_id_up, -1);
            }
        });

        let view_weak = Rc::downgrade(self);
        let item_id_down = item.id.clone();
        down_btn.connect_clicked(move |_| {
            if let Some(v) = view_weak.upgrade() {
                v.move_pending_item(&item_id_down, 1);
            }
        });

        let view_weak = Rc::downgrade(self);
        let item_id_del = item.id;
        del_btn.connect_clicked(move |_| {
            if let Some(v) = view_weak.upgrade() {
                v.delete_item(&item_id_del);
            }
        });

        row_box.append(&check);
        row_box.append(&entry);
        row_box.append(&up_btn);
        row_box.append(&down_btn);
        row_box.append(&del_btn);

        let row = gtk4::ListBoxRow::builder()
            .child(&row_box)
            .activatable(false)
            .build();
        (row, entry)
    }

    fn build_completed_row(self: &Rc<Self>, item: ChecklistItem) -> gtk4::ListBoxRow {
        let row_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .build();

        let check = gtk4::CheckButton::builder().active(true).build();
        let attrs = pango::AttrList::new();
        attrs.insert(pango::AttrInt::new_strikethrough(true));
        let label = gtk4::Label::builder()
            .label(&item.text)
            .attributes(&attrs)
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .build();
        label.add_css_class("checklist-completed-label");

        let del_btn = gtk4::Button::builder()
            .icon_name("window-close-symbolic")
            .has_frame(false)
            .tooltip_text("Delete item")
            .build();
        del_btn.add_css_class("sticky-icon-btn");

        let view_weak = Rc::downgrade(self);
        let item_id_check = item.id.clone();
        check.connect_toggled(move |cb| {
            if let Some(v) = view_weak.upgrade() {
                v.toggle_item(&item_id_check, cb.is_active());
            }
        });

        let view_weak = Rc::downgrade(self);
        let item_id_del = item.id;
        del_btn.connect_clicked(move |_| {
            if let Some(v) = view_weak.upgrade() {
                v.delete_item(&item_id_del);
            }
        });

        row_box.append(&check);
        row_box.append(&label);
        row_box.append(&del_btn);

        gtk4::ListBoxRow::builder()
            .child(&row_box)
            .activatable(false)
            .build()
    }

    fn notify_change(&self) {
        (self.on_change)();
    }
}

/// Splits checklist items into `(pending, completed)` while preserving original `(position, created_at)` order in both groups.
pub fn partition_and_sort_items(
    items: &[ChecklistItem],
) -> (Vec<ChecklistItem>, Vec<ChecklistItem>) {
    let (mut pending, mut completed): (Vec<ChecklistItem>, Vec<ChecklistItem>) =
        items.iter().cloned().partition(|item| !item.is_checked);
    pending.sort_by_key(|i| (i.position, i.created_at));
    completed.sort_by_key(|i| (i.position, i.created_at));
    (pending, completed)
}

pub fn insert_blank_item_after(
    items: &mut Vec<ChecklistItem>,
    note_id: &str,
    after_id: &str,
) -> String {
    let after_pos = items
        .iter()
        .find(|i| i.id == after_id)
        .map(|i| i.position)
        .unwrap_or(0);
    let insert_pos = after_pos + 1;

    for item in items.iter_mut() {
        if item.position >= insert_pos {
            item.position += 1;
        }
    }

    let new_item = ChecklistItem::new(note_id, "", insert_pos);
    let new_id = new_item.id.clone();
    items.push(new_item);
    new_id
}

pub fn reorder_pending_item(items: &mut [ChecklistItem], item_id: &str, delta: isize) -> bool {
    let mut pending_indices: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.is_checked)
        .map(|(idx, _)| idx)
        .collect();

    pending_indices.sort_by_key(|&idx| (items[idx].position, items[idx].created_at));

    let Some(pos_in_pending) = pending_indices
        .iter()
        .position(|&idx| items[idx].id == item_id)
    else {
        return false;
    };

    let target = pos_in_pending as isize + delta;
    if target < 0 || (target as usize) >= pending_indices.len() {
        return false;
    }

    let a_idx = pending_indices[pos_in_pending];
    let b_idx = pending_indices[target as usize];
    let pos_a = items[a_idx].position;
    let pos_b = items[b_idx].position;

    if pos_a == pos_b {
        for (order, &idx) in pending_indices.iter().enumerate() {
            items[idx].position = order as i32;
        }
        let new_a = items[a_idx].position;
        items[a_idx].position = items[b_idx].position;
        items[b_idx].position = new_a;
    } else {
        items[a_idx].position = pos_b;
        items[b_idx].position = pos_a;
    }

    let now = now_unix_secs();
    items[a_idx].updated_at = now;
    items[b_idx].updated_at = now;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_order_within_pending_and_completed_and_restores_on_uncheck() {
        let note_id = "note-1";
        let mut items = vec![
            ChecklistItem::new(note_id, "First", 0),
            ChecklistItem::new(note_id, "Second", 1),
            ChecklistItem::new(note_id, "Third", 2),
        ];

        // Check First and Third
        items[0].is_checked = true;
        items[2].is_checked = true;
        let (pending, completed) = partition_and_sort_items(&items);
        assert_eq!(
            pending.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
            vec!["Second"]
        );
        assert_eq!(
            completed
                .iter()
                .map(|i| i.text.as_str())
                .collect::<Vec<_>>(),
            vec!["First", "Third"]
        );

        // Uncheck First -> returns before Second according to original position
        items[0].is_checked = false;
        let (pending2, completed2) = partition_and_sort_items(&items);
        assert_eq!(
            pending2.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
            vec!["First", "Second"]
        );
        assert_eq!(
            completed2
                .iter()
                .map(|i| i.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Third"]
        );
    }

    #[test]
    fn reorder_and_insert_after_maintain_sequence() {
        let note_id = "note-2";
        let mut items = vec![
            ChecklistItem::new(note_id, "A", 0),
            ChecklistItem::new(note_id, "B", 1),
        ];
        let b_id = items[1].id.clone();
        assert!(reorder_pending_item(&mut items, &b_id, -1));
        let (pending, _) = partition_and_sort_items(&items);
        assert_eq!(
            pending.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
            vec!["B", "A"]
        );

        let new_id = insert_blank_item_after(&mut items, note_id, &b_id);
        let (pending_after, _) = partition_and_sort_items(&items);
        assert_eq!(pending_after[0].id, b_id);
        assert_eq!(pending_after[1].id, new_id);
        assert_eq!(pending_after[2].text, "A");
    }
}
