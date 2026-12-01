//! Local desktop assistant bridge. The stdio process never opens an account or store.

mod access;
pub(crate) mod calendar;
mod local;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod mail;
mod protocol;

pub(crate) use access::{Access, Account, Grant, ProposalError, Review};
pub(crate) use local::listen;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) use mail::read as read_mail;
pub(crate) use protocol::{Command, Draft, Envelope, Reply, Request, SessionKey};

pub(crate) fn stdio() -> std::io::Result<()> {
    protocol::serve(
        std::io::stdin().lock(),
        std::io::stdout().lock(),
        local::request,
    )
}

pub(crate) fn denied() -> Reply {
    Reply::error(protocol::DENIED)
}

#[cfg(test)]
mod tests;
