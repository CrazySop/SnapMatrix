use std::ffi::c_void;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, SHGetKnownFolderPath, ShellLink, KF_FLAG_DONT_VERIFY,
    SLGP_RAWPATH,
};

use super::{from_wide, remove_if_exists, same_path, wide, Options, MAIN, STUDIO, UNINSTALL};

const IID_SHELL_LINK_W: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
const IID_PERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);

type Raw = *mut c_void;
#[repr(C)]
struct Unknown {
    query: unsafe extern "system" fn(Raw, *const GUID, *mut Raw) -> HRESULT,
    add_ref: usize,
    release: unsafe extern "system" fn(Raw) -> u32,
}

// Vtable order follows ShObjIdl_core.h and ObjIdl.h. Only the methods used
// below need typed slots. Both interfaces begin with IUnknown.
#[repr(C)]
struct ShellLinkW {
    unknown: Unknown,
    get_path: unsafe extern "system" fn(Raw, PWSTR, i32, Raw, u32) -> HRESULT,
    id_description_get_workdir: [usize; 5],
    set_workdir: unsafe extern "system" fn(Raw, PCWSTR) -> HRESULT,
    get_arguments: usize,
    set_arguments: unsafe extern "system" fn(Raw, PCWSTR) -> HRESULT,
    hotkey_through_resolve: [usize; 8],
    set_path: unsafe extern "system" fn(Raw, PCWSTR) -> HRESULT,
}

#[repr(C)]
struct PersistFile {
    unknown: Unknown,
    class_id_and_dirty: [usize; 2],
    load: unsafe extern "system" fn(Raw, PCWSTR, u32) -> HRESULT,
    save: unsafe extern "system" fn(Raw, PCWSTR, i32) -> HRESULT,
}

struct Interface(Raw);

impl Drop for Interface {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let unknown = &**self.0.cast::<*const Unknown>();
                (unknown.release)(self.0);
            }
        }
    }
}

fn check(hr: HRESULT) -> io::Result<()> {
    if hr < 0 {
        return Err(io::Error::other(format!("Windows Shell 错误 0x{hr:08X}")));
    }
    Ok(())
}

pub struct Apartment;

impl Apartment {
    pub fn enter() -> io::Result<Self> {
        check(unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) })?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn known_folder(id: &GUID) -> io::Result<PathBuf> {
    unsafe {
        let mut path = null_mut();
        check(SHGetKnownFolderPath(
            id,
            KF_FLAG_DONT_VERIFY as u32,
            null_mut(),
            &mut path,
        ))?;
        let mut len = 0;
        while *path.add(len) != 0 {
            len += 1;
        }
        let result = from_wide(std::slice::from_raw_parts(path, len));
        CoTaskMemFree(path.cast());
        Ok(result)
    }
}

fn shortcut(file: &Path, target: &Path, args: &str, create: bool) -> io::Result<()> {
    if !create && !file.is_file() {
        return Ok(());
    }
    unsafe {
        let mut link = Interface(null_mut());
        check(CoCreateInstance(
            &ShellLink,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_SHELL_LINK_W,
            &mut link.0,
        ))?;
        let shell = &**link.0.cast::<*const ShellLinkW>();
        let mut persist = Interface(null_mut());
        check((shell.unknown.query)(
            link.0,
            &IID_PERSIST_FILE,
            &mut persist.0,
        ))?;
        let storage = &**persist.0.cast::<*const PersistFile>();
        if create {
            check((shell.set_path)(link.0, wide(target).as_ptr()))?;
            check((shell.set_arguments)(link.0, wide(args).as_ptr()))?;
            if let Some(parent) = target.parent() {
                check((shell.set_workdir)(link.0, wide(parent).as_ptr()))?;
            }
            check((storage.save)(persist.0, wide(file).as_ptr(), 1))
        } else {
            // Leave links behind if the user has repointed them to a different app.
            check((storage.load)(persist.0, wide(file).as_ptr(), STGM_READ))?;
            let mut buf = vec![0u16; 32768];
            check((shell.get_path)(
                link.0,
                buf.as_mut_ptr(),
                buf.len() as i32,
                null_mut(),
                SLGP_RAWPATH as u32,
            ))?;
            if same_path(&from_wide(&buf), target) {
                remove_if_exists(file)?;
            }
            Ok(())
        }
    }
}

fn update_folder(
    folder: &Path,
    dir: &Path,
    entries: &[(&str, &str, &str)],
    create: bool,
) -> io::Result<()> {
    if create {
        fs::create_dir_all(folder)?;
    }
    for &(name, exe, args) in entries {
        shortcut(&folder.join(name), &dir.join(exe), args, create)?;
    }
    Ok(())
}

const LINKS: [(&str, &str, &str); 3] = [
    ("SnapMatrix.lnk", MAIN, ""),
    ("SnapMatrix Settings.lnk", MAIN, "--open-studio"),
    ("Uninstall SnapMatrix.lnk", UNINSTALL, ""),
];

pub fn update(options: &Options, create: bool) -> io::Result<()> {
    let _apartment = Apartment::enter()?;
    if options.desktop {
        update_folder(
            &known_folder(&FOLDERID_Desktop)?,
            &options.dir,
            &LINKS[..2],
            create,
        )?;
    }
    if options.start_menu {
        let folder = known_folder(&FOLDERID_Programs)?.join("SnapMatrix");
        update_folder(&folder, &options.dir, &LINKS, create)?;
        shortcut(
            &folder.join("SnapMatrix Rule Studio.lnk"),
            &options.dir.join(STUDIO),
            "",
            false,
        )?;
        if !create {
            let _ = fs::remove_dir(folder);
        }
    }
    Ok(())
}

#[test]
fn saves_real_shell_links_and_removes_only_matching_targets() {
    let _apartment = Apartment::enter().unwrap();
    let root = std::env::temp_dir().join(format!("SnapMatrix-lnk-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let folder = root.join("快捷方式");
    for name in [MAIN, UNINSTALL] {
        fs::write(root.join(name), b"temporary test target").unwrap();
    }
    update_folder(&folder, &root, &LINKS, true).unwrap();
    update_folder(&folder, &root.join("other"), &LINKS, false).unwrap();
    for (name, _, args) in LINKS {
        let data = fs::read(folder.join(name)).unwrap();
        if !args.is_empty() {
            let flag = wide(args)
                .into_iter()
                .take(args.len())
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>();
            assert!(data.windows(flag.len()).any(|bytes| bytes == flag));
        }
        assert_eq!(&data[..8], &[0x4c, 0, 0, 0, 1, 0x14, 2, 0]);
    }
    // Reload through IPersistFile and compare each IShellLinkW target before deleting.
    update_folder(&folder, &root, &LINKS, false).unwrap();
    fs::remove_dir(folder).unwrap();
    for name in [MAIN, UNINSTALL] {
        fs::remove_file(root.join(name)).unwrap();
    }
    fs::remove_dir(root).unwrap();
}
