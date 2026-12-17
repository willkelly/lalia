//! Content-addressed directories. A leaf holds at most 128 sorted immediate
//! children. Larger sets split on the first differing UTF-8 byte, using 0
//! for the end of a name. Thus there are no unary branches or history-
//! dependent boundaries. An edge can split a code point, never a file name.
//!
//! A descriptor commits to the page, four totals and directory depth.
//! Check every hop, including pages loaded from local storage. A verified
//! page authenticates its links, not the availability or consistency of
//! those subtrees. Finish checking a selection before acting on deletions.
use super::{
    APPROVAL, AUTOMATIC, Entry, Error, FileObject, Id, MAX_DEPTH, SigningKey, TOPIC, Topic,
    Zeroizing, component,
};
use Error::{InvalidListing, Limit};
use std::collections::VecDeque;

mod route;
#[cfg(test)]
mod tests;
pub use route::{Route, Step};

const PAGE: Topic = Topic {
    name: "folders",
    payload_domain: "lalia/folders/page",
};
const LEAF: usize = 128;
// Leaf: tag, then length, name, kind, size and three 32-byte values.
// Branch: tag, length, prefix and at most 256 (byte, descriptor) pairs.
const BASE_PAGE: usize = 1 + LEAF * (1 + 255 + 1 + 8 + 3 * 32);
const MAX_EXTENSIONS: usize = 4096;
pub const MAX_PAGE: usize = BASE_PAGE + 2 + MAX_EXTENSIONS;
const MAX_TOTAL: u64 = i64::MAX as u64;
/// Protocol budget, not a memory allocation target. Keep storage and
/// transfer bounded separately before following a remote tree.
pub const MAX_FILES: u64 = 1 << 24;
pub(super) const PAGED: [u8; 2] = [0x80, 2];

/// A signed commitment to one nonempty directory tree. An empty share
/// always fits the original inline encoding. It is not a withdrawal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Root {
    pub name: String,
    pub directory: Link,
    /// Optional page-scope records following the descriptor. The signed
    /// frame already delimits these records; retain them verbatim.
    pub metadata: Vec<u8>,
}

impl Root {
    fn check(&self) -> Result<(), Error> {
        self.directory.check()?;
        if !component(&self.name)
            || (self.directory.files <= super::MAX_FILES as u64
                && self.directory.paths <= super::MAX_PATH_BYTES as u64)
        {
            return Err(InvalidListing);
        }
        if !self.metadata.is_empty() {
            extensions(&self.metadata, 0)?;
        }
        Ok(())
    }

    fn pack(&self, automatic: bool) -> Result<Vec<u8>, Error> {
        self.check()?;
        let mut out = Vec::with_capacity(4 + 1 + self.name.len() + 65 + self.metadata.len() + 64);
        if automatic {
            out.extend(AUTOMATIC);
        }
        out.extend(PAGED);
        out.push(self.name.len() as u8);
        out.extend(self.name.as_bytes());
        self.directory.write(&mut out);
        out.extend(&self.metadata);
        Ok(out)
    }

    pub(super) fn unpack(mut input: &[u8]) -> Result<Self, Error> {
        let name = str::from_utf8(short(&mut input)?).map_err(|_| InvalidListing)?;
        let directory = Link::read(&mut input)?;
        if input.len() > MAX_EXTENSIONS {
            return Err(Limit);
        }
        let root = Self {
            name: name.into(),
            directory,
            metadata: input.to_vec(),
        };
        root.check()?;
        Ok(root)
    }

    pub fn revision(&self) -> Result<Id, Error> {
        Ok(TOPIC.digest(&self.pack(false)?))
    }

    pub fn approve(
        &self,
        key: &SigningKey,
        genesis: Id,
        endpoint: Id,
        binding: Id,
    ) -> Result<Vec<u8>, Error> {
        APPROVAL
            .sign(key, genesis, endpoint, binding, 0, self.pack(false)?)
            .map_err(|_| Limit)
    }

    // Go through Support::sign so other subscribers receive a withdrawal.
    pub(super) fn sign(
        &self,
        key: &SigningKey,
        genesis: Id,
        endpoint: Id,
        challenge: Id,
        sequence: u64,
        automatic: bool,
    ) -> Result<Vec<u8>, Error> {
        TOPIC
            .sign(
                key,
                genesis,
                endpoint,
                challenge,
                sequence,
                self.pack(automatic)?,
            )
            .map_err(|_| Limit)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Link {
    pub hash: Id,
    /// Immediate children in this range of one directory.
    pub count: u64,
    /// Recursive file count and plaintext bytes.
    pub files: u64,
    pub bytes: u64,
    /// Sum of all relative file path lengths, including slash separators.
    pub paths: u64,
    /// Maximum number of subdirectories on a path to a file. Radix
    /// branches do not consume depth. This bounds paths to 8447 bytes.
    pub depth: u8,
}

impl Link {
    fn check(self) -> Result<Self, Error> {
        if self.files > MAX_FILES || self.bytes > MAX_TOTAL || self.depth > MAX_DEPTH {
            return Err(Limit);
        }
        // Empty directories are omitted. Only an empty root can have no rows.
        let max_path = 255 + 256 * u64::from(self.depth);
        if self.count == 0
            || self.count > self.files
            || self.paths < self.files
            || self.paths > self.files * max_path
            || (self.depth == 0 && self.files != self.count)
        {
            return Err(InvalidListing);
        }
        Ok(self)
    }

    fn write(self, out: &mut Vec<u8>) {
        out.extend(self.hash);
        out.extend(self.count.to_be_bytes());
        out.extend(self.files.to_be_bytes());
        out.extend(self.bytes.to_be_bytes());
        out.extend(self.paths.to_be_bytes());
        out.push(self.depth);
    }

    fn read(input: &mut &[u8]) -> Result<Self, Error> {
        Self {
            hash: take(input)?,
            count: u64::from_be_bytes(take(input)?),
            files: u64::from_be_bytes(take(input)?),
            bytes: u64::from_be_bytes(take(input)?),
            paths: u64::from_be_bytes(take(input)?),
            depth: take::<1>(input)?[0],
        }
        .check()
    }

    /// Start at a directory root, not at a branch within a directory.
    pub fn directory(self) -> Request {
        Request {
            link: self,
            prefix: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Child {
    /// The path is one component, relative to this directory.
    File(Entry),
    Directory(String, Link),
}

impl Child {
    pub fn name(&self) -> &str {
        match self {
            Self::File(e) => &e.path,
            Self::Directory(name, _) => name,
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        let name = self.name();
        out.push(name.len() as u8);
        out.extend(name.as_bytes());
        match self {
            Self::File(e) => {
                out.push(0);
                out.extend(e.file.size.to_be_bytes());
                out.extend(e.digest);
                out.extend(e.file.ciphertext);
                out.extend(e.file.key);
            }
            Self::Directory(_, link) => {
                out.push(1);
                link.write(out);
            }
        }
    }

    fn read(input: &mut &[u8]) -> Result<Self, Error> {
        let name = str::from_utf8(short(input)?)
            .map_err(|_| InvalidListing)?
            .to_owned();
        match take(input)? {
            [0] => {
                let size = u64::from_be_bytes(take(input)?);
                let digest = take(input)?;
                let file = FileObject {
                    size,
                    ciphertext: take(input)?,
                    key: take(input)?,
                };
                Ok(Self::File(Entry {
                    path: name,
                    file,
                    digest,
                }))
            }
            [1] => Ok(Self::Directory(name, Link::read(input)?)),
            _ => Err(InvalidListing),
        }
    }
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N], Error> {
    let (value, rest) = input.split_first_chunk().ok_or(InvalidListing)?;
    *input = rest;
    Ok(*value)
}

fn short<'a>(input: &mut &'a [u8]) -> Result<&'a [u8], Error> {
    let [len] = take(input)?;
    let (value, rest) = input
        .split_at_checked(usize::from(len))
        .ok_or(InvalidListing)?;
    *input = rest;
    Ok(value)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    link: Link,
    // A terminal edge appends a zero byte, impossible in a component.
    prefix: Vec<u8>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Page {
    Leaf(Vec<Child>),
    Branch(Branch),
}

/// Keep the authenticated wire bytes for caching or forwarding. The
/// directory view alone cannot reproduce unknown optional fields.
#[derive(Debug, Eq, PartialEq)]
pub struct Verified<'a> {
    wire: &'a [u8],
    pub page: Page,
}

impl<'a> Verified<'a> {
    pub fn wire(&self) -> &'a [u8] {
        self.wire
    }
}

// The high bit of the page tag introduces a u16-sized metadata block.
// Records in strict (scope, kind) order: u16 scope (0 = page, otherwise
// one-based row or edge), u16 kind (high bit = must understand), u16
// byte length, value. No extension can change the interpretation of a
// row unless it is critical. All integers here and below are big-endian.
fn extensions(mut data: &[u8], rows: usize) -> Result<(), Error> {
    if data.len() > MAX_EXTENSIONS {
        return Err(Limit);
    }
    if data.is_empty() {
        return Err(InvalidListing);
    }
    let mut last = None;
    while !data.is_empty() {
        let scope = u16::from_be_bytes(take(&mut data)?);
        let kind = u16::from_be_bytes(take(&mut data)?);
        if usize::from(scope) > rows || kind & 0x8000 != 0 || last >= Some((scope, kind)) {
            return Err(InvalidListing);
        }
        last = Some((scope, kind));
        let len = u16::from_be_bytes(take(&mut data)?);
        data = data.get(usize::from(len)..).ok_or(InvalidListing)?;
    }
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
pub struct Branch {
    prefix: Vec<u8>,
    edges: Vec<(u8, Link)>,
}

impl Branch {
    fn child(&self, (edge, link): (u8, Link)) -> Request {
        let mut prefix = self.prefix.clone();
        prefix.push(edge);
        Request { link, prefix }
    }

    pub fn children(&self) -> impl Iterator<Item = Request> + '_ {
        self.edges.iter().map(|&row| self.child(row))
    }

    /// Descend only the path needed for one component.
    pub fn find(&self, name: &str) -> Option<Request> {
        let tail = name.as_bytes().strip_prefix(self.prefix.as_slice())?;
        let edge = tail.first().copied().unwrap_or(0);
        let i = self.edges.binary_search_by_key(&edge, |p| p.0).ok()?;
        Some(self.child(self.edges[i]))
    }

    /// Descend by zero-based row number. Return the offset in the child.
    pub fn at(&self, mut offset: u64) -> Option<(Request, u64)> {
        for &row in &self.edges {
            if offset < row.1.count {
                return Some((self.child(row), offset));
            }
            offset -= row.1.count;
        }
        None
    }
}

fn matches(name: &str, prefix: &[u8]) -> bool {
    match prefix.strip_suffix(&[0]) {
        Some(exact) => name.as_bytes() == exact,
        None => name.as_bytes().starts_with(prefix),
    }
}

impl Request {
    pub fn link(&self) -> Link {
        self.link
    }

    pub fn verify<'a>(&self, data: &'a [u8]) -> Result<Verified<'a>, Error> {
        if data.len() > MAX_PAGE {
            return Err(Limit);
        }
        let hash = PAGE.digest(data);
        if hash != self.link.hash {
            return Err(InvalidListing);
        }
        let mut input = data;
        let [tag] = take(&mut input)?;
        let metadata = if tag & 0x80 != 0 {
            let len = usize::from(u16::from_be_bytes(take(&mut input)?));
            if len > MAX_EXTENSIONS {
                return Err(Limit);
            }
            let (fields, rest) = input.split_at_checked(len).ok_or(InvalidListing)?;
            input = rest;
            Some(fields)
        } else {
            None
        };
        let page = match tag & 0x7f {
            0 => {
                let mut rows = Vec::with_capacity(LEAF);
                while !input.is_empty() {
                    if rows.len() == LEAF {
                        return Err(Limit);
                    }
                    let row = Child::read(&mut input)?;
                    if !matches(row.name(), &self.prefix) {
                        return Err(InvalidListing);
                    }
                    rows.push(row);
                }
                Page::Leaf(rows)
            }
            1 => {
                let prefix = short(&mut input)?;
                if !prefix.starts_with(&self.prefix) || prefix.len() >= 255 || prefix.contains(&0) {
                    return Err(InvalidListing);
                }
                let mut edges = Vec::new();
                while !input.is_empty() {
                    let [edge] = take(&mut input)?;
                    let link = Link::read(&mut input)?;
                    if edges.last().is_some_and(|&(last, _)| last >= edge)
                        || (edge == 0 && (prefix.is_empty() || link.count != 1))
                    {
                        return Err(InvalidListing);
                    }
                    edges.push((edge, link));
                }
                Page::Branch(Branch {
                    prefix: prefix.to_owned(),
                    edges,
                })
            }
            _ => return Err(InvalidListing),
        };
        if page.describe(hash)? != self.link {
            return Err(InvalidListing);
        }
        if let Some(fields) = metadata {
            extensions(
                fields,
                match &page {
                    Page::Leaf(rows) => rows.len(),
                    Page::Branch(branch) => branch.edges.len(),
                },
            )?;
        }
        Ok(Verified { wire: data, page })
    }
}

impl Page {
    fn describe(&self, hash: Id) -> Result<Link, Error> {
        let mut totals = Link {
            hash,
            count: 0,
            files: 0,
            bytes: 0,
            paths: 0,
            depth: 0,
        };
        let mut add = |count, files, bytes, paths, depth| -> Result<(), Error> {
            totals.count = totals.count.checked_add(count).ok_or(Limit)?;
            totals.files = totals.files.checked_add(files).ok_or(Limit)?;
            totals.bytes = totals.bytes.checked_add(bytes).ok_or(Limit)?;
            totals.paths = totals.paths.checked_add(paths).ok_or(Limit)?;
            totals.depth = totals.depth.max(depth);
            totals.check().map(|_| ())
        };
        match self {
            Self::Leaf(rows) => {
                if !rows.is_sorted_by(|a, b| a.name() < b.name()) {
                    return Err(InvalidListing);
                }
                for row in rows {
                    if !component(row.name()) {
                        return Err(InvalidListing);
                    }
                    match row {
                        Child::File(e) if e.file.size <= FileObject::MAX_SIZE => {
                            add(1, 1, e.file.size, e.path.len() as u64, 0)?
                        }
                        Child::File(_) => return Err(Limit),
                        Child::Directory(name, link) => {
                            link.check()?;
                            let paths = link.paths + (name.len() as u64 + 1) * link.files;
                            add(1, link.files, link.bytes, paths, link.depth + 1)?;
                        }
                    }
                }
            }
            Self::Branch(branch) => {
                for (_, link) in &branch.edges {
                    add(link.count, link.files, link.bytes, link.paths, link.depth)?;
                }
                if branch.edges.len() < 2 || totals.count <= LEAF as u64 {
                    return Err(InvalidListing);
                }
            }
        }
        Ok(totals)
    }

    fn save<E: From<Error>>(
        self,
        emit: &mut impl FnMut(Link, &[u8]) -> Result<(), E>,
    ) -> Result<Link, E> {
        let mut link = self.describe([0; 32])?;
        let mut out = Zeroizing::new(Vec::with_capacity(BASE_PAGE));
        match self {
            Self::Leaf(rows) => {
                out.push(0);
                for row in rows {
                    row.write(&mut out);
                }
            }
            Self::Branch(branch) => {
                out.extend([1, branch.prefix.len() as u8]);
                out.extend(branch.prefix);
                for (edge, child) in branch.edges {
                    out.push(edge);
                    child.write(&mut out);
                }
            }
        }
        link.hash = PAGE.digest(&out);
        emit(link, &out)?;
        Ok(link)
    }
}

/// Stream one sorted directory, children before parents. The caller stages
/// emitted pages privately and commits only a successful root. Input and
/// storage errors abort construction, including errors after the last leaf.
pub fn build<E: From<Error>>(
    rows: impl IntoIterator<Item = Result<Child, E>>,
    mut emit: impl FnMut(Link, &[u8]) -> Result<(), E>,
) -> Result<Link, E> {
    let mut input = rows.into_iter().fuse();
    let mut look = VecDeque::with_capacity(LEAF + 1);
    let mut previous = String::new();
    let mut parents: Vec<Branch> = Vec::new();
    let mut prefix = Vec::new();
    loop {
        while look.len() <= LEAF {
            let Some(row) = input.next().transpose()? else {
                break;
            };
            if row.name() <= previous.as_str()
                || row.name().len() > 255
                || row.name().contains('\0')
            {
                return Err(InvalidListing.into());
            }
            row.name().clone_into(&mut previous);
            look.push_back(row);
        }
        // The 129th key decides whether this range must split. A long
        // common prefix uses a bounded heap stack, not recursive calls.
        let page = if look.len() > LEAF && matches(look[LEAF].name(), &prefix) {
            let edge = look[0]
                .name()
                .as_bytes()
                .get(prefix.len())
                .copied()
                .unwrap_or(0);
            parents.push(Branch {
                prefix: prefix.clone(),
                edges: Vec::new(),
            });
            prefix.push(edge);
            continue;
        } else {
            let mut rows = Vec::with_capacity(look.len().min(LEAF));
            while let Some(row) = look.pop_front_if(|r| matches(r.name(), &prefix)) {
                rows.push(row);
            }
            Page::Leaf(rows)
        };
        let mut link = page.save(&mut emit)?;
        loop {
            let Some(mut parent) = parents.pop() else {
                return Ok(link);
            };
            let edge = prefix.pop().unwrap();
            parent.edges.push((edge, link));
            if let Some(next) = look.front().filter(|r| matches(r.name(), &prefix)) {
                prefix.push(
                    next.name()
                        .as_bytes()
                        .get(prefix.len())
                        .copied()
                        .unwrap_or(0),
                );
                parents.push(parent);
                break;
            }
            if parent.edges.len() > 1 {
                link = Page::Branch(parent).save(&mut emit)?;
            }
        }
    }
}
