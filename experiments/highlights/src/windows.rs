//! The desktop launcher creates the job and the AppContainer before the
//! first instruction. Refuse direct execution outside an AppContainer.
use win_custody::{Process, ProcessAccess};

pub fn enter() -> Result<(), Box<dyn std::error::Error>> {
    let worker = Process::open(std::process::id(), ProcessAccess::QueryLimited)?;
    if !worker.is_app_container()? {
        return Err("worker requires an AppContainer".into());
    }
    Ok(())
}
