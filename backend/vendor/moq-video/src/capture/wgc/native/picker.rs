//! The system picker needs an owner window and a thread that pumps messages.
//! Nothing enumerated by name or number can stand in for the returned item.
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::oneshot;
use windows::Graphics::Capture::{GraphicsCaptureItem, GraphicsCapturePicker};
use windows::Win32::Foundation::{E_ABORT, E_INVALIDARG, ERROR_CANCELLED, HANDLE, HWND, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
	CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent};
use windows::Win32::System::WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::Shell::IInitializeWithWindow;
use windows::Win32::UI::WindowsAndMessaging::{
	DispatchMessageW, GA_ROOT, GetAncestor, GetWindowThreadProcessId, IsWindow, IsWindowVisible, MSG, MWMO_INPUTAVAILABLE,
	MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage, WM_QUIT,
};
use windows::core::{Error as WinError, Interface, Result as WinResult};

use super::{Error, error, join_mta};

/// Ask for one screen or window. `None` means the user cancelled. Dropping
/// this future wakes the picker thread even when no messages are arriving.
pub async fn pick(owner: Option<(u32, usize)>) -> Result<Option<GraphicsCaptureItem>, Error> {
	join_mta()?;
	// SAFETY: a fresh, unnamed event. OwnedHandle takes the sole owning reference.
	let event = unsafe { CreateEventW(None, true, false, None) }.map_err(|e| error("create picker event", e))?;
	let event = Arc::new(unsafe { OwnedHandle::from_raw_handle(event.0) });
	let _cancel = Wake(event.clone());
	let (send, answer) = oneshot::channel();
	std::thread::Builder::new()
		.name("moq-wgc-picker".into())
		.spawn(move || {
			let start = Instant::now();
			let result = ask(owner, event);
			let hr = result.as_ref().err().map_or(0, |e| e.code().0 as u32);
			let item = u8::from(matches!(result, Ok(Some(_))));
			eprintln!("picker {hr} {} {item}", start.elapsed().as_millis());
			let _ = send.send(result);
		})
		.map_err(|e| Error::codec(anyhow::anyhow!("start WGC picker: {e}")))?;
	answer
		.await
		.map_err(|_| Error::SourceUnavailable("WGC picker thread stopped".into()))?
		.or_else(|e| {
			if e.code() == E_ABORT || e.code() == ERROR_CANCELLED.to_hresult() {
				Ok(None)
			} else {
				Err(error("pick a screen or window", e))
			}
		})
}

struct Wake(Arc<OwnedHandle>);

impl Drop for Wake {
	fn drop(&mut self) {
		// SAFETY: the Arc keeps the event alive through this call.
		let _ = unsafe { SetEvent(HANDLE(self.0.as_raw_handle())) };
	}
}

fn parent() -> WinResult<u32> {
	// SAFETY: the snapshot guard closes its handle. Only read the process
	// numbers, looking for this helper's own entry.
	unsafe {
		let snapshot = super::Process(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?);
		let mut entry = PROCESSENTRY32W {
			dwSize: size_of::<PROCESSENTRY32W>() as u32,
			..Default::default()
		};
		Process32FirstW(snapshot.0, &mut entry)?;
		while entry.th32ProcessID != std::process::id() {
			Process32NextW(snapshot.0, &mut entry)?;
		}
		Ok(entry.th32ParentProcessID)
	}
}

fn ask(owner: Option<(u32, usize)>, event: Arc<OwnedHandle>) -> WinResult<Option<GraphicsCaptureItem>> {
	let (pid, number) = owner.ok_or_else(|| WinError::from(E_INVALIDARG))?;
	if pid == 0 || number == 0 || pid != parent()? {
		return Err(E_INVALIDARG.into());
	}
	let window = HWND(std::ptr::without_provenance_mut(number));
	let mut actual = 0;
	// SAFETY: the window is borrowed from the parent. Recheck the handle
	// and its owner here; never create or destroy a window in the helper.
	unsafe {
		if !IsWindow(Some(window)).as_bool()
			|| !IsWindowVisible(window).as_bool()
			|| GetAncestor(window, GA_ROOT) != window
			|| GetWindowThreadProcessId(window, Some(&mut actual)) == 0
			|| actual != pid
		{
			return Err(E_INVALIDARG.into());
		}
		RoInitialize(RO_INIT_SINGLETHREADED)?;
		let result = dialog(window, event);
		RoUninitialize();
		result
	}
}

fn dialog(owner: HWND, event: Arc<OwnedHandle>) -> WinResult<Option<GraphicsCaptureItem>> {
	let picker = GraphicsCapturePicker::new()?;
	// SAFETY: Initialize borrows the validated HWND, owned by the app.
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
			Err(e) if e.code().is_ok() => Ok(None),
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
