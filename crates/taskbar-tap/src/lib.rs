//! Runs inside `explorer.exe` and makes the taskbar background transparent.
//!
//! It changes one property (opacity) on two shapes and puts the original value
//! back when the lite-shell process ends for any reason, including a crash.
//!
//! Panics must never leave this DLL, so every function that Windows calls goes
//! through [`guard`].

#![allow(linker_messages)] // COM looks the exports up by name

#[cfg(all(panic = "abort", not(debug_assertions)))]
compile_error!("build taskbar-tap with --profile release-tap");

mod diagnostics;
mod session;
mod trace;
#[allow(clippy::all, non_snake_case, non_camel_case_types, non_upper_case_globals, dead_code)]
mod xaml;

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_NOTIMPL, E_POINTER, E_UNEXPECTED, HMODULE,
    S_FALSE,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_PIN, GetModuleHandleExW,
};
use windows::Win32::System::Ole::{IObjectWithSite, IObjectWithSite_Impl};
use windows::core::{
    BOOL, Error, GUID, HRESULT, IUnknown, Interface, PCWSTR, Ref, Result, implement,
};

/// Must match the injector.
const CLSID_TAP: GUID = GUID::from_u128(0x7d5e1c52_6b0f_4c39_9a57_2f0e8c4b9d13);

/// Turns a panic into an ordinary error.
fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(Error::from_hresult(E_UNEXPECTED)))
}

/// # Safety
/// Called by COM with valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    class: *const GUID,
    iid: *const GUID,
    object: *mut *mut c_void,
) -> HRESULT {
    guard(|| unsafe {
        if class.is_null() || iid.is_null() || object.is_null() {
            return Err(E_POINTER.into());
        }
        if *class != CLSID_TAP {
            return Err(CLASS_E_CLASSNOTAVAILABLE.into());
        }
        let factory: IClassFactory = Factory.into();
        factory.query(iid, object).ok()
    })
    .into()
}

/// Never: our code may still be running on Explorer's threads.
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        object: *mut *mut c_void,
    ) -> Result<()> {
        guard(|| unsafe {
            if !outer.is_null() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            let site: IObjectWithSite = Site.into();
            site.query(iid, object).ok()
        })
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

/// Keeps this DLL loaded for good, whatever happens to its reference count.
fn pin() -> Result<()> {
    let mut module = HMODULE::default();
    let inside = PCWSTR(pin as *const () as *const u16);
    let flags = GET_MODULE_HANDLE_EX_FLAG_PIN | GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS;
    unsafe { GetModuleHandleExW(flags, inside, &mut module) }
}

/// XAML creates this and hands it the diagnostics interface.
#[implement(IObjectWithSite)]
struct Site;

impl IObjectWithSite_Impl for Site_Impl {
    fn SetSite(&self, site: Ref<IUnknown>) -> Result<()> {
        guard(|| match site.as_ref() {
            Some(site) => {
                pin()?;
                session::start(site.cast()?)
            }
            None => Ok(()),
        })
    }

    fn GetSite(&self, _iid: *const GUID, _site: *mut *mut c_void) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}
