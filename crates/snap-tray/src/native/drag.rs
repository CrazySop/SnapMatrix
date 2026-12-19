//! OLE on the message-pump STA. The shell owns the IDataObject and enumerates
//! formats. Each successful SetData transfers ownership of one HGLOBAL.
use super::clipboard::{global, png_format};
use snap_capture::{build_cf_hdrop_bytes, build_dibv5_bytes, encode_png_bytes, RgbaFrame};
use std::{
    ffi::c_void,
    fs,
    io::{self, Write},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, SystemTime},
};
use windows_sys::{
    core::{GUID, HRESULT},
    Win32::{
        Foundation as f,
        System::{Com as com, Ole as ole},
        UI::Shell::SHCreateDataObject,
    },
};

type Raw = *mut c_void;
#[repr(C)]
struct DataVTable {
    query: usize,
    add: usize,
    release: unsafe extern "system" fn(Raw) -> u32,
    get_through_canonical: [usize; 4],
    set: unsafe extern "system" fn(
        Raw,
        *const com::FORMATETC,
        *const com::STGMEDIUM,
        i32,
    ) -> HRESULT,
}
struct Data(Raw);
impl Data {
    fn new() -> io::Result<Self> {
        let mut ptr = null_mut();
        let iid = GUID::from_u128(0x0000010e_0000_0000_c000_000000000046);
        if unsafe { SHCreateDataObject(null(), 0, null(), null_mut(), &iid, &mut ptr) } < 0
            || ptr.is_null()
        {
            return Err(io::Error::other("无法创建拖放数据"));
        }
        Ok(Self(ptr))
    }
    fn vtable(&self) -> &DataVTable {
        unsafe { &**self.0.cast::<*const DataVTable>() }
    }
    fn add(&self, id: u16, bytes: &[u8]) -> io::Result<()> {
        if id == 0 || bytes.is_empty() {
            return Err(io::Error::other("没有可拖放的数据"));
        }
        let fmt = com::FORMATETC {
            cfFormat: id,
            ptd: null_mut(),
            dwAspect: com::DVASPECT_CONTENT,
            lindex: -1,
            tymed: com::TYMED_HGLOBAL as u32,
        };
        let mut medium = com::STGMEDIUM {
            tymed: fmt.tymed,
            u: com::STGMEDIUM_0 {
                hGlobal: global(bytes)?,
            },
            pUnkForRelease: null_mut(),
        };
        if unsafe { (self.vtable().set)(self.0, &fmt, &medium, 1) } < 0 {
            unsafe {
                ole::ReleaseStgMedium(&mut medium);
            }
            return Err(io::Error::other("无法添加拖放格式"));
        }
        Ok(())
    }
}
impl Drop for Data {
    fn drop(&mut self) {
        unsafe {
            (self.vtable().release)(self.0);
        }
    }
}

#[repr(C)]
struct DropSource {
    vtable: &'static DropVTable,
    refs: AtomicU32,
}
#[repr(C)]
struct DropVTable {
    query: unsafe extern "system" fn(*mut DropSource, *const GUID, *mut Raw) -> HRESULT,
    add: unsafe extern "system" fn(*mut DropSource) -> u32,
    release: unsafe extern "system" fn(*mut DropSource) -> u32,
    again: unsafe extern "system" fn(*mut DropSource, i32, u32) -> HRESULT,
    cursor: unsafe extern "system" fn(*mut DropSource, u32) -> HRESULT,
}
unsafe extern "system" fn query(p: *mut DropSource, id: *const GUID, out: *mut Raw) -> HRESULT {
    if out.is_null() || id.is_null() {
        return f::E_POINTER;
    }
    unsafe {
        *out = null_mut();
        let id = &*id;
        // IUnknown and IDropSource share the standard OLE GUID suffix.
        if matches!(id.data1, 0 | 0x121)
            && id.data2 == 0
            && id.data3 == 0
            && id.data4 == [0xc0, 0, 0, 0, 0, 0, 0, 0x46]
        {
            *out = p.cast();
            add(p);
            return f::S_OK;
        }
    }
    f::E_NOINTERFACE
}
unsafe extern "system" fn add(p: *mut DropSource) -> u32 {
    unsafe { (*p).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}
unsafe extern "system" fn release(p: *mut DropSource) -> u32 {
    let left = unsafe { (*p).refs.fetch_sub(1, Ordering::AcqRel) - 1 };
    if left == 0 {
        unsafe { drop(Box::from_raw(p)) }
    }
    left
}
unsafe extern "system" fn again(_: *mut DropSource, esc: i32, keys: u32) -> HRESULT {
    if esc != 0 {
        f::DRAGDROP_S_CANCEL
    } else if keys & 1 == 0 {
        f::DRAGDROP_S_DROP
    } else {
        f::S_OK
    }
}
unsafe extern "system" fn cursor(_: *mut DropSource, _: u32) -> HRESULT {
    f::DRAGDROP_S_USEDEFAULTCURSORS
}
static SOURCE: DropVTable = DropVTable {
    query,
    add,
    release,
    again,
    cursor,
};

fn directory() -> PathBuf {
    std::env::temp_dir().join("SnapMatrix-Drag")
}
pub fn cleanup() {
    let Ok(items) = fs::read_dir(directory()) else {
        return;
    };
    for item in items.flatten() {
        let name = item.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_prefix("drop-"))
            .and_then(|s| s.strip_suffix(".png"))
        else {
            continue;
        };
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        if item.file_type().is_ok_and(|t| t.is_file())
            && item
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|d| d >= Duration::from_secs(600))
        {
            let _ = fs::remove_file(item.path());
        }
    }
}
pub fn start(frame: &RgbaFrame) -> io::Result<()> {
    let png = encode_png_bytes(frame).map_err(io::Error::other)?;
    let data = Data::new()?;
    data.add(ole::CF_DIBV5, &build_dibv5_bytes(frame))?;
    data.add(png_format(), &png)?;
    let dir = directory();
    fs::create_dir_all(&dir)?;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = dir.join(format!("drop-{now:032x}.png"));
    let mut file = fs::File::create_new(&path)?;
    file.write_all(&png)?;
    file.flush()?;
    data.add(ole::CF_HDROP, &build_cf_hdrop_bytes(&[path]))?;
    let src = Box::into_raw(Box::new(DropSource {
        vtable: &SOURCE,
        refs: AtomicU32::new(1),
    }));
    let mut effect = 0;
    let hr = unsafe {
        let status = ole::DoDragDrop(data.0, src.cast(), ole::DROPEFFECT_COPY, &mut effect);
        release(src);
        status
    };
    file.set_modified(SystemTime::now())?;
    if hr < 0 {
        return Err(io::Error::other("目标拒绝拖放，请复制或另存为"));
    }
    Ok(())
}
#[test]
fn shell_data_object_accepts_all_three_copy_formats() {
    unsafe { assert!(ole::OleInitialize(null()) >= 0) }
    let f = RgbaFrame::new(1, 1, 96, 96, vec![1, 2, 3, 255]).unwrap();
    let data = Data::new().unwrap();
    data.add(ole::CF_DIBV5, &build_dibv5_bytes(&f)).unwrap();
    data.add(png_format(), &encode_png_bytes(&f).unwrap())
        .unwrap();
    data.add(
        ole::CF_HDROP,
        &build_cf_hdrop_bytes(&[std::env::current_exe().unwrap()]),
    )
    .unwrap();
    drop(data);
    unsafe { ole::OleUninitialize() }
}
