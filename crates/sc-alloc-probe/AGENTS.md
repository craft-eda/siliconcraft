# sc-alloc-probe

Test and benchmark crate (`publish = false`; a dev-dependency, and a dependency of `xtask`). It holds `Live`, a global allocator that counts the live bytes between `start` and `stop` for `xtask bench timing` (one relaxed load per call while off), and `Counting`, a global
allocator that forwards to the system allocator and records the largest single allocation, so
a reader test can assert that a hostile header does not allocate by its counts.

- The `unsafe` of the `GlobalAlloc` impl is confined here. Other crates keep
  `unsafe_code = "forbid"` and use `Counting` through its safe API.
- The lint table is the workspace table with `unsafe_code = "deny"`; `cargo xtask lints`
  checks it.
- Use: in an integration test, `#[global_allocator] static A: Counting = Counting::new();`,
  then `A.reset()`, run the code, and read `A.largest()`. Measure in one `#[test]` function:
  the counter is global to the process, so another thread's allocation would count.
- A test that measures a process-wide window runs in a `harness = false` binary with
  `harness::run`, which has no libtest main thread (that thread allocates while it waits and
  would land in the window).
- Test: `nix develop -c cargo nextest run -p sc-alloc-probe`.
- `measure_peak` measures an isolated same-thread closure using a fixed 8,192-entry pointer ledger. All measured allocations must be destroyed inside the closure. Other threads are outside its scope. Unknown frees, escaped backing, overflow and nested measurement make the result invalid. Reallocation includes old-plus-new requested layouts conservatively. Allocator callbacks must not allocate or panic.
- `process::measure` measures one isolated, quiescent process window, including cross-thread ownership transfers. Its fixed 8,192-slot mutex ledger reserves pending layouts before System operations and retires deallocating generations after them. Failed operations, unknown pointers/layouts, overflow, reentry, poison, active tickets, unclassified allocations and leaked task bytes invalidate evidence. The mutex is initialized before tracking. No concurrent legacy window may exist on any thread; lexical nesting is rejected, but preexisting legacy TLS on another thread is outside automatic detection. All fixture destruction stays outside the window.
- Runtime tags require the source-audited kernel test adapter. The three ownership classes are task data, the aggregate named Rayon runtime roots, and unclassified. Phase tags alone cannot certify arbitrary application memory as runtime. Report retained runtime backing explicitly; no warm-up subtraction, event-level runtime-root classification, RSS or allocator-rounding claim. The concrete adapter and supported evidence are recorded in the kernel allocation design page.
