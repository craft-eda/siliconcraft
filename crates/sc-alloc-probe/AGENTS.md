# sc-alloc-probe

Test-only crate (`publish = false`, a dev-dependency only). It holds `Counting`, a global
allocator that forwards to the system allocator and records the largest single allocation, so
a reader test can assert that a hostile header does not allocate by its counts.

- The `unsafe` of the `GlobalAlloc` impl is confined here. Other crates keep
  `unsafe_code = "forbid"` and use `Counting` through its safe API.
- The lint table is the workspace table with `unsafe_code = "deny"`; `cargo xtask lints`
  checks it.
- Use: in an integration test, `#[global_allocator] static A: Counting = Counting::new();`,
  then `A.reset()`, run the code, and read `A.largest()`. Measure in one `#[test]` function:
  the counter is global to the process, so another thread's allocation would count.
- Test: `nix develop -c cargo nextest run -p sc-alloc-probe`.
- `measure_peak` measures an isolated same-thread closure using a fixed 8,192-entry pointer ledger. All measured allocations must be destroyed inside the closure. Other threads are outside its scope. Unknown frees, escaped backing, overflow and nested measurement make the result invalid. Reallocation includes old-plus-new requested layouts conservatively. Allocator callbacks must not allocate or panic.
