use std::io;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::core::{w, PCWSTR};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteKeyW, RegGetValueW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_SZ, RRF_RT_REG_SZ,
};

use super::{from_wide, same_path, wide, Options, MAIN, UNINSTALL};

const APPS: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\SnapMatrix");
const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

fn check(status: u32) -> io::Result<()> {
    match status {
        ERROR_SUCCESS => Ok(()),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

fn deleted(status: u32) -> io::Result<()> {
    match status {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
        code => check(code),
    }
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

impl Key {
    fn create(subkey: PCWSTR) -> io::Result<Self> {
        let mut key = null_mut();
        check(unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey,
                0,
                null(),
                0,
                KEY_SET_VALUE,
                null(),
                &mut key,
                null_mut(),
            )
        })?;
        Ok(Self(key))
    }

    fn set_string(&self, name: PCWSTR, value: &str) -> io::Result<()> {
        let data = wide(value);
        check(unsafe {
            RegSetValueExW(
                self.0,
                name,
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        })
    }

    fn set_number(&self, name: PCWSTR, value: u32) -> io::Result<()> {
        check(unsafe {
            RegSetValueExW(self.0, name, 0, REG_DWORD, value.to_le_bytes().as_ptr(), 4)
        })
    }
}

pub fn install_location() -> io::Result<Option<PathBuf>> {
    let mut data = vec![0u16; 32768];
    let mut size = (data.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            APPS,
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(None);
    }
    check(status)?;
    Ok(Some(from_wide(&data)))
}

fn clear_autostart() -> io::Result<()> {
    deleted(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("SnapMatrix")) })
}

pub fn register(options: &Options, kib: u32) -> io::Result<()> {
    let dir = &options.dir;
    let app = Key::create(APPS)?;
    app.set_string(w!("DisplayName"), "SnapMatrix")?;
    app.set_string(w!("DisplayVersion"), "0.3.0")?;
    app.set_string(w!("Publisher"), "SnapMatrix")?;
    app.set_string(w!("InstallLocation"), &dir.to_string_lossy())?;
    app.set_string(w!("DisplayIcon"), &dir.join(MAIN).to_string_lossy())?;
    app.set_string(
        w!("UninstallString"),
        &format!("\"{}\" --uninstall", dir.join(UNINSTALL).display()),
    )?;
    app.set_number(w!("NoModify"), 1)?;
    app.set_number(w!("NoRepair"), 1)?;
    app.set_number(w!("EstimatedSize"), kib)?;
    if options.autostart {
        Key::create(RUN)?.set_string(
            w!("SnapMatrix"),
            &format!("\"{}\" --gui-daemon", dir.join(MAIN).display()),
        )
    } else {
        clear_autostart()
    }
}

pub fn unregister(dir: &Path) -> io::Result<()> {
    if install_location()?.is_some_and(|path| same_path(&path, dir)) {
        clear_autostart()?;
        deleted(unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, APPS) })?;
    }
    Ok(())
}
