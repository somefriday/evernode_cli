//! The elector. TON's FunC elector, as Everscale mainnet runs it (`elector-code.fc`'s storage layout and message
//! formats): the elector alone under ever-node's executor, the messages it takes, its storage read into numbers,
//! and its answers in words.

pub mod answers;
pub mod messages;
pub mod sandbox;
pub mod storage;
