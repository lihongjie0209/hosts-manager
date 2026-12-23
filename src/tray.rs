//! Win32 tray. The hidden top-level window, menus and icons all belong to one
//! thread. No GPUI code runs from a window procedure or a nested menu loop.
use anyhow::{Context, Result, ensure};
use std::{
    cell::{Cell, OnceCell},
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

#[derive(Clone, Copy, Debug)]
pub enum Event {
    Show,
    Toggle,
    Quit,
}

pub struct Tray {
    hwnd: isize,
    events: Receiver<Event>,
    worker: Option<JoinHandle<()>>,
    notifications: mpsc::SyncSender<Balloon>,
}

const NOTIFY: u32 = WM_APP + 1;
const STATUS: u32 = WM_APP + 2;
const STOP: u32 = WM_APP + 3;
const BALLOON: u32 = WM_APP + 4;
const RETRY: usize = 1;

struct Balloon {
    title: [u16; 64],
    body: [u16; 256],
}

// Reserve the final NUL and never split a UTF-16 surrogate pair.
fn wide<const N: usize>(text: &str) -> [u16; N] {
    let mut out = [0; N];
    let mut used = 0;
    for ch in text.chars() {
        if ch == '\0' || used + ch.len_utf16() >= N {
            break;
        }
        used += ch.encode_utf16(&mut out[used..]).len();
    }
    out
}

impl Tray {
    pub fn start() -> Result<Self> {
        let (sender, events) = mpsc::channel();
        let (ready, startup) = mpsc::channel();
        let (notifications, balloons) = mpsc::sync_channel(8);
        let worker = thread::Builder::new()
            .name("hosts-tray".into())
            .spawn(move || {
                if let Err(e) = run(sender, balloons, &ready) {
                    let _ = ready.send(Err(e));
                }
            })?;
        let hwnd = startup.recv().context("托盘线程提前退出")??;
        Ok(Self {
            hwnd,
            events,
            worker: Some(worker),
            notifications,
        })
    }

    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    pub fn notify(&self, title: &str, body: &str) {
        // Keep ownership in a bounded channel. Even a forged window message
        // can only wake the receiver, never supply an address to dereference.
        let balloon = Balloon {
            title: wide(title),
            body: wide(body),
        };
        if self.notifications.try_send(balloon).is_ok() {
            unsafe {
                PostMessageW(self.hwnd as HWND, BALLOON, 0, 0);
            }
        }
    }

    pub fn update(&self, managed: bool, enabled: bool) {
        // Only scalar values cross the thread boundary.
        unsafe {
            PostMessageW(
                self.hwnd as HWND,
                STATUS,
                managed as usize,
                enabled as isize,
            );
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            if !worker.is_finished() {
                unsafe {
                    PostMessageW(self.hwnd as HWND, STOP, 0, 0);
                }
            }
            let _ = worker.join();
        }
    }
}

struct State {
    events: Sender<Event>,
    balloons: Receiver<Balloon>,
    taskbar_created: u32,
    status: Cell<(bool, bool)>,
    icons: [HICON; 2],
    stopping: Cell<bool>,
}

// TrackPopupMenu pumps messages recursively, so use Cell rather than holding
// an exclusive reference to window state across a Win32 call.
thread_local! { static STATE: OnceCell<State> = const { OnceCell::new() }; }

impl State {
    fn notify(&self, hwnd: HWND, action: u32) -> bool {
        let (managed, enabled) = self.status.get();
        let text = match (managed, enabled) {
            (false, _) => "Hosts Manager · 尚未接管",
            (_, false) => "Hosts Manager · 已暂停",
            (_, true) => "Hosts Manager · 已开启",
        };
        let icon = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_TIP | NIF_ICON,
            uCallbackMessage: NOTIFY,
            hIcon: self.icons[enabled as usize],
            szTip: wide(text),
            ..Default::default()
        };
        unsafe { Shell_NotifyIconW(action, &icon) != 0 }
    }

    fn show_balloon(&self, hwnd: HWND) {
        if let Ok(balloon) = self.balloons.try_recv() {
            let data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_INFO,
                szInfoTitle: balloon.title,
                szInfo: balloon.body,
                dwInfoFlags: NIIF_INFO | NIIF_RESPECT_QUIET_TIME,
                ..Default::default()
            };
            unsafe {
                Shell_NotifyIconW(NIM_MODIFY, &data);
            }
        }
    }

    fn refresh(&self, hwnd: HWND) {
        // Explorer may broadcast TaskbarCreated before accepting new icons.
        if self.notify(hwnd, NIM_MODIFY) || self.notify(hwnd, NIM_ADD) {
            unsafe {
                KillTimer(hwnd, RETRY);
            }
        } else {
            unsafe {
                SetTimer(hwnd, RETRY, 1500, None);
            }
        }
    }

    fn menu(&self, hwnd: HWND) {
        let (managed, enabled) = self.status.get();
        let mut pt = POINT::default();
        unsafe {
            if GetCursorPos(&mut pt) == 0 {
                return;
            }
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            AppendMenuW(menu, MF_STRING, 1, w!("打开 Hosts Manager"));
            AppendMenuW(
                menu,
                if managed { MF_STRING } else { MF_GRAYED },
                2,
                if enabled {
                    w!("关闭全局解析")
                } else {
                    w!("开启全局解析")
                },
            );
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, 3, w!("完全退出"));
            SetForegroundWindow(hwnd);
            let action = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                null(),
            );
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            let event = match action {
                1 => Event::Show,
                2 if managed => Event::Toggle,
                3 => Event::Quit,
                _ => return,
            };
            let _ = self.events.send(event);
        }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    STATE.with(|cell| {
        if let Some(state) = cell.get() {
            match message {
                NOTIFY if wp == 1 => match lp as u32 {
                    WM_LBUTTONUP | NIN_BALLOONUSERCLICK => {
                        let _ = state.events.send(Event::Show);
                    }
                    WM_RBUTTONUP => state.menu(hwnd),
                    _ => {}
                },
                BALLOON => state.show_balloon(hwnd),
                STATUS => {
                    let next = (wp != 0, lp != 0);
                    if state.status.replace(next) != next {
                        state.refresh(hwnd);
                    }
                }
                WM_TIMER if wp == RETRY => state.refresh(hwnd),
                id if id == state.taskbar_created => state.refresh(hwnd),
                STOP => {
                    state.stopping.set(true);
                    unsafe {
                        EndMenu();
                    }
                }
                WM_CLOSE => {
                    let _ = state.events.send(Event::Quit);
                }
                _ => return unsafe { DefWindowProcW(hwnd, message, wp, lp) },
            }
            return 0;
        }
        unsafe { DefWindowProcW(hwnd, message, wp, lp) }
    })
}

// A 32px rounded tile with a white H. Win32 expects a bottom-up BGRA image
// and a monochrome AND mask with a set bit for each transparent pixel.
fn icon(active: bool) -> HICON {
    let mut mask = [0u8; 128];
    let mut pixels = [0u8; 4096];
    for y in 0..32usize {
        for x in 0..32usize {
            let (a, b) = (x.min(31 - x), y.min(31 - y));
            let i = y * 32 + x;
            if 7usize.saturating_sub(a).pow(2) + 7usize.saturating_sub(b).pow(2) > 49 {
                mask[i / 8] |= 128 >> (i % 8);
                continue;
            }
            let color = if ((7..12).contains(&a) && b >= 6) || (a >= 7 && b >= 14) {
                [255; 4]
            } else if active {
                [216, 78, 29, 255]
            } else {
                [139, 116, 100, 255]
            };
            pixels[i * 4..i * 4 + 4].copy_from_slice(&color);
        }
    }
    unsafe {
        CreateIcon(
            GetModuleHandleW(null()),
            32,
            32,
            1,
            32,
            mask.as_ptr(),
            pixels.as_ptr(),
        )
    }
}

fn run(
    events: Sender<Event>,
    balloons: Receiver<Balloon>,
    ready: &Sender<Result<isize>>,
) -> Result<()> {
    let instance = unsafe { GetModuleHandleW(null()) };
    let class = WNDCLASSW {
        hInstance: instance,
        lpszClassName: w!("HostsManager.Tray"),
        lpfnWndProc: Some(procedure),
        ..Default::default()
    };
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    ensure!(
        taskbar_created != 0 && unsafe { RegisterClassW(&class) } != 0,
        "无法注册托盘窗口"
    );
    // A message-only window would miss the Explorer restart broadcast.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.lpszClassName,
            w!("Hosts Manager"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    };
    let icons = [icon(false), icon(true)];
    let result = STATE.with(|cell| -> Result<()> {
        ensure!(
            !hwnd.is_null() && icons.iter().all(|i| !i.is_null()),
            "无法创建托盘图标"
        );
        let state = cell.get_or_init(|| State {
            events,
            balloons,
            taskbar_created,
            status: Cell::new((false, false)),
            icons,
            stopping: Cell::new(false),
        });
        ensure!(state.notify(hwnd, NIM_ADD), "系统托盘不可用");
        if ready.send(Ok(hwnd as isize)).is_ok() {
            let mut message = MSG::default();
            while !state.stopping.get()
                && unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } > 0
            {
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
        state.notify(hwnd, NIM_DELETE);
        Ok(())
    });
    unsafe {
        if !hwnd.is_null() {
            DestroyWindow(hwnd);
        }
        for handle in icons {
            if !handle.is_null() {
                DestroyIcon(handle);
            }
        }
        UnregisterClassW(class.lpszClassName, instance);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_on_complete_characters() {
        assert_eq!(wide::<4>("中🚀多"), [0x4e2d, 0xd83d, 0xde80, 0]);
        assert_eq!(wide::<3>("中🚀"), [0x4e2d, 0, 0]);
        assert_eq!(wide::<3>("a\0b"), [97, 0, 0]);
    }
}
