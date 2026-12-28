//! One session lasts until lite-shell says stop, or its process ends.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::ThreadId;

use windows::Win32::Foundation::{CloseHandle, E_OUTOFMEMORY, E_POINTER, HANDLE};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::*;
use windows::core::{BSTR, HSTRING, IInspectable, Interface, Result, implement};
use windows_core::HRESULT;

use crate::diagnostics::*;
use crate::guard;
use crate::trace::trace;
use crate::xaml::{
    CoreDispatcher, CoreDispatcherPriority, DependencyObject, DispatchedHandler, ICoreDispatcher,
    IDependencyObject, IUIElement, VisualTreeHelper,
};

const SHAPE: &str = "Windows.UI.Xaml.Shapes.Rectangle";
const TARGETS: [&str; 2] = ["BackgroundFill", "BackgroundStroke"];
/// How far up from the shape to look for the taskbar element that owns it.
const MAX_DEPTH: usize = 8;

/// For interfaces that are safe to call from any thread.
struct Agile<T>(T);
unsafe impl<T> Send for Agile<T> {}
unsafe impl<T> Sync for Agile<T> {}

struct Hidden {
    /// Which session must put it back. A new session takes over what an older
    /// one has not restored yet.
    session: u32,
    handle: InstanceHandle,
    element: IUIElement,
    original: f64,
}

thread_local! {
    /// XAML objects belong to one thread, so each UI thread keeps its own list.
    ///
    /// Never freed: at thread exit, XAML may already be gone.
    static HIDDEN: ManuallyDrop<RefCell<Vec<Hidden>>> =
        const { ManuallyDrop::new(RefCell::new(Vec::new())) };
}

type UiThread = (ThreadId, Agile<CoreDispatcher>);

struct Shared {
    session: u32,
    found: AtomicU32,
    /// The UI threads with hidden elements. `None` once the session is ending,
    /// after which nothing more may be hidden.
    threads: Mutex<Option<Vec<UiThread>>>,
}

/// Returns at once. Subscribing from the thread that calls us can deadlock it.
pub fn start(diagnostics: IXamlDiagnostics) -> Result<()> {
    let diagnostics = Agile(diagnostics);
    std::thread::Builder::new()
        .name("lite-shell-tap".into())
        .spawn(move || {
            let diagnostics = diagnostics;
            let _ = guard(|| unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
                let result = run(diagnostics.0);
                trace!("session ended: {result:?}");
                CoUninitialize();
                result
            });
        })
        .map(drop)
        .map_err(|_| E_OUTOFMEMORY.into())
}

unsafe fn run(diagnostics: IXamlDiagnostics) -> Result<()> {
    unsafe {
        let mut data = BSTR::new();
        diagnostics.GetInitializationData(&mut data).ok()?;
        let data = String::from_utf16_lossy(&data);
        trace!("session data: {data}");
        // "<process id>;<event that reports success>;<event that ends this>"
        let mut parts = data.split(';');
        let mut part = || parts.next().unwrap_or_default();
        let (process, ready, stop) = (part(), part(), part());
        // Without an owner to wait for we could never restore, so change nothing.
        let owner = Owned(OpenProcess(PROCESS_SYNCHRONIZE, false, process.parse().unwrap_or(0))?);
        let stop = Owned(OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(stop))?);

        let service: IVisualTreeService = diagnostics.cast()?;
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let shared = Arc::new(Shared {
            session: COUNT.fetch_add(1, Ordering::Relaxed),
            found: AtomicU32::new(0),
            threads: Mutex::new(Some(Vec::new())),
        });
        let callback: IVisualTreeServiceCallback2 =
            Callback { diagnostics: Agile(diagnostics), shared: shared.clone() }.into();
        // Reports every existing element before it returns, then later changes.
        let subscribed = service.AdviseVisualTreeChange(callback.as_raw()).ok();
        trace!("{subscribed:?}, {} shapes found", shared.found.load(Ordering::SeqCst));

        if subscribed.is_ok() {
            if shared.found.load(Ordering::SeqCst) > 0
                && let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(ready))
            {
                let _ = SetEvent(Owned(event).0);
            }
            WaitForMultipleObjects(&[owner.0, stop.0], false, INFINITE);
        }

        // Also after a failure: some elements may have been reported before it.
        restore(&shared);
        service.UnadviseVisualTreeChange(callback.as_raw()).ok().and(subscribed)
    }
}

/// The taskbar is never transparent by itself. If it is, another build of this
/// DLL has not restored it yet, and taking over its 0 would keep it that way
/// for good.
fn original(opacity: f64) -> f64 {
    if opacity > 0.0 { opacity } else { 1.0 }
}

struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Puts every original opacity back, on the thread that owns the elements.
fn restore(shared: &Shared) {
    let threads = shared.threads.lock().unwrap_or_else(PoisonError::into_inner).take();
    let session = shared.session;
    for (_, dispatcher) in threads.into_iter().flatten() {
        let handler = DispatchedHandler::new(move || {
            let _ = guard(|| {
                // Taken out first: changing an element could call back into us.
                let mine: Vec<Hidden> = HIDDEN.with(|list| {
                    list.borrow_mut().extract_if(.., |h| h.session == session).collect()
                });
                for hidden in mine {
                    let _ = hidden.element.SetOpacity(hidden.original);
                }
                Ok(())
            });
        });
        if let Ok(dispatcher) = dispatcher.0.cast::<ICoreDispatcher>() {
            let _ = dispatcher.RunAsync(CoreDispatcherPriority::High, &handler);
        }
    }
}

#[implement(IVisualTreeServiceCallback2)]
struct Callback {
    diagnostics: Agile<IXamlDiagnostics>,
    shared: Arc<Shared>,
}

impl IVisualTreeServiceCallback_Impl for Callback_Impl {
    /// Runs on the UI thread that owns the element.
    unsafe fn OnVisualTreeChange(
        &self,
        relation: ParentChildRelation,
        element: VisualElement,
        mutation: i32,
    ) -> HRESULT {
        trace!(
            "{mutation} {:x} in {:x} {} '{}'",
            element.handle,
            relation.parent,
            element.type_name.text(),
            element.name.text()
        );
        let result = guard(|| {
            if mutation != MUTATION_ADD {
                let gone: Vec<Hidden> = HIDDEN.with(|list| {
                    list.borrow_mut().extract_if(.., |h| h.handle == element.handle).collect()
                });
                drop(gone);
            } else if element.type_name.equals(SHAPE)
                && TARGETS.iter().any(|name| element.name.equals(name))
            {
                self.hide(relation, element.handle)?;
            }
            Ok(())
        });
        if let Err(_error) = result {
            trace!("  failed: {_error:?}");
        }
        // Always success: an error would end the subscription.
        HRESULT(0)
    }
}

impl IVisualTreeServiceCallback2_Impl for Callback_Impl {
    unsafe fn OnElementStateChanged(&self, _: InstanceHandle, _: i32, _: *const u16) -> HRESULT {
        HRESULT(0)
    }
}

impl Callback {
    fn hide(&self, relation: ParentChildRelation, handle: InstanceHandle) -> Result<()> {
        // Other XAML in Explorer could use the same names, so check the owner.
        if !self.in_taskbar(relation.parent)? {
            return Ok(());
        }
        let object = self.object(handle)?;
        let element: IUIElement = object.cast()?;
        let original = original(element.Opacity()?);
        let dispatcher = object.cast::<IDependencyObject>()?.Dispatcher()?;

        // Register this thread before changing anything on it. `restore` runs
        // here too, so it cannot come between the steps below.
        {
            let mut threads = self.shared.threads.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(threads) = threads.as_mut() else { return Ok(()) };
            let current = std::thread::current().id();
            if !threads.iter().any(|(id, _)| *id == current) {
                threads.push((current, Agile(dispatcher)));
            }
        }
        let session = self.shared.session;
        HIDDEN.with(|list| {
            let mut list = list.borrow_mut();
            match list.iter_mut().find(|h| h.handle == handle) {
                // Its opacity is already 0, so keep the original from then.
                Some(hidden) => hidden.session = session,
                None => list.push(Hidden { session, handle, element: element.clone(), original }),
            }
        });
        element.SetOpacity(0.0)?;
        self.shared.found.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn object(&self, handle: InstanceHandle) -> Result<IInspectable> {
        let mut raw: *mut c_void = std::ptr::null_mut();
        unsafe {
            self.diagnostics.0.GetIInspectableFromHandle(handle, &mut raw).ok()?;
            if raw.is_null() {
                return Err(E_POINTER.into());
            }
            Ok(IInspectable::from_raw(raw))
        }
    }

    fn in_taskbar(&self, parent: InstanceHandle) -> Result<bool> {
        let mut current: DependencyObject = self.object(parent)?.cast()?;
        for _ in 0..MAX_DEPTH {
            let class = current.cast::<IInspectable>()?.GetRuntimeClassName()?;
            if String::from_utf16_lossy(&class).starts_with("Taskbar.") {
                return Ok(true);
            }
            match VisualTreeHelper::GetParent(&current) {
                Ok(next) => current = next,
                Err(_) => break,
            }
        }
        Ok(false)
    }
}
