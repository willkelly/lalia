//! Resolve one named entry or one window of a directory. Client and
//! publisher follow the same route, starting at a verified live root.
//! Neither a page hash nor a detached directory link is a starting point.
use super::{Child, Error, Link, Page, Request, Root, component};
use Error::InvalidListing;

/// A route consumes one verified page at a time without retaining ancestors.
/// Use `request` to consult the local cache or request the next page.
#[derive(Debug)]
pub struct Route<'a> {
    request: Request,
    remaining: &'a str,
    directory: Link,
    offset: Option<u64>,
    start: u64,
}

#[derive(Debug)]
pub enum Step<'a> {
    Next(Route<'a>),
    /// One immediate child of the requested path's parent.
    Found(Child),
    /// A leaf of the requested directory. `start` is the first row's
    /// zero-based position in that directory, not in its radix branch.
    Rows {
        directory: Link,
        start: u64,
        rows: Vec<Child>,
    },
    /// Only a verified absence. A missing page is an error, never `Absent`.
    Absent,
}

impl Root {
    /// `offset = None` looks up a named entry. With an offset, `path`
    /// names a directory (empty for the root) and the offset selects a
    /// row in its immediate children, ordered by UTF-8 bytes.
    pub fn route<'a>(&self, path: &'a str, offset: Option<u64>) -> Result<Route<'a>, Error> {
        self.check()?;
        let max = usize::from(self.directory.depth) + usize::from(offset.is_none());
        if path.is_empty() {
            if offset.is_none() {
                return Err(InvalidListing);
            }
        } else if !path
            .split('/')
            .enumerate()
            .all(|(i, part)| i < max && component(part))
        {
            return Err(InvalidListing);
        }
        if offset.is_some_and(|i| i >= self.directory.files) {
            return Err(InvalidListing);
        }
        Ok(Route {
            request: self.directory.directory(),
            remaining: path,
            directory: self.directory,
            offset,
            start: 0,
        })
    }
}

impl<'a> Route<'a> {
    pub fn request(&self) -> &Request {
        &self.request
    }

    pub fn advance(mut self, bytes: &[u8]) -> Result<Step<'a>, Error> {
        let page = self.request.verify(bytes)?.page;
        if self.remaining.is_empty() {
            let offset = self.offset.ok_or(InvalidListing)?;
            if offset >= self.request.link().count {
                return Err(InvalidListing);
            }
            return match page {
                Page::Branch(branch) => {
                    let (next, relative) = branch.at(offset).ok_or(InvalidListing)?;
                    self.request = next;
                    self.start += offset - relative;
                    self.offset = Some(relative);
                    Ok(Step::Next(self))
                }
                Page::Leaf(rows) => Ok(Step::Rows {
                    directory: self.directory,
                    start: self.start,
                    rows,
                }),
            };
        }
        let (name, rest) = self
            .remaining
            .split_once('/')
            .unwrap_or((self.remaining, ""));
        match page {
            Page::Branch(branch) => {
                let Some(next) = branch.find(name) else {
                    return Ok(Step::Absent);
                };
                self.request = next;
            }
            Page::Leaf(mut rows) => {
                let Ok(i) = rows.binary_search_by(|row| row.name().cmp(name)) else {
                    return Ok(Step::Absent);
                };
                let row = rows.swap_remove(i);
                if rest.is_empty() && self.offset.is_none() {
                    return Ok(Step::Found(row));
                }
                let Child::Directory(_, directory) = row else {
                    return Ok(Step::Absent);
                };
                self.directory = directory;
                self.remaining = rest;
                self.request = directory.directory();
            }
        }
        Ok(Step::Next(self))
    }
}
