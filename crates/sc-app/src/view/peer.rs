//! Same-effective-user command attachment, checked before connection admission.
use sc_view::error::{ErrorKind, ViewError};
use std::os::unix::net::UnixStream;

fn check(peer: Result<u32, String>, own: u32) -> Result<(), ViewError> {
    let peer = peer.map_err(|_| {
        ViewError::new(
            ErrorKind::Unavailable,
            "cannot verify local peer credentials",
        )
    })?;
    if peer != own {
        return Err(ViewError::new(
            ErrorKind::Unavailable,
            "local peer effective user differs from service user",
        ));
    }
    Ok(())
}
#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
pub(crate) fn same_user(socket: &UnixStream) -> Result<(), ViewError> {
    check(
        nix::unistd::getpeereid(socket)
            .map(|(user, _)| user.as_raw())
            .map_err(|error| error.to_string()),
        nix::unistd::geteuid().as_raw(),
    )
}
#[cfg(target_os = "linux")]
pub(crate) fn same_user(socket: &UnixStream) -> Result<(), ViewError> {
    check(
        rustix::net::sockopt::socket_peercred(socket)
            .map(|credentials| credentials.uid.as_raw())
            .map_err(|error| error.to_string()),
        rustix::process::geteuid().as_raw(),
    )
}
#[cfg(not(any(
    target_os = "linux",
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)))]
pub(crate) fn same_user(_: &UnixStream) -> Result<(), ViewError> {
    check(Err("unsupported peer credential platform".into()), 0)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mismatch_and_os_failure_refuse_authority() {
        let mismatch = check(Ok(8), 7).unwrap_err();
        assert_eq!(mismatch.kind, ErrorKind::Unavailable);
        assert!(mismatch.message.contains("effective user differs"));
        let failure = check(Err("injected OS failure".into()), 7).unwrap_err();
        assert_eq!(failure.kind, ErrorKind::Unavailable);
        assert!(failure.message.contains("cannot verify"));
    }
    #[test]
    fn connected_pair_uses_production_credentials() {
        let (left, right) = UnixStream::pair().unwrap();
        same_user(&left).unwrap();
        same_user(&right).unwrap();
    }
}
