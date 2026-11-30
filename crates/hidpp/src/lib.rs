//! HID++ 2.0 protocol core for Hostflip: report framing, request/reply matching,
//! feature calls and event decoding. No I/O of its own; plug in a [`Transport`].

pub mod error;
pub mod event;
pub mod features;
pub mod receiver;
pub mod report;
pub mod session;

pub use error::Error;
pub use event::{EventIndexes, Notification, decode};
pub use report::Report;
pub use session::{
    DEFAULT_TIMEOUT, Received, ReplyMatch, Session, Transport, match_raw, match_reply,
};
