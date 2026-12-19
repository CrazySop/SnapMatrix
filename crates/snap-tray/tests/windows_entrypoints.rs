#![cfg(windows)]

use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};

use snap_tray::{default_industrial_config, SnapMatrixConfig};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, PeekMessageW, RegisterClassW,
    UnregisterClassW, MSG, PM_REMOVE, WM_APP, WNDCLASSW, WS_POPUP,
};

const MAIN: &str = env!("CARGO_BIN_EXE_snapmatrix");
const STUDIO: &str = env!("CARGO_BIN_EXE_snapmatrix-studio");
const SETUP: &str = env!("CARGO_BIN_EXE_snapmatrix-setup");

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(test: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("SnapMatrix {test} 测试-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn command(&self, exe: &Path) -> Command {
        let mut command = Command::new(exe);
        command
            .current_dir(&self.0)
            .env("TEMP", &self.0)
            .env("TMP", &self.0)
            .env("LOCALAPPDATA", self.0.join("local"))
            .env("USERPROFILE", self.0.join("home"));
        command
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // This uniquely named directory was exclusively created by this test.
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn success(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn gui_subsystem_preserves_cli_pipes_and_default_paths() {
    for exe in [MAIN, STUDIO, SETUP] {
        let image = fs::read(exe).unwrap();
        let pe = u32::from_le_bytes(image[60..64].try_into().unwrap()) as usize;
        assert_eq!(&image[pe..pe + 4], b"PE\0\0");
        assert_eq!(&image[pe + 24 + 68..pe + 24 + 70], &[2, 0], "{exe}");
    }
    let root = Sandbox::new("cli");
    let main = root.0.join("SnapMatrix.exe");
    fs::copy(MAIN, &main).unwrap();
    assert!(success(root.command(&main).arg("--help")).contains("snapmatrix init-config"));
    let error = root.command(&main).arg("bad-command").output().unwrap();
    assert!(!error.status.success());
    assert!(String::from_utf8(error.stderr)
        .unwrap()
        .contains("snapmatrix:"));
    assert!(success(root.command(&main).arg("status")).contains("profile=clipboard"));
    let config = root.0.join("local/SnapMatrix/config.json");
    assert_eq!(
        SnapMatrixConfig::load(&config).unwrap(),
        default_industrial_config(&root.0.join("home/Pictures/SnapMatrix"))
    );
    assert!(!root.0.join("config.json").exists());
    fs::write(root.0.join("portable.flag"), []).unwrap();
    success(root.command(&main).arg("status"));
    assert_eq!(
        SnapMatrixConfig::load(&root.0.join("config.json")).unwrap(),
        default_industrial_config(&root.0.join("Captures"))
    );
}

#[test]
fn double_click_bootstraps_and_both_launchers_message_the_resident() {
    // A hidden test window intercepts the real launcher messages. Never send
    // commands to a user's tray, reserve hotkeys, or open a browser in a test.
    unsafe {
        let name = w!("SnapMatrix.CursorPill");
        if !FindWindowW(name, null()).is_null() {
            return;
        }
        let mutex = CreateMutexW(null(), 0, w!("Local\\SnapMatrix.Daemon.v1"));
        let status = GetLastError();
        assert!(!mutex.is_null());
        if status == ERROR_ALREADY_EXISTS {
            CloseHandle(mutex);
            return;
        }
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: name,
            lpfnWndProc: Some(DefWindowProcW),
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&class), 0);
        let hwnd = CreateWindowExW(
            0,
            name,
            w!("Test"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        assert!(!hwnd.is_null());
        let root = Sandbox::new("gui");
        let main = root.0.join("SnapMatrix.exe");
        fs::copy(MAIN, &main).unwrap();
        for (path, args, expected) in [
            (main.as_path(), &[][..], Some(10)),
            (main.as_path(), &["--gui-daemon"], None),
            (main.as_path(), &["--open-studio"], Some(3)),
            (Path::new(STUDIO), &[], Some(3)),
        ] {
            success(root.command(path).args(args));
            let mut msg = MSG::default();
            let got = PeekMessageW(&mut msg, hwnd, WM_APP + 3, WM_APP + 3, PM_REMOVE) != 0;
            assert_eq!(got.then_some(msg.wParam), expected);
            assert_eq!(msg.lParam, 0);
        }
        assert!(root.0.join("local/SnapMatrix/config.json").is_file());
        DestroyWindow(hwnd);
        UnregisterClassW(name, instance);
        CloseHandle(mutex);
    }
}

#[test]
fn single_file_setup_round_trip_preserves_config_and_rejects_damage() {
    let root = Sandbox::new("setup");
    let setup = root.0.join("SnapMatrix-Setup-x64.exe");
    let dir = root.0.join("程序");
    let uninstall = dir.join("SnapMatrix-Uninstall.exe");
    success(
        root.command(Path::new(SETUP))
            .args([
                "--pack-installer",
                "--main-exe",
                MAIN,
                "--studio-exe",
                STUDIO,
                "--out",
            ])
            .arg(&setup),
    );
    let mut packed = fs::read(&setup).unwrap();
    assert_eq!(&packed[packed.len() - 18..packed.len() - 8], b"SNAPINSTv1");
    let isolated = ["--silent", "--no-registry", "--no-shortcuts", "--no-launch"];
    success(root.command(&setup).args(isolated).arg("--dir").arg(&dir));
    for (file, source) in [
        ("SnapMatrix.exe", MAIN),
        ("SnapMatrix-Studio.exe", STUDIO),
        ("SnapMatrix-Uninstall.exe", SETUP),
    ] {
        assert!(
            fs::read(dir.join(file)).unwrap() == fs::read(source).unwrap(),
            "{file} differs"
        );
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
    let config = dir.join("config.json");
    fs::write(&config, b"retain me").unwrap();
    // A locked standalone editor must leave the previous main executable intact.
    let main = dir.join("SnapMatrix.exe");
    fs::write(&main, b"previous version").unwrap();
    let lock = fs::File::options()
        .read(true)
        .share_mode(0)
        .open(dir.join("SnapMatrix-Studio.exe"))
        .unwrap();
    let blocked = root
        .command(&setup)
        .args(isolated)
        .arg("--dir")
        .arg(&dir)
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert_eq!(fs::read(&main).unwrap(), b"previous version");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
    drop(lock);
    success(root.command(&setup).args(isolated).arg("--dir").arg(&dir));
    assert!(fs::read(&main).unwrap() == fs::read(MAIN).unwrap());
    let damaged = root.0.join("damaged.exe");
    packed[fs::metadata(SETUP).unwrap().len() as usize + 8] ^= 1;
    fs::write(&damaged, packed).unwrap();
    let bad_dir = root.0.join("bad");
    let output = root
        .command(&damaged)
        .args(isolated)
        .arg("--dir")
        .arg(&bad_dir)
        .output()
        .unwrap();
    assert!(!output.status.success() && !bad_dir.exists());
    success(root.command(&uninstall).args(isolated));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    assert_eq!(fs::read(config).unwrap(), b"retain me");
}
