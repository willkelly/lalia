//! A separate connection for reads that would keep a writer waiting.
//! Each turn sees one state of the file, including the keys of that state.
use std::path::PathBuf;

use anyhow::{Context, Result};
use lalia_proto::chat::AuthorId;
use lalia_proto::ids::NetworkId;
use rusqlite::OpenFlags;

use crate::db::{Connection, Transaction};
use crate::{CoreStore, FeatureRegistry};

pub(crate) struct Source {
    path: PathBuf,
    pub(crate) registry: FeatureRegistry,
    pub(crate) local_author: Option<AuthorId>,
    pub(crate) sync: crate::sync::State,
    pub(crate) view_version: u32,
    pub(crate) network: NetworkId,
}

pub(crate) struct Reader {
    pub(crate) db: Connection,
    of: Source,
    /// The state of the file whose keys are held.
    keys_of: Option<i64>,
}

impl CoreStore {
    pub(crate) fn read_source(&self, network: NetworkId) -> Result<Source> {
        let path = self.conn.raw().path().filter(|path| !path.is_empty());
        Ok(Source {
            path: path.context("a store without a file")?.into(),
            registry: self.registry.clone(),
            local_author: self.local_author(),
            sync: self.sync.clone(),
            view_version: self.view_version(),
            network,
        })
    }
}

impl Source {
    pub(crate) fn open(self) -> Result<Reader> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::new(rusqlite::Connection::open_with_flags(&self.path, flags)?);
        Ok(Reader {
            db,
            of: self,
            keys_of: None,
        })
    }
}

impl Reader {
    pub(crate) fn is_unreadable(&self) -> bool {
        self.db.health.is_bad()
    }

    pub(crate) fn snapshot(&mut self) -> Result<(&Source, Transaction<'_>)> {
        let Self { db, of, keys_of } = self;
        let tx = db.transaction()?;
        // Keys come while it reads. One that is missing beside its message
        // would mean that the store is damaged.
        let saved = Some(tx.query_row("PRAGMA data_version", [], |r| r.get(0))?);
        if *keys_of != saved {
            let book = crate::store::key_book(&tx)?;
            tx.keys.unlock(of.network, &book);
            *keys_of = saved;
        }
        Ok((of, tx))
    }
}
