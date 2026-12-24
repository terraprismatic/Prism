# Prism development

- Start with the affected subsystem. GGRS sessions, delay and prediction live in `crates/rollback`. TH19 inputs, state, checkpoints, simulation and native hooks live in `crates/th19/src`. The launcher, game process, rooms and signaling live in `src`.
- Use `README.md` for builds, `docs/private-trial.md` for room trials, `docs/rollback.md` for desyncs and `docs/ecl.md` for scripts. Read the relevant section. Scope searches to source and tests. Inspect `games`, `udoalg v1.10c`, `dist`, `target` and recordings only when needed.
- For a desync, confirm build and match IDs. Run `python scripts/verify-versus.py HOST.zip GUEST.zip --pacing` on original logs, host first. Filter locally for the first error, round, divergent frame, input and state differences. Track the stop event separately. Inspect nearby frames before expanding the range.
- Run relevant crate or integration tests while iterating. For rollback changes, verify deterministic replay and restore with applicable fixtures, then run `cargo test --workspace --all-targets`. State which live or replay checks remain unverified.
- At handoff, record build/match IDs, confirmed findings, ruled-out causes, changed paths, test results and the next discriminating check.
