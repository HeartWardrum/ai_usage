#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod model;
mod providers;
mod theme;
mod ui;

use crate::config::AppConfig;
use crate::model::QuotaSnapshot;
use crate::ui::bar_window::{create_bar_window, SharedAppState};
use std::sync::atomic::{AtomicBool, AtomicU8};
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

fn main() {
    // Enable Per-Monitor V2 DPI awareness for crisp Direct2D text on Win11.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    // Prevent duplicate instances.
    let mutex_name = ui::to_wide("Local\\AiUsageBarSingleInstance");
    let _instance_mutex = unsafe {
        let handle = CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())).ok();
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        handle
    };

    let mut cfg = AppConfig::load();
    if std::env::args().any(|a| a == "--demo") {
        cfg.demo_mode = true;
    }
    let force_setup = std::env::args().any(|a| a == "--setup");

    let shared = Arc::new(SharedAppState {
        snapshot: Mutex::new(QuotaSnapshot::initial()),
        config: Mutex::new(cfg),
        refreshing: AtomicBool::new(false),
        active_foreground: AtomicU8::new(0),
    });

    if let Ok((_hwnd, _overlay)) = create_bar_window(shared, force_setup) {
        unsafe {
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    unsafe {
        CoUninitialize();
    }
}
