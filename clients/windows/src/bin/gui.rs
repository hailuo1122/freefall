//! The Freefall GUI for Windows: the command box the Mac app opens, as a
//! native Win32 window. Typed tasks go through the same core runner, brain and
//! backends as the CLI; the terminal's yes/no becomes a message box, and the
//! brain's replies, task updates and errors appear in the log below the ask
//! field. The brain is started once and stays up for the whole window.
//!
//! Only strings from `!(loc)`-style pairs below are localized: the window
//! follows the Windows display language, as the MSI does.

#[cfg(not(windows))]
fn main() {
    eprintln!("The Freefall GUI runs on Windows only.");
}

#[cfg(windows)]
#[allow(unsafe_op_in_unsafe_fn)] // a Win32 window is one unsafe call after another
mod gui {
    use std::sync::Arc;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Globalization::GetUserDefaultUILanguage;
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, DEFAULT_GUI_FONT, GetStockObject, HBRUSH, UpdateWindow};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::{EM_REPLACESEL, EM_SETSEL};
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{
        CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST, CS_HREDRAW, CS_VREDRAW, CreateWindowExW,
        DefWindowProcW, DispatchMessageW, ES_AUTOHSCROLL, ES_MULTILINE, ES_READONLY, GetClientRect, GetDlgItem,
        GetMessageW, GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW, IDC_ARROW, IDYES, LoadCursorW,
        MB_ICONQUESTION, MB_OK, MB_YESNO, MSG, MessageBoxW, MoveWindow, PM_REMOVE, PeekMessageW, PostQuitMessage,
        RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SendMessageW, SetWindowTextW, ShowWindow, TranslateMessage,
        WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_SETFONT, WM_SIZE, WNDCLASSW, WS_BORDER, WS_CHILD,
        WS_EX_CLIENTEDGE, WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
    };
    use windows::core::{PCWSTR, w};

    // Control ids. Kept in one place: WM_COMMAND matches on these.
    const ID_STATUS: i32 = 10;
    const ID_MODE: i32 = 11;
    const ID_INPUT: i32 = 12;
    const ID_RUN: i32 = 13;
    const ID_STOP: i32 = 14;
    const ID_LOG: i32 = 15;

    /// "Simplified Chinese UI?" follows the same setting the MSI's embedded
    /// language transform follows: the Windows display language.
    fn zh() -> bool {
        // 0x04 is the primary language id for Chinese (2052 = zh-CN,
        // 1028 = zh-TW). Others get English, as in the installer.
        unsafe { GetUserDefaultUILanguage() & 0x3ff == 0x04 }
    }

    struct Text {
        title: &'static str,
        ready: &'static str,
        starting: &'static str,
        running: &'static str,
        stop_label: &'static str,
        mode_label: &'static str,
        mode_dry: &'static str,
        mode_guide: &'static str,
        ask: &'static str,
        run: &'static str,
        stop: &'static str,
        hint: &'static str,
        empty: &'static str,
        consent_title: &'static str,
        confirm_title: &'static str,
        error_title: &'static str,
        done: &'static str,
        failed: &'static str,
    }

    fn text() -> Text {
        if zh() {
            Text {
                title: "Freefall — 命令行窗口",
                ready: "就绪 · Windows 预览版",
                starting: "正在启动本地大脑…",
                running: "正在执行任务…（按 Esc 两次可停止）",
                stop_label: "已停止",
                mode_label: "模式",
                mode_dry: "试运行（仅计划，不点击或输入）",
                mode_guide: "导览（讲解、指向、标注，不操作）",
                ask: "你希望 Freefall 做什么？",
                run: "发送任务",
                stop: "停止",
                hint: "Esc 两次停止一切 · 未经你同意不会发送屏幕内容",
                empty: "请先输入任务。",
                consent_title: "Freefall — 分享前请确认",
                confirm_title: "Freefall — 请确认",
                error_title: "Freefall 出错了",
                done: "任务结束。",
                failed: "任务失败",
            }
        } else {
            Text {
                title: "Freefall — Command box",
                ready: "Ready · Windows preview",
                starting: "Starting the local brain…",
                running: "Working… (press Esc twice to stop)",
                stop_label: "Stopped",
                mode_label: "Mode",
                mode_dry: "Dry run (plan only, no clicks or typing)",
                mode_guide: "Guide (explain, point, draw; never acts)",
                ask: "What should Freefall do?",
                run: "Run task",
                stop: "Stop",
                hint: "Esc twice stops everything · nothing is sent before you agree",
                empty: "Type a task first.",
                consent_title: "Freefall — agree before sharing",
                confirm_title: "Freefall — please confirm",
                error_title: "Freefall error",
                done: "Task finished.",
                failed: "Task failed",
            }
        }
    }

    struct AppState {
        brain: Option<freefall_windows::brain::Ensured>,
        stop: Arc<AtomicBool>,
        running: bool,
    }

    static STATE: OnceLock<std::sync::Mutex<AppState>> = OnceLock::new();

    fn state() -> &'static std::sync::Mutex<AppState> {
        STATE.get_or_init(|| {
            std::sync::Mutex::new(AppState {
                brain: None,
                stop: Arc::new(AtomicBool::new(false)),
                running: false,
            })
        })
    }

    // --- small Win32 helpers -------------------------------------------------

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn set_text(hwnd: HWND, s: &str) {
        let w = wide(s);
        let _ = SetWindowTextW(hwnd, PCWSTR::from_raw(w.as_ptr()));
    }

    unsafe fn get_text(hwnd: HWND) -> String {
        let n = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..got.min(n)])
    }

    #[allow(clippy::too_many_arguments)] // mirrors CreateWindowExW
    unsafe fn child(
        parent: HWND,
        class: windows::core::PCWSTR,
        label: &str,
        id: i32,
        style: WINDOW_STYLE,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> HWND {
        let h = CreateWindowExW(
            Default::default(),
            class,
            PCWSTR::from_raw(wide(label).as_ptr()),
            style,
            x,
            y,
            w,
            h,
            Some(parent),
            None,
            GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0)),
            None,
        )
        .expect("create the Freefall window control");
        let font = GetStockObject(DEFAULT_GUI_FONT);
        let _ = SendMessageW(h, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            h,
            windows::Win32::UI::WindowsAndMessaging::GWLP_ID,
            id as isize,
        );
        h
    }

    unsafe fn place(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
        let _ = MoveWindow(hwnd, x, y, w.max(1), h.max(1), true);
    }

    unsafe fn layout(window: HWND) {
        let mut r = RECT::default();
        let _ = GetClientRect(window, &mut r);
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        let m = 16;
        place(
            GetDlgItem(Some(window), ID_STATUS).unwrap_or_default(),
            w - 330,
            m,
            314,
            22,
        );
        place(GetDlgItem(Some(window), 1).unwrap_or_default(), m, m, 200, 22);
        place(GetDlgItem(Some(window), 2).unwrap_or_default(), m, 44, 56, 20);
        place(
            GetDlgItem(Some(window), ID_MODE).unwrap_or_default(),
            m + 60,
            40,
            w - 2 * m - 60,
            26,
        );
        place(GetDlgItem(Some(window), 3).unwrap_or_default(), m, 76, w - 2 * m, 20);
        place(
            GetDlgItem(Some(window), ID_INPUT).unwrap_or_default(),
            m,
            98,
            w - 2 * m,
            28,
        );
        let (rw, sw) = (96, 80);
        place(
            GetDlgItem(Some(window), ID_RUN).unwrap_or_default(),
            w - m - sw,
            132,
            sw,
            28,
        );
        place(
            GetDlgItem(Some(window), ID_STOP).unwrap_or_default(),
            w - m - sw - rw - 8,
            132,
            rw,
            28,
        );
        place(
            GetDlgItem(Some(window), ID_LOG).unwrap_or_default(),
            m,
            170,
            w - 2 * m,
            h - 210,
        );
        place(
            GetDlgItem(Some(window), 4).unwrap_or_default(),
            m,
            h - 30,
            w - 2 * m,
            20,
        );
    }

    unsafe fn append_log(hwnd: HWND, line: &str) {
        let log = match GetDlgItem(Some(hwnd), ID_LOG) {
            Ok(h) => h,
            Err(_) => return,
        };
        let end = WPARAM(usize::MAX);
        let _ = SendMessageW(log, EM_SETSEL, Some(end), Some(LPARAM(-1)));
        let w = wide(&format!("{line}\r\n"));
        let _ = SendMessageW(log, EM_REPLACESEL, Some(WPARAM(0)), Some(LPARAM(w.as_ptr() as isize)));
        pump(); // keep the window alive while a task is running
    }

    unsafe fn pump() {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe fn ask_box(hwnd: HWND, question: &str, caption: &str) -> bool {
        let q = wide(question);
        let c = wide(caption);
        MessageBoxW(
            Some(hwnd),
            PCWSTR::from_raw(q.as_ptr()),
            PCWSTR::from_raw(c.as_ptr()),
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
    }

    unsafe fn message_box(hwnd: HWND, message: &str, caption: &str) {
        let m = wide(message);
        let c = wide(caption);
        let _ = MessageBoxW(
            Some(hwnd),
            PCWSTR::from_raw(m.as_ptr()),
            PCWSTR::from_raw(c.as_ptr()),
            MB_OK | MB_ICONQUESTION,
        );
    }

    // --- the task ------------------------------------------------------------

    unsafe fn run_task(hwnd: HWND, task: String) {
        let t = text();
        if task.trim().is_empty() {
            message_box(hwnd, t.empty, t.error_title);
            return;
        }
        {
            let mut s = state().lock().unwrap();
            if s.running {
                return;
            }
            s.running = true;
            s.stop.store(false, Ordering::SeqCst);
        }
        append_log(hwnd, &format!("> {task}"));

        // One brain for the whole window, as in the Mac app.
        let needed = {
            let s = state().lock().unwrap();
            s.brain.is_none()
        };
        if needed {
            set_text(GetDlgItem(Some(hwnd), ID_STATUS).unwrap_or_default(), t.starting);
            append_log(hwnd, t.starting);
            match freefall_windows::brain::ensure(
                freefall_client_core::protocol::DEFAULT_BRAIN_URL,
                &std::env::current_exe().unwrap_or_default(),
                freefall_windows::brain::START_WAIT,
            ) {
                Ok(b) => {
                    let url = b.url.clone();
                    state().lock().unwrap().brain = Some(b);
                    append_log(hwnd, &format!("brain: {url}"));
                }
                Err(e) => {
                    append_log(hwnd, &format!("{}: {e}", t.failed));
                    state().lock().unwrap().running = false;
                    set_text(GetDlgItem(Some(hwnd), ID_STATUS).unwrap_or_default(), t.failed);
                    return;
                }
            }
        }

        let (brain, token, stop) = {
            let s = state().lock().unwrap();
            let b = s.brain.as_ref().unwrap();
            (b.url.clone(), b.owner_token.clone(), s.stop.clone())
        };
        let mode_index = unsafe {
            SendMessageW(
                GetDlgItem(Some(hwnd), ID_MODE).unwrap_or_default(),
                CB_GETCURSEL,
                None,
                None,
            )
        }
        .0 as i32;
        let mode = match mode_index {
            1 => freefall_client_core::protocol::Mode::Guide,
            _ => freefall_client_core::protocol::Mode::DryRun,
        };
        set_text(GetDlgItem(Some(hwnd), ID_STATUS).unwrap_or_default(), t.running);

        // The output callback logs each line and pumps messages, so Stop and
        // the window keep responding while the runner waits for the brain.
        let log_hwnd = hwnd;
        let output = Box::new(move |line: String| append_log(log_hwnd, &line)) as Box<dyn FnMut(String)>;
        let box_hwnd = hwnd;
        let consent_title = t.consent_title;
        let confirm_title = t.confirm_title;
        let ask = Box::new(move |question: &str| {
            let yes = ask_box(box_hwnd, question, consent_title);
            Some(if yes { String::new() } else { "n".into() })
        });
        let confirm_hwnd = hwnd;
        let confirm = Box::new(move |summary: &str| {
            let question = if zh() {
                format!("即将执行：{summary}\n\n允许继续吗？")
            } else {
                format!("About to: {summary}\n\nAllow it?")
            };
            ask_box(confirm_hwnd, &question, confirm_title)
        });

        let result = freefall_windows::run_gui_task(freefall_windows::GuiTask {
            brain,
            owner_token: token,
            text: task.clone(),
            mode,
            private: None,
            seconds: 30,
            stop,
            output,
            ask,
            confirm,
        });
        match result {
            Ok(()) => append_log(hwnd, t.done),
            Err(e) => append_log(hwnd, &format!("{}: {e}", t.failed)),
        }
        state().lock().unwrap().running = false;
        set_text(GetDlgItem(Some(hwnd), ID_STATUS).unwrap_or_default(), t.ready);
        let _ = SetFocus(Some(GetDlgItem(Some(hwnd), ID_INPUT).unwrap_or_default()));
    }

    // --- window --------------------------------------------------------------

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let t = text();
        match msg {
            WM_CREATE => {
                let visible = WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0);
                let bordered = WINDOW_STYLE(visible.0 | WS_BORDER.0 | WS_TABSTOP.0);
                let _ = child(hwnd, w!("STATIC"), t.title, 1, visible, 16, 16, 200, 22);
                let _ = child(hwnd, w!("STATIC"), t.ready, ID_STATUS, visible, 400, 16, 300, 22);
                let _ = child(hwnd, w!("STATIC"), t.mode_label, 2, visible, 16, 46, 56, 20);
                let mode = child(
                    hwnd,
                    w!("COMBOBOX"),
                    "",
                    ID_MODE,
                    WINDOW_STYLE(bordered.0 | (CBS_DROPDOWNLIST as u32) | WS_VSCROLL.0),
                    76,
                    42,
                    400,
                    26,
                );
                let _ = SendMessageW(
                    mode,
                    CB_ADDSTRING,
                    Some(WPARAM(0)),
                    Some(LPARAM(wide(t.mode_dry).as_ptr() as isize)),
                );
                let _ = SendMessageW(
                    mode,
                    CB_ADDSTRING,
                    Some(WPARAM(0)),
                    Some(LPARAM(wide(t.mode_guide).as_ptr() as isize)),
                );
                let _ = SendMessageW(mode, CB_SETCURSEL, Some(WPARAM(0)), None);
                let _ = child(hwnd, w!("STATIC"), t.ask, 3, visible, 16, 78, 500, 20);
                let _ = child(
                    hwnd,
                    w!("EDIT"),
                    "",
                    ID_INPUT,
                    WINDOW_STYLE(bordered.0 | (ES_AUTOHSCROLL as u32)),
                    16,
                    100,
                    400,
                    28,
                );
                let _ = child(hwnd, w!("BUTTON"), t.run, ID_RUN, bordered, 600, 134, 80, 28);
                let _ = child(hwnd, w!("BUTTON"), t.stop, ID_STOP, bordered, 504, 134, 88, 28);
                let _ = child(
                    hwnd,
                    w!("EDIT"),
                    "",
                    ID_LOG,
                    WINDOW_STYLE(visible.0 | WS_BORDER.0 | WS_VSCROLL.0 | (ES_MULTILINE as u32) | (ES_READONLY as u32)),
                    16,
                    172,
                    664,
                    280,
                );
                let _ = child(hwnd, w!("STATIC"), t.hint, 4, visible, 16, 466, 664, 20);
                layout(hwnd);
                let _ = SetFocus(Some(GetDlgItem(Some(hwnd), ID_INPUT).unwrap_or_default()));
                LRESULT(0)
            }
            WM_SIZE => {
                layout(hwnd);
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xffff) as i32;
                match id {
                    ID_RUN => {
                        let task = get_text(GetDlgItem(Some(hwnd), ID_INPUT).unwrap_or_default());
                        run_task(hwnd, task);
                    }
                    ID_STOP => {
                        let s = state().lock().unwrap();
                        if s.running {
                            s.stop.store(true, Ordering::SeqCst);
                            set_text(GetDlgItem(Some(hwnd), ID_STATUS).unwrap_or_default(), t.stop_label);
                        }
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                // Dropping Ensured stops the brain this window started.
                state().lock().unwrap().brain = None;
                windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd).ok();
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub(super) fn run() {
        unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let instance = HINSTANCE(module.0);
            let class = RegisterClassW(&WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: Default::default(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH((COLOR_WINDOW.0 as usize + 1) as *mut core::ffi::c_void),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: w!("FreefallGuiWindow"),
            });
            if class == 0 {
                eprintln!("cannot register the Freefall window class");
                return;
            }
            let t = text();
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let window = match CreateWindowExW(
                WS_EX_CLIENTEDGE,
                w!("FreefallGuiWindow"),
                PCWSTR::from_raw(wide(t.title).as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                (sw - 720) / 2,
                (sh - 540) / 2,
                720,
                540,
                None,
                None,
                Some(instance),
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("cannot create the Freefall window: {e}");
                    return;
                }
            };
            let _ = ShowWindow(window, SW_SHOW);
            let _ = UpdateWindow(window);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(windows)]
fn main() {
    gui::run();
}
