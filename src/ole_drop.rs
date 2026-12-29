//! Native OLE `IDropTarget` implementation for silky drag-and-drop with live hover highlight,
//! tab auto-switching while dragging, and Ctrl-to-copy support.

use std::{
    ffi::c_void,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::atomic::{AtomicU32, Ordering},
};
use windows_sys::{
    core::GUID,
    Win32::{
        Foundation::{HWND, POINT, S_OK},
        UI::Shell::{DragQueryFileW, HDROP},
    },
};

const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
const IID_IDROPTARGET: GUID = GUID::from_u128(0x00000122_0000_0000_c000_000000000046);

const CF_HDROP: u16 = 15;
const DVASPECT_CONTENT: u32 = 1;
const TYMED_HGLOBAL: u32 = 1;

pub const DROPEFFECT_NONE: u32 = 0;
pub const DROPEFFECT_COPY: u32 = 1;
pub const DROPEFFECT_MOVE: u32 = 2;
const MK_CONTROL: u32 = 0x0008;

const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct POINTL {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
struct FORMATETC {
    cf_format: u16,
    ptd: *mut c_void,
    dw_aspect: u32,
    lindex: i32,
    tymed: u32,
}

#[repr(C)]
struct STGMEDIUM {
    tymed: u32,
    h_global: *mut c_void,
    unk_for_release: *mut c_void,
}

#[link(name = "ole32")]
extern "system" {
    pub fn OleInitialize(pv_reserved: *const c_void) -> i32;
    pub fn OleUninitialize();
    fn RegisterDragDrop(hwnd: HWND, p_drop_target: *mut c_void) -> i32;
    fn RevokeDragDrop(hwnd: HWND) -> i32;
    fn ReleaseStgMedium(p_medium: *mut STGMEDIUM);
}

#[repr(C)]
struct IDropTargetVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    drag_enter: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, POINTL, *mut u32) -> i32,
    drag_over: unsafe extern "system" fn(*mut c_void, u32, POINTL, *mut u32) -> i32,
    drag_leave: unsafe extern "system" fn(*mut c_void) -> i32,
    drop: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, POINTL, *mut u32) -> i32,
}

#[repr(C)]
struct FenceDropTarget {
    vtbl: *const IDropTargetVtbl,
    refs: AtomicU32,
    hwnd: usize,
    has_files: bool,
}

static VTBL: IDropTargetVtbl = IDropTargetVtbl {
    query_interface,
    add_ref,
    release,
    drag_enter,
    drag_over,
    drag_leave,
    drop,
};

unsafe fn data_object_vslot(obj: *mut c_void, idx: usize) -> *const c_void {
    *(*(obj as *const *const *const c_void)).add(idx)
}

unsafe fn has_hdrop(data_obj: *mut c_void) -> bool {
    if data_obj.is_null() {
        return false;
    }
    let fmt = FORMATETC {
        cf_format: CF_HDROP,
        ptd: null_mut(),
        dw_aspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL,
    };
    // IDataObject::QueryGetData is vtable slot 5
    let query_get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC) -> i32 =
        std::mem::transmute(data_object_vslot(data_obj, 5));
    query_get_data(data_obj, &fmt) == S_OK
}

unsafe fn extract_paths(data_obj: *mut c_void) -> Vec<PathBuf> {
    if data_obj.is_null() {
        return Vec::new();
    }
    let fmt = FORMATETC {
        cf_format: CF_HDROP,
        ptd: null_mut(),
        dw_aspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL,
    };
    let mut med = STGMEDIUM {
        tymed: 0,
        h_global: null_mut(),
        unk_for_release: null_mut(),
    };
    // IDataObject::GetData is vtable slot 3
    let get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> i32 =
        std::mem::transmute(data_object_vslot(data_obj, 3));
    if get_data(data_obj, &fmt, &mut med) < 0 || med.h_global.is_null() {
        return Vec::new();
    }
    let hdrop = med.h_global as HDROP;
    let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, null_mut(), 0);
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len as usize + 1];
        DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
        out.push(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])));
    }
    ReleaseStgMedium(&mut med);
    out
}

fn desired_effect(grf_key_state: u32, allowed: u32) -> u32 {
    if (grf_key_state & MK_CONTROL) != 0 {
        allowed & DROPEFFECT_COPY
    } else if (allowed & DROPEFFECT_MOVE) != 0 {
        DROPEFFECT_MOVE
    } else if (allowed & DROPEFFECT_COPY) != 0 {
        DROPEFFECT_COPY
    } else {
        DROPEFFECT_NONE
    }
}

unsafe extern "system" fn query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> i32 {
    if ppv.is_null() || riid.is_null() {
        return E_NOINTERFACE;
    }
    let id = &*riid;
    if id.data1 == IID_IUNKNOWN.data1
        && id.data2 == IID_IUNKNOWN.data2
        && id.data3 == IID_IUNKNOWN.data3
        && id.data4 == IID_IUNKNOWN.data4
        || (id.data1 == IID_IDROPTARGET.data1
            && id.data2 == IID_IDROPTARGET.data2
            && id.data3 == IID_IDROPTARGET.data3
            && id.data4 == IID_IDROPTARGET.data4)
    {
        *ppv = this;
        add_ref(this);
        S_OK
    } else {
        *ppv = null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    let me = &*(this as *const FenceDropTarget);
    me.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    let me = &*(this as *const FenceDropTarget);
    let prev = me.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        std::mem::drop(Box::from_raw(this as *mut FenceDropTarget));
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn drag_enter(
    this: *mut c_void,
    p_data_obj: *mut c_void,
    grf_key_state: u32,
    pt: POINTL,
    pdw_effect: *mut u32,
) -> i32 {
    let me = &mut *(this as *mut FenceDropTarget);
    me.has_files = has_hdrop(p_data_obj);
    let allowed = if pdw_effect.is_null() {
        0
    } else {
        *pdw_effect
    };
    let eff = if me.has_files {
        desired_effect(grf_key_state, allowed)
    } else {
        DROPEFFECT_NONE
    };
    if !pdw_effect.is_null() {
        *pdw_effect = eff;
    }
    if eff != DROPEFFECT_NONE {
        crate::fence::on_ole_drag_over(me.hwnd as HWND, POINT { x: pt.x, y: pt.y });
    }
    S_OK
}

unsafe extern "system" fn drag_over(
    this: *mut c_void,
    grf_key_state: u32,
    pt: POINTL,
    pdw_effect: *mut u32,
) -> i32 {
    let me = &*(this as *const FenceDropTarget);
    let allowed = if pdw_effect.is_null() {
        0
    } else {
        *pdw_effect
    };
    let eff = if me.has_files {
        desired_effect(grf_key_state, allowed)
    } else {
        DROPEFFECT_NONE
    };
    if !pdw_effect.is_null() {
        *pdw_effect = eff;
    }
    if eff != DROPEFFECT_NONE {
        crate::fence::on_ole_drag_over(me.hwnd as HWND, POINT { x: pt.x, y: pt.y });
    }
    S_OK
}

unsafe extern "system" fn drag_leave(this: *mut c_void) -> i32 {
    let me = &mut *(this as *mut FenceDropTarget);
    me.has_files = false;
    crate::fence::on_ole_drag_leave(me.hwnd as HWND);
    S_OK
}

unsafe extern "system" fn drop(
    this: *mut c_void,
    p_data_obj: *mut c_void,
    grf_key_state: u32,
    pt: POINTL,
    pdw_effect: *mut u32,
) -> i32 {
    let me = &mut *(this as *mut FenceDropTarget);
    let had_files = me.has_files;
    me.has_files = false;
    let effect = if pdw_effect.is_null() { DROPEFFECT_NONE } else { desired_effect(grf_key_state, *pdw_effect) };
    let copy_mode = effect == DROPEFFECT_COPY;
    let paths = if had_files && effect != DROPEFFECT_NONE {
        extract_paths(p_data_obj)
    } else {
        Vec::new()
    };
    let done = crate::fence::on_ole_drop(me.hwnd as HWND, POINT { x: pt.x, y: pt.y }, paths, copy_mode);
    if !pdw_effect.is_null() {
        // The target already performed the operation. Never ask the source to delete again.
        *pdw_effect = if done { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
    }
    S_OK
}

pub unsafe fn register(hwnd: HWND) {
    let target = Box::new(FenceDropTarget {
        vtbl: &VTBL,
        refs: AtomicU32::new(1),
        hwnd: hwnd as usize,
        has_files: false,
    });
    let raw = Box::into_raw(target) as *mut c_void;
    let _ = RegisterDragDrop(hwnd, raw);
    // RegisterDragDrop AddRefs on success; release our initial ref either way.
    release(raw);
}

pub unsafe fn revoke(hwnd: HWND) {
    let _ = RevokeDragDrop(hwnd);
}

pub unsafe fn init_ole() {
    let _ = OleInitialize(null());
}

pub unsafe fn shutdown_ole() {
    crate::history::clear();
    OleUninitialize();
}


#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ctrl_drag_never_turns_into_a_move() {
        assert_eq!(desired_effect(MK_CONTROL, DROPEFFECT_MOVE), DROPEFFECT_NONE);
        assert_eq!(desired_effect(MK_CONTROL, DROPEFFECT_COPY | DROPEFFECT_MOVE), DROPEFFECT_COPY);
        assert_eq!(desired_effect(0, DROPEFFECT_COPY), DROPEFFECT_COPY);
        assert_eq!(desired_effect(0, DROPEFFECT_COPY | DROPEFFECT_MOVE), DROPEFFECT_MOVE);
    }
}
