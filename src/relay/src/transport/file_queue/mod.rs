mod codec;
mod encryption;
mod key;
mod log;
mod queue;
mod workspace;

pub use queue::FileQueueTransport;
pub(crate) use workspace::connect_workspace;
pub(super) use workspace::FileQueueProvider;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Proxy,
    Server,
}
