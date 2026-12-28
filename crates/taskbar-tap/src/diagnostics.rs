//! The parts of `xamlOM.h` we use. Not in the `windows` crate.
//!
//! Method order is the binary contract. Trailing methods we never call are
//! left out, which is safe because we only consume these interfaces.

#![allow(non_snake_case)] // names follow the header

use std::ffi::c_void;

use windows::core::{BSTR, HRESULT, IUnknown, interface};

pub type InstanceHandle = u64;

pub const MUTATION_ADD: i32 = 0;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ParentChildRelation {
    pub parent: InstanceHandle,
    pub child: InstanceHandle,
    pub child_index: u32,
}

/// Borrowed string: the caller frees it.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct BorrowedBstr(*const u16);

impl BorrowedBstr {
    /// For tracing only.
    #[cfg(feature = "trace")]
    pub fn text(&self) -> String {
        if self.0.is_null() {
            return String::new();
        }
        unsafe {
            let bytes = *(self.0 as *const u32).sub(1);
            String::from_utf16_lossy(std::slice::from_raw_parts(self.0, bytes as usize / 2))
        }
    }

    pub fn equals(&self, text: &str) -> bool {
        if self.0.is_null() {
            return text.is_empty();
        }
        // A BSTR stores its length in bytes just before the text.
        let units = unsafe {
            let bytes = *(self.0 as *const u32).sub(1);
            std::slice::from_raw_parts(self.0, bytes as usize / 2)
        };
        units.iter().copied().eq(text.encode_utf16())
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SourceInfo {
    file_name: BorrowedBstr,
    line: u32,
    column: u32,
    position: u32,
    hash: BorrowedBstr,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VisualElement {
    pub handle: InstanceHandle,
    source: SourceInfo,
    pub type_name: BorrowedBstr,
    pub name: BorrowedBstr,
    child_count: u32,
}

const _: () = assert!(size_of::<ParentChildRelation>() == 24);
const _: () = assert!(size_of::<VisualElement>() == 64);

#[interface("AA7A8931-80E4-4FEC-8F3B-553F87B4966E")]
pub unsafe trait IVisualTreeServiceCallback: IUnknown {
    pub fn OnVisualTreeChange(
        &self,
        relation: ParentChildRelation,
        element: VisualElement,
        mutation: i32,
    ) -> HRESULT;
}

#[interface("BAD9EB88-AE77-4397-B948-5FA2DB0A19EA")]
pub unsafe trait IVisualTreeServiceCallback2: IVisualTreeServiceCallback {
    pub fn OnElementStateChanged(
        &self,
        element: InstanceHandle,
        state: i32,
        context: *const u16,
    ) -> HRESULT;
}

#[interface("A593B11A-D17F-48BB-8F66-83910731C8A5")]
pub unsafe trait IVisualTreeService: IUnknown {
    pub fn AdviseVisualTreeChange(&self, callback: *mut c_void) -> HRESULT;
    pub fn UnadviseVisualTreeChange(&self, callback: *mut c_void) -> HRESULT;
}

#[interface("18C9E2B6-3F43-4116-9F2B-FF935D7770D2")]
pub unsafe trait IXamlDiagnostics: IUnknown {
    pub fn GetDispatcher(&self, dispatcher: *mut *mut c_void) -> HRESULT;
    pub fn GetUiLayer(&self, layer: *mut *mut c_void) -> HRESULT;
    pub fn GetApplication(&self, application: *mut *mut c_void) -> HRESULT;
    pub fn GetIInspectableFromHandle(
        &self,
        handle: InstanceHandle,
        instance: *mut *mut c_void,
    ) -> HRESULT;
    pub fn GetHandleFromIInspectable(
        &self,
        instance: *mut c_void,
        handle: *mut InstanceHandle,
    ) -> HRESULT;
    pub fn HitTest(
        &self,
        rect: windows::Win32::Foundation::RECT,
        count: *mut u32,
        handles: *mut *mut InstanceHandle,
    ) -> HRESULT;
    pub fn RegisterInstance(&self, instance: *mut c_void, handle: *mut InstanceHandle) -> HRESULT;
    pub fn GetInitializationData(&self, data: *mut BSTR) -> HRESULT;
}
