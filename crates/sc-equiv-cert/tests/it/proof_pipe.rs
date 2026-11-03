use std::os::unix::fs::{FileTypeExt, PermissionsExt};

use sc_equiv_cert::solver::{Cnf, ProcessSolver, SolveError, Solver};

#[test]
fn proof_pipe_is_private_fifo() {
    let tmp = tempfile::tempdir().unwrap();
    let solver = ProcessSolver::beside(&tmp.path().join("missing/check"), tmp.path().to_owned());
    let error = solver.solve(&Cnf::default(), 0).unwrap_err();
    assert!(
        matches!(error, SolveError::Tool(ref message) if message.starts_with("cannot start cadical:"))
    );
    let metadata = std::fs::metadata(tmp.path().join("w0.lrat")).unwrap();
    assert!(metadata.file_type().is_fifo());
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
}

#[test]
fn proof_pipe_creation_failure_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("w0.lrat")).unwrap();
    let solver = ProcessSolver::beside(&tmp.path().join("missing/check"), tmp.path().to_owned());
    let error = solver.solve(&Cnf::default(), 0).unwrap_err();
    assert!(
        matches!(error, SolveError::Tool(ref message) if message.starts_with("cannot make the proof pipe:") && message.contains("mkfifo exited with"))
    );
}
