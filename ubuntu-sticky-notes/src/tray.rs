use async_channel::Sender;
use ksni::menu::StandardItem;
use ksni::{Icon, MenuItem, Tray, TrayService};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    NewTextNote,
    NewListNote,
    NewChecklistNote,
    NewCalendarNote,
    ShowAllNotes,
    HideAllNotes,
    OpenManager,
    OpenSettings,
    Quit,
}

struct SticklyTray {
    tx: Sender<TrayAction>,
}

impl Tray for SticklyTray {
    fn id(&self) -> String {
        "io.github.stickly".to_string()
    }

    fn title(&self) -> String {
        "Stickly".to_string()
    }

    fn icon_name(&self) -> String {
        "io.github.stickly".to_string()
    }

    /// Fallback 24x24 ARGB32 icon pixmap so the tray icon renders even when
    /// running uninstalled or as an AppImage without hicolor icon cache.
    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![build_sticky_pixmap()]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.try_send(TrayAction::ShowAllNotes);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "New Text Note".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(TrayAction::NewTextNote);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "New List Note".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(TrayAction::NewListNote);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "New Checklist Note".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(TrayAction::NewChecklistNote);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "New Calendar Note".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(TrayAction::NewCalendarNote);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Show All Notes".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(TrayAction::ShowAllNotes);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Hide All Notes".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(TrayAction::HideAllNotes);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Open Notes Manager".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(TrayAction::OpenManager);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Settings...".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(TrayAction::OpenSettings);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Quit Stickly".into(),
                activate: Box::new(|this: &mut Self| {
                    let _ = this.tx.try_send(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub struct TrayController {
    handle: ksni::Handle<SticklyTray>,
}

impl TrayController {
    pub fn spawn() -> (Self, async_channel::Receiver<TrayAction>) {
        let (tx, rx) = async_channel::unbounded();
        let service = TrayService::new(SticklyTray { tx });
        let handle = service.handle();
        service.spawn();
        (Self { handle }, rx)
    }

    pub fn shutdown(&self) {
        self.handle.shutdown();
    }
}

fn build_sticky_pixmap() -> Icon {
    const SIZE: usize = 24;
    let mut data = Vec::with_capacity(SIZE * SIZE * 4);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let in_box = (3..21).contains(&x) && (3..21).contains(&y);
            let is_border = in_box && (x == 3 || x == 20 || y == 3 || y == 20);
            let is_fold = x >= 16 && y >= 16 && (x + y) >= 35;
            let is_line = (6..17).contains(&x) && (y == 8 || y == 12 || (y == 16 && x < 13));

            let [a, r, g, b]: [u8; 4] = if !in_box {
                [0x00, 0x00, 0x00, 0x00]
            } else if is_fold {
                [0xFF, 0xE6, 0xCE, 0x64]
            } else if is_border {
                [0xFF, 0xC9, 0xB0, 0x45]
            } else if is_line {
                [0xFF, 0x4A, 0x44, 0x2B]
            } else {
                [0xFF, 0xFE, 0xF3, 0xB8]
            };
            data.extend_from_slice(&[a, r, g, b]);
        }
    }
    Icon {
        width: SIZE as i32,
        height: SIZE as i32,
        data,
    }
}
