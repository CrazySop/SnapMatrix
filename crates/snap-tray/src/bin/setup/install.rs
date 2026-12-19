use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::core::w;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject, DETACHED_PROCESS,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetWindowThreadProcessId, MessageBoxW, PostMessageW, IDYES, MB_DEFBUTTON2,
    MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, WM_CLOSE,
};

use crate::archive::{self, Payload};

mod registry;
mod shortcuts;
mod wizard;

const MAIN: &str = "SnapMatrix.exe";
const STUDIO: &str = "SnapMatrix-Studio.exe";
const UNINSTALL: &str = "SnapMatrix-Uninstall.exe";

struct Options {
    dir: PathBuf,
    desktop: bool,
    start_menu: bool,
    autostart: bool,
    launch_after_install: bool,
    register_system: bool,
}

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

fn from_wide(value: &[u16]) -> PathBuf {
    let end = value.iter().position(|&c| c == 0).unwrap_or(value.len());
    OsString::from_wide(&value[..end]).into()
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a.as_os_str().eq_ignore_ascii_case(b.as_os_str()) {
        return true;
    }
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn default_dir() -> io::Result<PathBuf> {
    let local = env::var_os("LOCALAPPDATA")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| io::Error::other("找不到 LOCALAPPDATA，请用 --dir 指定安装目录。"))?;
    Ok(PathBuf::from(local).join("Programs").join("SnapMatrix"))
}

pub fn run(args: Vec<OsString>) -> io::Result<()> {
    let exe = env::current_exe()?;
    if let [mode, dir] = args.as_slice() {
        if mode == "--finish-removal" {
            return finish_removal(Path::new(dir), &exe);
        }
    }
    let uninstaller = exe.file_name().is_some_and(|s| {
        s.to_string_lossy()
            .to_ascii_lowercase()
            .contains("uninstall")
    });
    let mut uninstall = uninstaller;
    let (mut pack, mut silent) = (false, false);
    let mut options = Options {
        dir: PathBuf::new(),
        desktop: true,
        start_menu: true,
        autostart: false,
        launch_after_install: true,
        register_system: true,
    };
    let (mut main, mut studio, mut out) = (None, None, None);
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .filter(|s| !s.is_empty() && !s.to_string_lossy().starts_with("--"))
                .map(PathBuf::from)
                .ok_or_else(|| io::Error::other(format!("{} 需要路径参数", arg.to_string_lossy())))
        };
        match arg.to_str() {
            Some("--pack-installer") => pack = true,
            Some("--main-exe") => main = Some(value()?),
            Some("--studio-exe") => studio = Some(value()?),
            Some("--out") => out = Some(value()?),
            Some("--silent") => silent = true,
            Some("--uninstall") => uninstall = true,
            Some("--dir") => options.dir = value()?,
            Some("--no-shortcuts") => {
                options.desktop = false;
                options.start_menu = false;
            }
            Some("--no-registry") => options.register_system = false,
            Some("--autostart") => options.autostart = true,
            Some("--no-launch") => options.launch_after_install = false,
            _ => {
                return Err(io::Error::other(format!(
                    "未知参数 {}",
                    arg.to_string_lossy()
                )))
            }
        }
    }
    if pack {
        let (Some(main), Some(studio), Some(out)) = (main, studio, out) else {
            return Err(io::Error::other(
                "Expected --main-exe <file> --studio-exe <file> --out <file>",
            ));
        };
        if [&exe, &main, &studio].iter().any(|p| same_path(p, &out)) {
            return Err(io::Error::other("输出路径与输入文件相同。"));
        }
        return archive::pack(&exe, &main, &studio, &out);
    }
    if main.is_some() || studio.is_some() || out.is_some() {
        return Err(io::Error::other("Expected --pack-installer"));
    }
    if options.dir.as_os_str().is_empty() {
        options.dir = if uninstaller {
            exe.parent()
                .ok_or_else(|| io::Error::other("无法确定卸载目录。"))?
                .to_owned()
        } else if uninstall && options.register_system {
            registry::install_location()?.map_or_else(default_dir, Ok)?
        } else {
            default_dir()?
        };
    }
    options.dir = std::path::absolute(&options.dir)?;
    if uninstall {
        return uninstall_from_dir(&options, &exe, silent);
    }
    // Do all integrity checks before closing an instance or touching the installation.
    let image = fs::read(&exe)?;
    let payload = archive::parse(&image)?;
    if silent {
        install_to_dir(&options, &payload)
    } else {
        wizard::show(options, &payload)
    }
}

fn stop_installed_daemon(dir: &Path) -> io::Result<()> {
    let target = dir.join(MAIN);
    if !target.is_file() {
        return Ok(());
    }
    unsafe {
        let hwnd = FindWindowW(w!("SnapMatrix.CursorPill"), null());
        if hwnd.is_null() {
            return Ok(());
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let handle = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        );
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let process = OwnedHandle::from_raw_handle(handle);
        let mut path = vec![0; 32768];
        let mut len = path.len() as u32;
        if QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut len) == 0
        {
            return Err(io::Error::last_os_error());
        }
        // A portable session or a different installation must remain untouched.
        if !same_path(&from_wide(&path[..len as usize]), &target) {
            return Ok(());
        }
        if PostMessageW(hwnd, WM_CLOSE, 0, 0) == 0 {
            return Err(io::Error::last_os_error());
        }
        match WaitForSingleObject(process.as_raw_handle(), 5000) {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err(io::Error::other("SnapMatrix 仍在运行，请退出后重试。")),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

fn launch_detached(exe: &Path, finish_removal_of: Option<&Path>) -> io::Result<()> {
    // Only absolute file/directory paths are used here, never shell fragments.
    let mut command = OsString::from("\"");
    command.push(exe);
    command.push("\"");
    if let Some(dir) = finish_removal_of {
        command.push(" --finish-removal \"");
        command.push(dir);
        command.push("\"");
    }
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut child = PROCESS_INFORMATION::default();
    unsafe {
        // Disable handle inheritance explicitly. A long-lived tray must never
        // hold a calling terminal's pipe open after silent setup has exited.
        if CreateProcessW(
            wide(exe).as_ptr(),
            wide(command).as_mut_ptr(),
            null(),
            null(),
            0,
            DETACHED_PROCESS,
            null(),
            wide(exe.parent().unwrap()).as_ptr(),
            &startup,
            &mut child,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        CloseHandle(child.hThread);
        CloseHandle(child.hProcess);
    }
    Ok(())
}

// Windows can rename a running image but refuse to delete the backup later.
// Probe without truncating, before replacing files or removing any shortcuts.
fn check_files_closed(dir: &Path, files: &[&str]) -> io::Result<()> {
    for name in files {
        let path = dir.join(name);
        match File::options().write(true).open(&path) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!(
                        "无法更新 {}。请关闭相关程序并检查文件权限。\n{e}",
                        path.display()
                    ),
                ))
            }
        }
    }
    Ok(())
}

fn install_to_dir(options: &Options, payload: &Payload<'_>) -> io::Result<()> {
    let dir = &options.dir;
    if !dir.is_absolute() || dir.parent().is_none() {
        return Err(io::Error::other("请指定完整的安装文件夹路径。"));
    }
    fs::create_dir_all(dir)?;
    let files = [
        (MAIN, payload.main),
        (STUDIO, payload.studio),
        (UNINSTALL, payload.stub),
    ];
    // Stage on the same volume. A short write or locked Studio must not truncate
    // an existing installation, and only the three application files are replaced.
    let stage = dir.join(format!(".snapmatrix-setup-{}", std::process::id()));
    fs::create_dir(&stage)?;
    let result = (|| {
        for (name, bytes) in files {
            let target = dir.join(name);
            if target.try_exists()? && !target.symlink_metadata()?.is_file() {
                return Err(io::Error::other(format!("无法替换 {}", target.display())));
            }
            File::create_new(stage.join(name))?.write_all(bytes)?;
        }
        stop_installed_daemon(dir)?;
        check_files_closed(dir, &[MAIN, STUDIO, UNINSTALL])?;
        let mut replaced = Vec::new();
        for (name, _) in files {
            let target = dir.join(name);
            let backup = stage.join(format!("{name}.old"));
            let replace = (|| {
                if target.try_exists()? {
                    fs::rename(&target, &backup)?;
                }
                replaced.push((target.clone(), backup));
                fs::rename(stage.join(name), target)
            })();
            if let Err(e) = replace {
                for (target, backup) in replaced.into_iter().rev() {
                    if backup.is_file() {
                        let _ = fs::rename(backup, target);
                    } else {
                        let _ = fs::remove_file(target);
                    }
                }
                return Err(e);
            }
        }
        for (_, backup) in replaced {
            remove_if_exists(&backup)?;
        }
        Ok(())
    })();
    for (name, _) in files {
        let _ = fs::remove_file(stage.join(name));
    }
    let _ = fs::remove_dir(&stage);
    result?;

    if options.desktop || options.start_menu {
        shortcuts::update(options, true)?;
    }
    if options.register_system {
        let bytes = files.iter().map(|(_, data)| data.len()).sum::<usize>();
        registry::register(options, bytes.div_ceil(1024) as u32)?;
    }
    if options.launch_after_install {
        launch_detached(&dir.join(MAIN), None)?;
    }
    Ok(())
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

// Windows locks a running image against deletion but permits a same-volume
// rename. Retire it outside the install tree, leaving no helper or script there.
fn retire_uninstaller(installed: &Path, register_system: bool) -> io::Result<()> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp = env::temp_dir().join(format!("SnapMatrix-{}-{stamp}.tmp", std::process::id()));
    let path = wide(&temp);
    if unsafe { MoveFileExW(wide(installed).as_ptr(), path.as_ptr(), 0) } == 0 {
        // Cross-volume installs need a native copy to wait out the image lock.
        let mut file = File::create_new(&temp)?;
        io::copy(&mut File::open(installed)?, &mut file)?;
        drop(file);
        launch_detached(&temp, installed.parent())?;
    }
    if register_system {
        // When the session lacks permission to schedule reboot cleanup, the
        // temporary copy remains in the user's normal Windows TEMP cleanup scope.
        unsafe {
            MoveFileExW(path.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT);
        }
    }
    Ok(())
}

fn finish_removal(dir: &Path, exe: &Path) -> io::Result<()> {
    let target = dir.join(UNINSTALL);
    if !dir.is_absolute()
        || dir.parent().is_none()
        || !same_path(exe.parent().unwrap(), &env::temp_dir())
        || fs::read(exe)? != fs::read(&target)?
    {
        return Err(io::Error::other("无效的卸载目录。"));
    }
    for _ in 0..100 {
        match remove_if_exists(&target) {
            Ok(()) => {
                let _ = fs::remove_dir(dir);
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("无法移除卸载程序。"))
}

fn uninstall_from_dir(options: &Options, exe: &Path, silent: bool) -> io::Result<()> {
    let dir = &options.dir;
    let installed = dir.join(UNINSTALL);
    if dir.parent().is_none() || !installed.is_file() {
        return Err(io::Error::other("指定目录中没有 SnapMatrix 卸载程序。"));
    }
    if !silent {
        let message = wide(format!(
            "确定卸载 SnapMatrix 吗？\n\n{}\n\n将保留配置、截图和 Office 文档。",
            dir.display()
        ));
        if unsafe {
            MessageBoxW(
                null_mut(),
                message.as_ptr(),
                w!("卸载 SnapMatrix"),
                MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
            )
        } != IDYES
        {
            return Ok(());
        }
    }
    stop_installed_daemon(dir)?;
    check_files_closed(dir, &[MAIN, STUDIO])?;
    if options.desktop || options.start_menu {
        shortcuts::update(options, false)?;
    }
    for name in [STUDIO, MAIN] {
        remove_if_exists(&dir.join(name))?;
    }
    if options.register_system {
        registry::unregister(dir)?;
    }
    if same_path(exe, &installed) {
        retire_uninstaller(&installed, options.register_system)?;
    } else {
        remove_if_exists(&installed)?;
    }
    // A shortcut may have started us with the install directory as our CWD.
    if env::current_dir().is_ok_and(|cwd| same_path(&cwd, dir)) {
        let _ = env::set_current_dir(env::temp_dir());
    }
    // Only an empty installation directory can be removed.
    let _ = fs::remove_dir(dir);
    if !silent {
        unsafe {
            MessageBoxW(
                null_mut(),
                w!("SnapMatrix 已卸载。配置和截图已保留。"),
                w!("SnapMatrix"),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }
    Ok(())
}
