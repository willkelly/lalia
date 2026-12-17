//! A complete directory selection for a single subscription. No partial
//! result escapes a failed walk. Keep the verified page bytes, including
//! optional extensions; a subtree need not qualify as a standalone root.
use super::*;

/// Short-lived work for one reconciliation. Retains the exact connection
/// and private pages until dropped. Never persist it as a follow.
pub struct Selection {
    reader: Reader,
    prefix: String,
    directory: Link,
    dir: Generation,
}

impl Selection {
    pub fn origin(&self) -> iroh::EndpointId {
        self.reader.connection.remote_id()
    }

    pub fn revision(&self) -> Id {
        self.reader.revision
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    pub fn directory(&self) -> Link {
        self.directory
    }

    /// The driver must retire the grant on any change of connection,
    /// announced revision or permission, even if the origin stays online.
    /// Match the live target as well before committing local changes.
    pub fn check(&self, origin: iroh::EndpointId, revision: Id, prefix: &str) -> io::Result<()> {
        if origin != self.origin() || revision != self.revision() || prefix != self.prefix {
            return Err(ErrorKind::StaleNetworkFileHandle.into());
        }
        self.reader.check()
    }

    /// Replay on a blocking worker. Paths are relative to the selected
    /// directory. Check the grant again at the point of publication.
    pub fn entries(&self) -> impl Iterator<Item = io::Result<Entry>> + '_ {
        let mut rows = self.dir.entries(self.directory);
        let mut finished = false;
        std::iter::from_fn(move || {
            if finished {
                return None;
            }
            let result = self.reader.check().and_then(|_| {
                let row = rows.next().transpose()?;
                self.reader.check()?;
                Ok(row)
            });
            finished = !matches!(result, Ok(Some(_)));
            result.transpose()
        })
    }
}

impl Reader {
    /// Verify every row below `prefix` before making the selection available
    /// for reconciliation. An absent or replaced directory is not empty.
    /// The caller supplies the open profile and an index budget
    /// separate from the space reserved for actual downloads.
    pub async fn select_directory(
        mut self,
        profile: &Profile,
        prefix: &str,
        mut budget: u64,
    ) -> io::Result<Selection> {
        self.check()?;
        let directory = if prefix.is_empty() {
            self.root.directory
        } else {
            match self.resolve(prefix, None).await? {
                Step::Found(Child::Directory(_, link)) => link,
                Step::Found(Child::File(_)) => return Err(ErrorKind::NotADirectory.into()),
                Step::Absent => return Err(ErrorKind::NotFound.into()),
                _ => return Err(ErrorKind::InvalidData.into()),
            }
        };
        // This cache now contains only pages written into this selection.
        self.cache.clear();
        let parent = profile.path().to_owned();
        let mut stage = tokio::task::spawn_blocking(move || Stage::new(&parent, None)).await??;
        let mut path = prefix.to_owned();
        let mut stack = vec![Directory::new(directory, path.len())];
        let mut remaining = directory.files;
        while let Some(dir) = stack.last_mut() {
            self.check()?;
            path.truncate(dir.prefix_len);
            if let Some(row) = dir.rows.next() {
                match row {
                    Child::File(_) => {
                        remaining = remaining.checked_sub(1).ok_or(ErrorKind::InvalidData)?;
                    }
                    Child::Directory(name, child) => {
                        if !path.is_empty() {
                            path.push('/');
                        }
                        path.push_str(&name);
                        stack.push(Directory::new(child, path.len()));
                    }
                }
                continue;
            }
            if dir.next == dir.link.count {
                stack.pop();
                continue;
            }
            // Descend by immediate row, not recursive file count. Each
            // verified page recomputes its committed totals and depth.
            tokio::task::consume_budget().await;
            let mut request = dir.link.directory();
            let mut offset = dir.next;
            loop {
                self.check()?;
                let link = request.link();
                let hash = link.hash;
                let hit = self.cache.iter().position(|(id, _)| *id == hash);
                let mut bytes = if let Some(i) = hit {
                    self.cache.remove(i).unwrap().1
                } else {
                    self.uncached(hash, &path, Some(dir.next)).await?
                };
                let page = request.verify(&bytes).map_err(invalid)?.page;
                if hit.is_none() {
                    // Charge at least one disk block and directory overhead,
                    // even for a previously evicted page of a repeated tree.
                    let cost = (bytes.len() as u64).next_multiple_of(4096) + 4096;
                    budget = budget.checked_sub(cost).ok_or(ErrorKind::StorageFull)?;
                    (stage, bytes) = tokio::task::spawn_blocking(move || {
                        stage.put(link, &bytes)?;
                        Ok::<_, io::Error>((stage, bytes))
                    })
                    .await??;
                }
                self.remember(hash, bytes);
                match page {
                    Page::Branch(branch) => {
                        (request, offset) = branch.at(offset).ok_or(ErrorKind::InvalidData)?;
                    }
                    Page::Leaf(rows) => {
                        dir.accept(offset, rows)?;
                        break;
                    }
                }
            }
        }
        if remaining != 0 {
            return Err(ErrorKind::InvalidData.into());
        }
        self.cache.clear();
        self.check()?;
        Ok(Selection {
            reader: self,
            prefix: prefix.to_owned(),
            directory,
            dir: stage.dir,
        })
    }
}
