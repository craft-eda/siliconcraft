# SiliconCraft: agent instructions

SiliconCraft is a Rust-first platform for physical-aware synthesis, growing into place-and-route. The vocabulary is in `GLOSSARY.md`; design specs live in `docs/superpowers/specs/`.

## Rules

- The repo is private. Never push it to a public remote and never make it public.
- Commits follow [Conventional Commits](https://www.conventionalcommits.org/): `type(scope): summary`, where the scope is the area (`db`, `place`, `timing`, …) and the summary is in the imperative.
- Use only published sources (papers, standards, open-source documentation) for algorithms and default values. Don't add material derived from reverse engineering of commercial tools.
- Don't use vendor product names or proprietary tool vocabulary for our own concepts. Use the terms in `GLOSSARY.md`, and add new terms there.
- Write issues, docs and commit messages in short, simple technical language.

## Agent skills

### Issue tracker

Issues live in the private GitHub repo `zarubaf/siliconcraft`, with milestones for delivery slices and `C-tracking-issue` epics with sub-issues. See `docs/agents/issue-tracker.md`.

### Triage labels

Rust-style prefixed labels (`A-` area, `C-` category, `I-` impact, `P-` priority, `E-` effort, `S-` status), with the triage roles mapped to `needs-triage`, `needs-info`, `S-ready-for-agent`, `S-ready-for-human` and `S-wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.
