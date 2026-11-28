#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("zen3-ada-compiler GUI is Windows-only.");
}

#[cfg(windows)]
fn main() {
    win_ui::run();
}

#[cfg(windows)]
mod win_ui {
    use std::ffi::OsStr;
    use std::io::{BufRead, BufReader};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Mutex, OnceLock};

    use victory_compiler::TargetProfile;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{DEFAULT_GUI_FONT, GetStockObject};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW,
        GetWindowTextLengthW, GetWindowTextW, HMENU, MSG, PostMessageW, PostQuitMessage,
        RegisterClassW, SW_SHOW, SendMessageW, ShowWindow, TranslateMessage, WM_APP, WM_COMMAND,
        WM_CREATE, WM_DESTROY, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CHILD, WS_EX_CLIENTEDGE,
        WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
    };

    const ID_EDIT_GAME_DIR: i32 = 101;
    const ID_EDIT_SL_DIR: i32 = 102;
    const ID_CHK_DLSS: i32 = 103;
    const ID_CHK_FRAMEGEN: i32 = 104;
    const ID_CHK_SERIES_S: i32 = 105;
    const ID_BTN_COMPILE: i32 = 201;
    const ID_BTN_LAUNCH: i32 = 202;
    const ID_EDIT_LOG: i32 = 301;

    const WM_APP_LOG: u32 = WM_APP + 1;
    const WM_APP_DONE: u32 = WM_APP + 2;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // Explicit Win32 control constants with exact types for windows-sys 0.61.
    const BS_PUSHBUTTON: u32 = 0x0000_0000;
    const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
    const BM_GETCHECK: u32 = 0x00F0;
    const BM_SETCHECK: u32 = 0x00F1;
    const BST_UNCHECKED: usize = 0;
    const BST_CHECKED: usize = 1;
    const EM_SETSEL: u32 = 0x00B1;
    const EM_REPLACESEL: u32 = 0x00C2;
    const ES_MULTILINE: u32 = 0x0004;
    const ES_AUTOVSCROLL: u32 = 0x0040;
    const ES_AUTOHSCROLL: u32 = 0x0080;
    const ES_READONLY: u32 = 0x0800;

    struct UiState {
        hwnd: HWND,
        edit_game: HWND,
        edit_sl: HWND,
        chk_dlss: HWND,
        chk_fg: HWND,
        chk_series_s: HWND,
        btn_compile: HWND,
        btn_launch: HWND,
        edit_log: HWND,
        tx: Sender<String>,
        rx: Receiver<String>,
        busy: bool,
    }

    // SAFETY: only accessed on the single Win32 UI thread inside `wnd_proc`.
    unsafe impl Send for UiState {}
    static UI: OnceLock<Mutex<Option<UiState>>> = OnceLock::new();

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn get_text(hwnd: HWND) -> String {
        // SAFETY: valid window handle from this thread.
        unsafe {
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; (len + 1) as usize];
            let read = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            String::from_utf16_lossy(&buf[..read as usize]).trim().to_owned()
        }
    }

    fn is_checked(hwnd: HWND) -> bool {
        // SAFETY: valid checkbox handle.
        unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) == BST_CHECKED as isize }
    }

    fn append_log(edit: HWND, line: &str) {
        let mut msg = line.replace('\n', "\r\n");
        if !msg.ends_with("\r\n") {
            msg.push_str("\r\n");
        }
        let w = wide(&msg);
        // SAFETY: valid edit control handle.
        unsafe {
            let len = GetWindowTextLengthW(edit) as usize;
            SendMessageW(edit, EM_SETSEL, len, len as isize);
            SendMessageW(edit, EM_REPLACESEL, 0, w.as_ptr() as isize);
        }
    }

    fn find_victory_exe() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        let sibling = dir.join("victory.exe");
        if sibling.exists() {
            return Some(sibling);
        }
        let release = PathBuf::from(r"target\release\victory.exe");
        if release.exists() {
            return Some(release);
        }
        None
    }

    fn find_game_exe(game_dir: &Path) -> Option<PathBuf> {
        let entries = std::fs::read_dir(game_dir).ok()?;
        let mut exes: Vec<(u64, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                let p = e.path();
                if !p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe")) {
                    return None;
                }
                let name = p.file_name()?.to_str()?.to_ascii_lowercase();
                if matches!(
                    name.as_str(),
                    "foxhound.exe" | "victory.exe" | "zen3-ada-compiler.exe"
                ) || name.starts_with("unins")
                {
                    return None;
                }
                let len = e.metadata().map_or(0, |m| m.len());
                Some((len, p))
            })
            .collect();
        // Prefer the actual title binary (e.g. game_scarlett_master.exe, ~114 MB) over small helpers.
        exes.sort_by(|a, b| b.0.cmp(&a.0));
        exes.into_iter().next().map(|(_, p)| p)
    }

    fn spawn_worker(hwnd: HWND, tx: Sender<String>, mut cmd: Command, header: String) {
        let hwnd_raw = hwnd as usize;
        std::thread::spawn(move || {
            let _ = tx.send(header);
            // SAFETY: valid HWND posted cross-thread.
            unsafe { PostMessageW(hwnd_raw as HWND, WM_APP_LOG, 0, 0) };

            match cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
                Ok(mut child) => {
                    if let Some(stdout) = child.stdout.take() {
                        let tx_out = tx.clone();
                        std::thread::spawn(move || {
                            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                                let _ = tx_out.send(line);
                                unsafe { PostMessageW(hwnd_raw as HWND, WM_APP_LOG, 0, 0) };
                            }
                        });
                    }
                    if let Some(stderr) = child.stderr.take() {
                        let tx_err = tx.clone();
                        std::thread::spawn(move || {
                            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                                let _ = tx_err.send(format!("[stderr] {line}"));
                                unsafe { PostMessageW(hwnd_raw as HWND, WM_APP_LOG, 0, 0) };
                            }
                        });
                    }
                    let status = child.wait();
                    let _ = tx.send(format!("[done] exit: {status:?}"));
                }
                Err(e) => {
                    let _ = tx.send(format!("[error] failed to start process: {e}"));
                }
            }
            unsafe {
                PostMessageW(hwnd_raw as HWND, WM_APP_LOG, 0, 0);
                PostMessageW(hwnd_raw as HWND, WM_APP_DONE, 0, 0);
            }
        });
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_CREATE => {
                let profile = TargetProfile::zen3_ada_8gb();
                // SAFETY: Win32 child control creation.
                unsafe {
                    let hinst = GetModuleHandleW(std::ptr::null());
                    let font = GetStockObject(DEFAULT_GUI_FONT) as WPARAM;
                    let make = |class: &str,
                                text: &str,
                                style: u32,
                                ex_style: u32,
                                x: i32,
                                y: i32,
                                w: i32,
                                h: i32,
                                id: i32|
                     -> HWND {
                        let c = wide(class);
                        let t = wide(text);
                        let ctrl = CreateWindowExW(
                            ex_style,
                            c.as_ptr(),
                            t.as_ptr(),
                            WS_CHILD | WS_VISIBLE | style,
                            x,
                            y,
                            w,
                            h,
                            hwnd,
                            id as isize as HMENU,
                            hinst,
                            std::ptr::null(),
                        );
                        SendMessageW(ctrl, WM_SETFONT, font, 1);
                        ctrl
                    };

                    let title = format!(
                        "Target: {} | {} (Wave{}, {} GB VRAM) | {} GB RAM",
                        profile.cpu.name,
                        profile.gpu.name,
                        profile.gpu.wave_size,
                        profile.gpu.vram_gb,
                        profile.cpu.host_ram_gb
                    );
                    make("STATIC", &title, 0, 0, 16, 12, 740, 20, 0);
                    make("STATIC", "Game dir:", 0, 0, 16, 44, 90, 20, 0);
                    let edit_game = make(
                        "EDIT",
                        r"M:\GTA.6.Recomp-InsaneRamZes\Game",
                        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL,
                        WS_EX_CLIENTEDGE,
                        110,
                        40,
                        650,
                        24,
                        ID_EDIT_GAME_DIR,
                    );
                    make("STATIC", "Streamline:", 0, 0, 16, 76, 90, 20, 0);
                    let edit_sl = make(
                        "EDIT",
                        r"M:\streamline\bin\x64",
                        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL,
                        WS_EX_CLIENTEDGE,
                        110,
                        72,
                        650,
                        24,
                        ID_EDIT_SL_DIR,
                    );

                    let chk_dlss = make(
                        "BUTTON",
                        "DLSS Balanced (78% VRAM ceiling)",
                        BS_AUTOCHECKBOX | WS_TABSTOP,
                        0,
                        16,
                        108,
                        250,
                        22,
                        ID_CHK_DLSS,
                    );
                    SendMessageW(chk_dlss, BM_SETCHECK, BST_CHECKED, 0);

                    let chk_fg = make(
                        "BUTTON",
                        "DLSS Frame Generation",
                        BS_AUTOCHECKBOX | WS_TABSTOP,
                        0,
                        276,
                        108,
                        200,
                        22,
                        ID_CHK_FRAMEGEN,
                    );
                    SendMessageW(chk_fg, BM_SETCHECK, BST_UNCHECKED, 0);

                    let chk_series_s = make(
                        "BUTTON",
                        "Series S 1080p profile (recommended for 8 GB)",
                        BS_AUTOCHECKBOX | WS_TABSTOP,
                        0,
                        486,
                        108,
                        280,
                        22,
                        ID_CHK_SERIES_S,
                    );
                    SendMessageW(chk_series_s, BM_SETCHECK, BST_CHECKED, 0);

                    let btn_compile = make(
                        "BUTTON",
                        "1. AOT Compile Shaders (Wave32)",
                        BS_PUSHBUTTON | WS_TABSTOP,
                        0,
                        16,
                        142,
                        360,
                        34,
                        ID_BTN_COMPILE,
                    );
                    let btn_launch = make(
                        "BUTTON",
                        "2. Launch Game (Zen 3 + Ada 8GB)",
                        BS_PUSHBUTTON | WS_TABSTOP,
                        0,
                        396,
                        142,
                        364,
                        34,
                        ID_BTN_LAUNCH,
                    );

                    let edit_log = make(
                        "EDIT",
                        "",
                        WS_BORDER | WS_VSCROLL | ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY,
                        WS_EX_CLIENTEDGE,
                        16,
                        188,
                        744,
                        350,
                        ID_EDIT_LOG,
                    );

                    append_log(
                        edit_log,
                        &format!(
                            "Ready. Target={} ({}), dstorage_workers={}, texture_room_dlss={}%",
                            profile.id,
                            profile.fingerprint(),
                            profile.recommended_dstorage_workers(),
                            profile.recommended_texture_room_percent(true)
                        ),
                    );

                    let (tx, rx) = mpsc::channel();
                    let _ = UI.set(Mutex::new(Some(UiState {
                        hwnd,
                        edit_game,
                        edit_sl,
                        chk_dlss,
                        chk_fg,
                        chk_series_s,
                        btn_compile,
                        btn_launch,
                        edit_log,
                        tx,
                        rx,
                        busy: false,
                    })));
                }
                0
            }
            WM_COMMAND => {
                let id = (wparam & 0xffff) as i32;
                if id == ID_BTN_COMPILE || id == ID_BTN_LAUNCH {
                    if let Some(lock) = UI.get()
                        && let Ok(mut guard) = lock.lock()
                        && let Some(ui) = guard.as_mut()
                    {
                        if ui.busy {
                            return 0;
                        }
                        let Some(victory) = find_victory_exe() else {
                            append_log(
                                ui.edit_log,
                                "[error] victory.exe not found next to this exe or in target\\release\\victory.exe",
                            );
                            return 0;
                        };
                        let game_dir = get_text(ui.edit_game);
                        let sl_dir = get_text(ui.edit_sl);
                        let use_dlss = is_checked(ui.chk_dlss);
                        let use_fg = is_checked(ui.chk_fg);
                        let series_s = is_checked(ui.chk_series_s);

                        ui.busy = true;
                        unsafe {
                            EnableWindow(ui.btn_compile, 0);
                            EnableWindow(ui.btn_launch, 0);
                        }

                        if id == ID_BTN_COMPILE {
                            let mut cmd = Command::new(&victory);
                            cmd.args(["compile", &game_dir])
                                .creation_flags(CREATE_NO_WINDOW);
                            spawn_worker(
                                ui.hwnd,
                                ui.tx.clone(),
                                cmd,
                                format!("[ui] Running: {} compile {}", victory.display(), game_dir),
                            );
                        } else {
                            let game_path = PathBuf::from(&game_dir);
                            let Some(game_exe) = find_game_exe(&game_path) else {
                                append_log(
                                    ui.edit_log,
                                    &format!("[error] no .exe found in {}", game_dir),
                                );
                                ui.busy = false;
                                unsafe {
                                    EnableWindow(ui.btn_compile, 1);
                                    EnableWindow(ui.btn_launch, 1);
                                }
                                return 0;
                            };
                            let console = if series_s { "series-s" } else { "series-x" };
                            let mut cmd = Command::new(&victory);
                            cmd.arg("run")
                                .arg("--execute")
                                .args(["--console", console])
                                .arg(&game_exe)
                                .env("VICTORY_WAIT_RESIDENT", "0")
                                .env("VICTORY_DSTORAGE_WORKERS", "4")
                                .env("VICTORY_CARD_BUFFERS_MIN_KB", "64")
                                .env("VICTORY_FRAMEGEN", if use_fg { "1" } else { "0" })
                                .env("VICTORY_DLSS", if use_dlss { "1" } else { "0" })
                                .env("VICTORY_DLSS_MODE", "balanced")
                                .env("VICTORY_TEXTURE_ROOM_PERCENT", if use_dlss { "78" } else { "85" });
                            if !sl_dir.is_empty() {
                                cmd.env("VICTORY_STREAMLINE_DIR", &sl_dir);
                            }
                            spawn_worker(
                                ui.hwnd,
                                ui.tx.clone(),
                                cmd,
                                format!("[ui] Launching {} ({console})...", game_exe.display()),
                            );
                        }
                    }
                }
                0
            }
            WM_APP_LOG => {
                if let Some(lock) = UI.get()
                    && let Ok(guard) = lock.lock()
                    && let Some(ui) = guard.as_ref()
                {
                    while let Ok(line) = ui.rx.try_recv() {
                        append_log(ui.edit_log, &line);
                    }
                }
                0
            }
            WM_APP_DONE => {
                if let Some(lock) = UI.get()
                    && let Ok(mut guard) = lock.lock()
                    && let Some(ui) = guard.as_mut()
                {
                    ui.busy = false;
                    unsafe {
                        EnableWindow(ui.btn_compile, 1);
                        EnableWindow(ui.btn_launch, 1);
                    }
                }
                0
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn run() {
        // SAFETY: standard Win32 window registration and message loop.
        unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let class_name = wide("Zen3AdaCompilerWindow");
            let title = wide("Zen 3 + Ada 8GB — AOT Compiler & Runner");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst,
                lpszClassName: class_name.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                792,
                596,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            ShowWindow(hwnd, SW_SHOW);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
