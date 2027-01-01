//! Files of the chats: names, the notes about who has what, and whose turn
//! it is to give (`doc/design/files.md` 4 and 5).
mod exchange;
mod list;
mod names;
mod notes;

pub use exchange::{
    Access, Exchange, Fetch, FileRoute, Grant, LinkId, MAX_OPEN, Moment, Outcome, PIECE, SMALL,
    Turn,
};
pub use list::{
    Change, FolderFile, ListedFile, MAX_FOLDER_FILES, MAX_LIST_BYTES, TooMuch, compare_lists,
    is_shareable_path, read_list, write_list,
};
pub use names::{MAX_NAME_BYTES, clean_name, numbered_name};
pub use notes::{FileId, Note, Outbox};
