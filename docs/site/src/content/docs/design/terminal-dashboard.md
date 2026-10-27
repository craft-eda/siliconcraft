---
title: Terminal dashboard
---

## Decision

`sc watch <run>` shows a run in a terminal. It is built with the cargo feature `tui` of `sc-cli`, which is off by default (`cargo build -p sc-cli --features tui`), like `tracy`. Without the feature the command does not exist. `cargo xtask ci` runs clippy and the tests of `sc-cli` with the feature.

- **Source.** The dashboard follows `<run>/events.jsonl`. There is no live-attach protocol yet, no socket and no metrics reader. It is display only: it opens the file read-only on every poll, never writes into the run directory, and the engine never waits for it (the engine flushes the file as it goes and does not know the reader).
- **Polling, no threads.** One loop reads the file, draws, and waits at most 200 ms for a key. There is no file-watch crate and no thread: a poll of one file at 5 Hz costs one `open`, one `stat` and a read of the new bytes, and the repository bans `std::thread::spawn`. The loop does not read the clock, so it needs no exception to the `Instant::now` ban.
- **Reading is bounded.** A line is at most 1 MiB; a longer one is skipped and shown as a diagnostic of the dashboard. One poll reads at most 4 MiB. A last line without a line end waits for the next poll. A file that is replaced (another device or inode on unix) or becomes shorter is read again from the start, and the counters and lists start over. A path that is not a regular file (a FIFO) is a read error, so it cannot block the display. While a poll hit its cap, the loop polls again without waiting. A missing file shows "waiting". No size, count or length from the file chooses an allocation: the step list (10 000 rows), the diagnostics list (the newest 10 000 rows) and every text (400 characters) are capped, and the counters keep counting past the caps.
- **A bad line never panics.** A line that is not an event (bad JSON, an unknown kind, invalid UTF-8, too long) adds a row `watch: line N is not an event: ...` to the diagnostics list, counts in the header, and reading goes on. These rows come from the dashboard, not from the run, and they carry no code, so they are not in the diagnostic code registry.
- **What it shows.** The header counts steps (ok, failed, disabled, running), diagnostics by severity, lines read and malformed lines, and the state of the file. The step list shows each step with its status, command, diagnostic counts and the backends that ran. The diagnostics list shows the newest rows first at the bottom, can be filtered (all, warnings and errors, errors) and scrolled. Keys: `q` or `Esc` quit, `f` filter, `Up`/`Down`/`PgUp`/`PgDn` scroll, `End` follow.
- **What it does not show.** `events.jsonl` carries steps and diagnostics only. Metrics (wirelength, slack, density) are written to `metrics.parquet`, and no event carries a budget, so the dashboard has no metrics panel and no job budgets. The flow is not in the events either, so there is no percentage, only counts.
- **Structure.** `crates/sc-cli/src/watch/`: `tail.rs` (file follower and line splitter), `model.rs` (the state, fed one line at a time), `ui.rs` (drawing), `mod.rs` (terminal setup and the loop). The model and the follower know nothing about the terminal. `sc watch` without a terminal on standard input and output is `APP0405`.

## Crates

Checked 2026-10-27 on crates.io, with `cargo deny check` (licences, advisories, bans, sources) passing.

| Crate | Version | Licence | Last release | Use |
| --- | --- | --- | --- | --- |
| `ratatui` | 0.30.2 | MIT | 2026-06-19 | widgets, layout, `TestBackend` for the snapshot test |
| `crossterm` | 0.29.0 | MIT | 2025-04-05 | terminal and key input, through ratatui's `crossterm` feature |
| `notify` | 8.2.1 | CC0-1.0 | 2026-10-25 | not used |

- `ratatui` is the maintained successor of `tui-rs`, has an active organisation and about 64 million downloads, and is the common choice for Rust terminal user interfaces. It is used with `default-features = false` and the `crossterm` feature, so no other backend is built. `crossterm` is the backend ratatui supports on Linux, macOS and Windows. It is stable (0.29.0 is 18 months old), and has about 220 million downloads.
- `notify` was not taken. It needs a watcher thread and a channel, and a poll of one file is simpler and works on network file systems, where change notifications are not reliable. Its licence (CC0-1.0) is also not in `deny.toml`.
- The optional dependency adds about 60 crates to the lock file (`cargo tree` shows them); none is built without the feature.

## Evidence

- Tests in `sc-cli` (`watch/tail.rs`): `partial_line_waits_for_its_end`, `long_line_is_dropped_and_reported_once`, `tail_follows_appends_and_partial_writes`, `one_poll_reads_a_bounded_amount`, `following_leaves_the_directory_untouched`, `replaced_file_that_grows_past_the_old_offset_is_detected`, `fifo_is_refused_without_blocking`.
- Tests of the state (`watch/model.rs`): `steps_follow_the_events`, `partial_lines_join_across_reads`, `malformed_line_is_a_visible_diagnostic`, `diagnostics_are_capped_but_counted`, `steps_are_capped_but_counted`, `long_text_is_clipped`, `long_step_path_has_one_row`, `filter_and_scroll`, `file_problems_are_shown`.
- Drawing (`watch/ui.rs`, ratatui `TestBackend`): `dashboard_snapshot` compares the whole screen with `snapshot.txt`, `filter_hides_rows_in_the_drawing`, `tiny_terminal_does_not_panic`. In `tests/cli.rs`: `watch_without_terminal_is_app0405`, `watch_needs_a_run_argument`.
- Mutation checks: treating a partial last line as complete fails four tests; not counting a malformed line fails `malformed_line_is_a_visible_diagnostic` and `dashboard_snapshot`.
- Spec section 8.3 (item 5, the TUI) and issues 107, 64 and 168. The drawing was not run against a live job in CI, because a terminal is interactive.

## Revisit when

- The live-attach protocol exists: the dashboard could take events from the session instead of the file.
- Events or a metrics file in a plain format carry metrics or budgets: add panels.
- Polling shows load on a very large `events.jsonl` on a slow file system: a longer tick or a file-watch crate.
