//! Compatibility entry point. The installed forwarder only needs kernel32
//! and user32. In particular it does not link the tray, codecs or editor.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
#![cfg_attr(
    all(windows, target_env = "msvc", not(test), panic = "abort"),
    no_std,
    no_main
)]

#[cfg(windows)]
fn forward() -> bool {
    use core::ptr::{null, null_mut};
    use windows_sys::{
        core::w,
        Win32::{
            Foundation::CloseHandle,
            System::{
                Environment::GetCommandLineW,
                LibraryLoader::GetModuleFileNameW,
                Threading::{CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW},
            },
            UI::WindowsAndMessaging as wm,
        },
    };
    unsafe {
        let mut tail = GetCommandLineW();
        // Windows treats argv[0] specially. Leave the remaining quoted paths
        // untouched for the main executable's --config / --cursor parser.
        let mut quoted = false;
        while *tail != 0 {
            if *tail == 34 {
                quoted = !quoted
            } else if !quoted && matches!(*tail, 9 | 32) {
                break;
            }
            tail = tail.add(1);
        }
        while matches!(*tail, 9 | 32) {
            tail = tail.add(1)
        }
        if *tail == 0 {
            let h = wm::FindWindowW(w!("SnapMatrix.CursorPill"), null());
            if !h.is_null() {
                let mut pid = 0;
                wm::GetWindowThreadProcessId(h, &mut pid);
                wm::AllowSetForegroundWindow(pid);
                return wm::PostMessageW(h, wm::WM_APP + 3, 3, 0) != 0;
            }
        }
        let mut path = [0u16; 32768];
        let len = GetModuleFileNameW(null_mut(), path.as_mut_ptr(), path.len() as u32) as usize;
        if len == 0 || len >= path.len() {
            return false;
        }
        let Some(slash) = path[..len].iter().rposition(|&c| c == 92) else {
            return false;
        };
        let name = b"SnapMatrix.exe\0";
        if slash + 1 + name.len() > path.len() {
            return false;
        }
        for (dst, &ch) in path[slash + 1..].iter_mut().zip(name) {
            *dst = ch as u16;
        }
        let mut args = [0u16; 32768];
        let prefix = b"SnapMatrix.exe --open-studio ";
        for (dst, &ch) in args.iter_mut().zip(prefix) {
            *dst = ch as u16;
        }
        for dst in &mut args[prefix.len()..] {
            if *tail == 0 {
                break;
            }
            *dst = *tail;
            tail = tail.add(1);
        }
        if args[args.len() - 1] != 0 {
            return false;
        }
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut child = PROCESS_INFORMATION::default();
        if CreateProcessW(
            path.as_ptr(),
            args.as_mut_ptr(),
            null(),
            null(),
            0,
            0,
            null(),
            null(),
            &startup,
            &mut child,
        ) == 0
        {
            wm::MessageBoxW(
                null_mut(),
                w!("无法打开同目录的 SnapMatrix.exe。"),
                w!("SnapMatrix 设置"),
                wm::MB_ICONERROR,
            );
            return false;
        }
        CloseHandle(child.hThread);
        CloseHandle(child.hProcess);
        true
    }
}
#[cfg(all(windows, target_env = "msvc", not(test), panic = "abort"))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { windows_sys::Win32::System::Threading::ExitProcess(1) }
}
#[cfg(all(windows, target_env = "msvc", not(test), panic = "abort"))]
#[no_mangle]
pub extern "system" fn mainCRTStartup() -> ! {
    unsafe { windows_sys::Win32::System::Threading::ExitProcess(u32::from(!forward())) }
}
#[cfg(not(all(windows, target_env = "msvc", not(test), panic = "abort")))]
fn main() {
    #[cfg(windows)]
    if forward() {
        return;
    }
    std::process::exit(1)
}
