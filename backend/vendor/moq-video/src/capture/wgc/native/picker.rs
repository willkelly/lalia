//! The system picker needs an owner window and a thread that pumps messages.
//! Nothing enumerated by name or number can stand in for the returned item.
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;

use tokio::sync::oneshot;
use windows::Graphics::Capture::{GraphicsCaptureItem, GraphicsCapturePicker};
use windows::Win32::Foundation::{E_ABORT, ERROR_CANCELLED, HANDLE, HWND, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent};
use windows::Win32::System::WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::Shell::IInitializeWithWindow;
use windows::Win32::UI::WindowsAndMessaging::{
	CW_USEDEFAULT, CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, MWMO_INPUTAVAILABLE,
	MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage, WM_QUIT, WS_OVERLAPPED,
};
use windows::core::{Error as WinError, Interface, Result as WinResult, w};

use super::{Error, error, join_mta};

/// Ask for one screen or window. `None` means the user cancelled. Dropping
/// this future wakes the picker thread even when no messages are arriving.
pub async fn pick() -> Result<Option<GraphicsCaptureItem>, Error> {
	join_mta()?;
	// SAFETY: a fresh, unnamed event. OwnedHandle takes the sole owning reference.
	let event = unsafe { CreateEventW(None, true, false, None) }.map_err(|e| error("create picker event", e))?;
	let event = Arc::new(unsafe { OwnedHandle::from_raw_handle(event.0) });
	let _cancel = Wake(event.clone());
	let (send, answer) = oneshot::channel();
	std::thread::Builder::new()
		.name("moq-wgc-picker".into())
		.spawn(move || {
			let _ = send.send(ask(event));
		})
		.map_err(|e| Error::codec(anyhow::anyhow!("start WGC picker: {e}")))?;
	answer
		.await
		.map_err(|_| Error::SourceUnavailable("WGC picker thread stopped".into()))?
		.map_err(|e| error("pick a screen or window", e))
}

struct Wake(Arc<OwnedHandle>);

impl Drop for Wake {
	fn drop(&mut self) {
		// SAFETY: the Arc keeps the event alive through this call.
		let _ = unsafe { SetEvent(HANDLE(self.0.as_raw_handle())) };
	}
}

fn ask(event: Arc<OwnedHandle>) -> WinResult<Option<GraphicsCaptureItem>> {
	// SAFETY: this is a new thread. The owner is a hidden top-level window
	// of a system class, created and destroyed here before leaving the STA.
	unsafe {
		RoInitialize(RO_INIT_SINGLETHREADED)?;
		let owner = CreateWindowExW(
			Default::default(),
			w!("STATIC"),
			w!("Lalia"),
			WS_OVERLAPPED,
			CW_USEDEFAULT,
			CW_USEDEFAULT,
			CW_USEDEFAULT,
			CW_USEDEFAULT,
			None,
			None,
			None,
			None,
		);
		let result = owner.and_then(|owner| {
			let result = dialog(owner, event);
			let _ = DestroyWindow(owner);
			result
		});
		RoUninitialize();
		result
	}
}

fn dialog(owner: HWND, event: Arc<OwnedHandle>) -> WinResult<Option<GraphicsCaptureItem>> {
	let picker = GraphicsCapturePicker::new()?;
	// SAFETY: the owner remains alive on this thread throughout the operation.
	unsafe { picker.cast::<IInitializeWithWindow>()?.Initialize(owner)? };
	let operation = picker.PickSingleItemAsync()?;
	let (send, mut answer) = oneshot::channel();
	let ready = Wake(event.clone());
	let waited = operation
		.when(move |result| {
			let _ = send.send(result);
			drop(ready);
		})
		.and_then(|()| pump(&event));
	if let Ok(result) = answer.try_recv() {
		return match result {
			Ok(item) => Ok(Some(item)),
			// Windows returns S_OK + null on dismissal. The projection
			// represents a null interface with Error::empty().
			Err(e) if e.code().is_ok() || e.code() == E_ABORT || e.code() == ERROR_CANCELLED.to_hresult() => Ok(None),
			Err(e) => Err(e),
		};
	}
	let _ = operation.Cancel();
	waited.map(|()| None)
}

fn pump(event: &OwnedHandle) -> WinResult<()> {
	let handles = [HANDLE(event.as_raw_handle())];
	let mut msg = MSG::default();
	// SAFETY: the one handle stays alive. Only dispatch messages removed
	// from this thread's queue; check the event before taking another.
	unsafe {
		loop {
			match MsgWaitForMultipleObjectsEx(Some(&handles), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE) {
				WAIT_FAILED => return Err(WinError::from_thread()),
				WAIT_OBJECT_0 => return Ok(()),
				_ => {}
			}
			if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
				if msg.message == WM_QUIT {
					return Ok(());
				}
				let _ = TranslateMessage(&msg);
				DispatchMessageW(&msg);
			}
		}
	}
}
