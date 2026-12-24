//! Manual and automatic scheduling dispatch the same worker.
use std::sync::Arc;

use anyhow::Result;

impl crate::sync::Node {
    pub fn accept_link(self: &Arc<Self>, socket: Arc<dyn crate::link_io::Socket>) {
        crate::device_links::accept_link(self, socket);
    }

    pub async fn manual(setup: crate::sync::Setup) -> Result<Arc<Self>> {
        Self::launch(setup).await
    }

    /// Select a class or use the automatic driver's next due class.
    pub async fn step_due(&self, class: Option<crate::sync::Class>) -> Result<bool> {
        self.dispatch(class).await.map(|(ran, _)| ran.is_some())
    }

    /// The same for the next due class, and which one that was.
    pub async fn turn(&self) -> Result<Option<crate::sync::Class>> {
        self.dispatch(None).await.map(|(ran, _)| ran)
    }
}
