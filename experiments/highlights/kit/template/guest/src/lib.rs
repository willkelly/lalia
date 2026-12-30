//! Two pure questions. Reduction uses positions in one group; drawing
//! uses handles scoped to this run. Only the package interprets `data`.
mod wire;
pub use wire::{draw, reduce};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change<'a> {
    pub kind: u32,
    pub data: &'a [u8],
    pub author: u32,
    pub mine: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Sort(i64),
    Interval(i64, i64),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reduction {
    /// Position, show, and optional sort key or half-open interval.
    pub keep: Vec<(usize, bool, Option<Key>)>,
    /// With signed cleanup only. Zero means no change can revive the group.
    pub free: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct Entry<'a> {
    pub id: u32,
    pub target: u32,
    pub format: u32,
    pub change: Change<'a>,
    /// None is Missing. Link handles never authorize an action.
    pub links: Vec<Option<u32>>,
    /// Local endpoints supplied for the winning record only.
    pub local: Option<(Local, Local)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access<T> {
    Withheld,
    Unknown,
    Known(T),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Person { online: Access<bool> },
    Channel { archived: bool, unread: Access<u32> },
}

#[derive(Clone, Copy, Debug)]
pub struct Destination<'a> {
    pub name: &'a str,
    pub source: Source,
    pub reference: [u8; 16],
}

impl Destination<'_> {
    pub fn leaf(self) -> Leaf {
        let tag = match self.source {
            Source::Person { .. } => 0,
            Source::Channel { .. } => 1,
        };
        Leaf::Destination(tag, self.reference)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place<'a> {
    #[default]
    Pane,
    Beside {
        text: &'a str,
        names_me: bool,
        answers_me: bool,
    },
    Answer {
        argument: &'a str,
        random: Option<&'a [u8]>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    All,
    Kind(u32),
    /// Pin this visible original and show groups linked to it.
    Linked(u32),
}

#[derive(Default)]
pub struct View<'a> {
    pub place: Place<'a>,
    pub name: &'a str,
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    pub dark: bool,
    pub supported: Vec<u8>,
    /// Ordinary panes get None only on the empty installation/startup probe.
    pub selection: Option<Selection>,
    /// Whole groups, with the pinned group first for a linked page.
    pub entries: Vec<Entry<'a>>,
    pub state: &'a [u8],
    pub directory: Vec<Destination<'a>>,
    pub month: Option<(u16, u8)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Control {
    pub key: u32,
    pub label: String,
    pub enabled: bool,
    pub kind: u32,
    pub target: u32,
}

impl Control {
    pub fn new(key: u32, label: impl Into<String>, kind: u32, target: u32) -> Self {
        Self {
            key,
            label: label.into(),
            enabled: true,
            kind,
            target,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub label: &'static str,
    pub multiline: bool,
    pub required: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Leaf {
    Text(String),
    /// The package supplies the data bytes and visible originals to link.
    Button(Control, Vec<u8>, Vec<u32>),
    Checkbox(Control, bool),
    /// The host encodes the entered text and attaches these links.
    Field(Control, Vec<u32>),
    Mark,
    Destination(u8, [u8; 16]),
    Form(&'static [Field]),
    Date(u32),
    Author(u32),
    Time(u32),
    Cell(String, u8, String),
    Page(u32, String, bool, Vec<u8>, Selection),
}

pub type Rows = Vec<Vec<Leaf>>;

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    Random(usize, usize),
    /// Choose All or Kind on the empty probe, before handles exist.
    Initial(Selection),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Drawing {
    pub columns: Vec<Rows>,
    pub state: Vec<u8>,
    pub effect: Option<Effect>,
}

impl Drawing {
    pub fn rows(rows: Rows) -> Self {
        let mut drawing = Self::default();
        if !rows.is_empty() {
            drawing.columns.push(rows);
        }
        drawing
    }
}
