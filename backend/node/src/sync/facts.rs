//! Borrow inputs before the reducer consumes them, and results before dispatch.
use std::task::Poll;

use lalia_core::CoreStore;
use lalia_core::sync::Inclusion;
use lalia_proto::ids::{AudienceId, DeviceId, EntryHash};
use lalia_proto::link::Handle;
use lalia_proto::sync::discovery::{AnswerFrame, Lists, Recovery, Reply};
use lalia_proto::sync::pair::{Pair, Reason, Start};
use lalia_proto::sync::{
    Ack, Credit, ListPage, Message, Network, Outcome, Push, Receive, pair, walk,
};
use lalia_proto::wire::SignedEnvelope;

type Key = (DeviceId, AudienceId);
type Step<T> = Result<T, Reason>;
type WriteResult = Poll<Result<usize, Option<Reason>>>;
type NetworkResult = Poll<std::io::Result<usize>>;

#[allow(dead_code, reason = "only test-support subscribers read the fields")]
pub enum Observation<'a> {
    PairInput(Key, &'a Pair, &'a pair::Facts<'a>, pair::Event),
    PairResult(Key, &'a Pair, &'a [pair::Effect]),
    /// The next of the pairs that this fault stopped starts again.
    Retry(Key, &'a Pair, Reason),
    Begin(&'a Start, &'a Step<(walk::Walk, walk::Effect)>),
    WalkInput(&'a Start, &'a walk::Walk, &'a walk::Event),
    WalkResult(&'a Start, &'a walk::Walk, &'a Step<walk::Effect>),
    PushInput(&'a Start, &'a Push, &'a Message),
    Receive(&'a Start, &'a Push, &'a Step<Receive>),
    Committed(&'a Start, &'a Push, &'a [Outcome], &'a Step<Message>),
    Answered(&'a Start, &'a Push),
    Acknowledge(&'a Start, &'a Push, &'a [Ack], &'a Step<Credit>),
    Credited(&'a Start, &'a [EntryHash]),
    PushPage(&'a Start, &'a Push, i64, &'a [Inclusion]),
    Due(&'a Start, &'a Inclusion, bool),
    Include(
        &'a Start,
        &'a Inclusion,
        Option<&'a SignedEnvelope>,
        Step<bool>,
    ),
    Flush(&'a Start, &'a Push, Option<i64>, &'a Step<Option<Message>>),
    Write(&'a Start, &'a [u8], usize, WriteResult),
    NetworkWrite(Handle, &'a Network, &'a [u8], &'a NetworkResult),
    Input(Handle, &'a Network),
    Refresh(DeviceId, &'a Lists, Step<()>),
    Page(Handle, &'a Option<ListPage>),
    SentPage(Handle, &'a ListPage),
    ReceivePage(Handle, &'a Lists, Step<()>),
    Request(Handle, &'a Option<Network>),
    StartedRequest(Handle, AudienceId, u64, Step<()>),
    Reply(Handle, &'a Step<Reply>),
    Rejected(Handle, u64, AudienceId, Reason),
    Requested(Handle, AudienceId, u64, Step<()>),
    Answer(Handle, &'a Option<AnswerFrame>),
    SentAnswer(Handle, &'a Network),
    Recovery(Recovery),
    RelayMap(std::collections::BTreeSet<iroh::RelayUrl>),
    /// The store right after a commit that changed who may do what.
    Authority(&'a CoreStore),
}
