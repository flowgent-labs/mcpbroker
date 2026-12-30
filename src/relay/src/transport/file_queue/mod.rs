pub(super) mod encryption;
mod inspect;
mod key;
mod log;
mod queue;
mod stream;
#[cfg(unix)]
mod stream_dir;
mod workspace;

pub use inspect::tail;
pub use queue::FileQueueTransport;
pub use stream::StreamMailbox;
pub(crate) use workspace::connect_workspace;
pub(super) use workspace::FileQueueProvider;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Proxy,
    Server,
}
