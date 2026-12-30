//! Workflow check: no workflow under `.github/workflows/` may use the trigger
//! `pull_request_target`. It runs in the context of the base repository, with its secrets and a
//! writable token, for a pull request that may come from a fork; the pull request check uses
//! `pull_request` (no secrets, read-only token).
//!
//! The scan is on text: a line, without its `#` comment, that holds the word
//! `pull_request_target` is a hit, whether it is a key, a list item or a flow list entry. A
//! mention in a script or a string is a hit too; write it another way.

use std::path::Path;

use anyhow::{Context, Result, bail};

/// The forbidden trigger.
const TRIGGER: &str = "pull_request_target";

/// The 1-based lines of `text` that name the trigger, outside comments.
fn find(text: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| {
            let code = line.split('#').next().unwrap_or_default();
            code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .any(|w| w == TRIGGER)
        })
        .map(|(i, _)| i + 1)
        .collect()
}

pub fn check(root: &Path) -> Result<()> {
    let dir = root.join(".github/workflows");
    let mut files = Vec::new();
    for entry in
        std::fs::read_dir(&dir).with_context(|| format!("cannot read {}", dir.display()))?
    {
        let path = entry?.path();
        if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("yml" | "yaml")
        ) {
            files.push(path);
        }
    }
    files.sort();
    let mut hits = 0;
    for path in &files {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        for line in find(&text) {
            eprintln!("workflows: {}:{line}: uses {TRIGGER}", path.display());
            hits += 1;
        }
    }
    if hits > 0 {
        bail!("{hits} use(s) of {TRIGGER} in the workflows");
    }
    eprintln!("workflows: ok ({} files checked)", files.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_trigger_in_every_yaml_form() {
        assert_eq!(
            find("on:\n  pull_request_target:\n    types: [opened]\n"),
            [2]
        );
        assert_eq!(find("on: pull_request_target\n"), [1]);
        assert_eq!(find("on: [push, pull_request_target]\n"), [1]);
        assert_eq!(find("on:\n  - push\n  - pull_request_target # why\n"), [3]);
    }

    #[test]
    fn leaves_the_plain_trigger_and_comments_alone() {
        assert_eq!(
            find("on:\n  pull_request:\n    types: [opened]\n"),
            Vec::<usize>::new()
        );
        assert_eq!(
            find("# no pull_request_target here\non: push\n"),
            Vec::<usize>::new()
        );
        assert_eq!(find("on: pull_request_target_x\n"), Vec::<usize>::new());
    }

    #[test]
    fn check_fails_on_a_workflow_with_the_trigger() {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join(".github/workflows");
        std::fs::create_dir_all(&wf).unwrap();
        std::fs::write(wf.join("a.yml"), "on: pull_request\n").unwrap();
        check(dir.path()).unwrap();
        std::fs::write(wf.join("b.yaml"), "on:\n  pull_request_target:\n").unwrap();
        let err = check(dir.path()).unwrap_err().to_string();
        assert!(err.contains("1 use(s) of pull_request_target"), "{err}");
    }

    #[test]
    fn the_repository_workflows_pass() {
        check(&crate::workspace_root()).unwrap();
    }

    /// The text of the job `job` of a workflow: from its key to the key of the next job.
    fn job<'a>(text: &'a str, job: &str) -> &'a str {
        let from = text.find(&format!("\n  {job}:\n")).unwrap() + 1;
        let body = &text[from..];
        let end = body
            .match_indices("\n  ")
            .map(|(i, _)| i)
            .skip(1)
            .find(|&i| {
                body.as_bytes()
                    .get(i + 3)
                    .is_some_and(u8::is_ascii_lowercase)
            })
            .unwrap_or(body.len());
        &body[..end]
    }

    #[test]
    fn cleanup_deletes_the_vm_that_the_first_job_names() {
        for (file, first) in [
            ("ci.yml", "launch"),
            ("nightly.yml", "launch"),
            ("bench-nightly.yml", "plan"),
        ] {
            let path = crate::workspace_root().join(".github/workflows").join(file);
            let text = std::fs::read_to_string(path).unwrap();
            assert!(
                job(&text, first).contains("\n      vm: ${{ env.VM_NAME }}\n"),
                "{file}: `{first}` does not give the name of its VM"
            );
            let cleanup = job(&text, "cleanup");
            assert!(
                cleanup.contains(&format!(
                    "\n      VM_NAME: ${{{{ needs.{first}.outputs.vm || "
                )),
                "{file}: `cleanup` does not take the name from `{first}`"
            );
            assert!(cleanup.contains("cloud vm delete"), "{file}");
        }
    }

    /// `push-base` finds a checked run by the name of its step, so the names in the workflows and
    /// in the command must be the same, and the step of a push run must take its base from there.
    #[test]
    fn the_check_steps_have_the_names_that_push_base_looks_for() {
        use crate::bot::base::{NIGHTLY_STEP, PUSH_STEP};
        for (file, name, step, needs) in [
            (
                "ci.yml",
                "ci",
                PUSH_STEP,
                "$(nix develop -c cargo xtask bot push-base)",
            ),
            (
                "nightly.yml",
                "full-ci",
                NIGHTLY_STEP,
                "cargo xtask ci --full",
            ),
        ] {
            let path = crate::workspace_root().join(".github/workflows").join(file);
            let text = std::fs::read_to_string(path).unwrap();
            let job = job(&text, name);
            let from = job.find(&format!("\n      - name: {step}\n"));
            let body = &job[from.unwrap_or_else(|| panic!("{file}: no step `{step}`")) + 1..];
            let body = &body[..body.find("\n      - ").unwrap_or(body.len())];
            assert!(body.contains(needs), "{file}: `{step}` has no `{needs}`");
        }
    }

    /// The rows of the finished designs are stored under the commit, so an attempt on another commit
    /// measures all of them again.
    #[test]
    fn the_next_attempt_of_the_benchmark_gets_the_commit() {
        let path = crate::workspace_root().join(".github/workflows/bench-nightly.yml");
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains("\n  COMMIT: ${{ inputs.commit }}\n"));
        // A commit without the contract of the workflow is not kept (`bot pick-commit`).
        let plan = job(&text, "plan");
        assert!(plan.contains("bot pick-commit ${COMMIT:+--commit \"$COMMIT\"}"));
        assert!(plan.contains("corpus stale ${FORCE:+--force} ${PICKED:+--main \"$PICKED\"}\n"));
        let cleanup = job(&text, "cleanup");
        let retry = &cleanup[cleanup.find("name: Next attempt").unwrap()..];
        let retry = &retry[..retry.find("--run-url").unwrap()];
        assert!(retry.contains("SHA: ${{ needs.plan.outputs.sha }}\n"));
        assert!(retry.contains("${SHA:+--commit \"$SHA\"}"));
    }

    /// A store that does not work fails the job before the sweep, with the commands of the
    /// commit that is measured.
    #[test]
    fn the_nightly_probes_the_storage_before_it_runs() {
        let path = crate::workspace_root().join(".github/workflows/bench-nightly.yml");
        let text = std::fs::read_to_string(path).unwrap();
        let bench = job(&text, "bench");
        let probe = bench.find("cargo xtask bench probe").unwrap();
        assert!(probe < bench.find("name: Place and route").unwrap());
        assert!(probe < bench.find("cargo xtask cache --gcroots").unwrap());
        assert!(bench[probe..].starts_with("cargo xtask bench probe\n          --bucket siliconcraft-ci --bucket siliconcraft-public --optional"));
        // The probe is not allowed to ignore its own failure.
        let step = &bench[bench[..probe].rfind("- name:").unwrap()..probe];
        assert!(!step.contains("continue-on-error"));
    }

    /// The default dev shell downloads the kits and the test inputs. A download that fails must not
    /// keep a VM from being made or deleted.
    #[test]
    fn the_vm_steps_of_cleanup_and_launch_use_the_shell_without_kits() {
        for (file, name) in [
            ("ci.yml", "launch"),
            ("ci.yml", "cleanup"),
            ("nightly.yml", "launch"),
            ("nightly.yml", "cleanup"),
            ("bench-nightly.yml", "cleanup"),
        ] {
            let path = crate::workspace_root().join(".github/workflows").join(file);
            let text = std::fs::read_to_string(path).unwrap();
            let job = job(&text, name);
            let vm = job.matches("cargo xtask cloud").count();
            assert!(vm > 0, "{file}: `{name}` has no VM step");
            assert_eq!(
                job.matches("nix develop .#hosted -c cargo xtask cloud")
                    .count(),
                vm,
                "{file}: a VM step of `{name}` does not use the shell `hosted`"
            );
        }
    }
}
