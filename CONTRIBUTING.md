# Contributing to SiliconCraft

Thanks for your interest. SiliconCraft is in early development and changes fast, so talk to us
before a large change: open an issue or a discussion first, and we agree on the plan before you
write code.

## Set up

All tools come from the Nix flake:

```sh
git clone https://github.com/craft-eda/siliconcraft
cd siliconcraft
nix develop
cargo build -p siliconcraft        # builds target/debug/siliconcraft
```

The [Contributing pages](https://docs.craft-eda.org/contributing/) of the docs cover the
development shell, the checks and the docs in detail.

## Before you open a pull request

```sh
cargo xtask ci               # the check CI runs: format, clippy, tests, docs, licences
```

- **Rules.** The rules for code, tests and docs are in [AGENTS.md](AGENTS.md), and each crate has
  its own `AGENTS.md`. Read the ones of the crates you change.
- **Tests must be able to fail.** Write the test first and see it fail, or show that it fails
  when the change is reverted. Assert diagnostic codes and details, not counts.
- **Published sources.** Algorithms and defaults come from published sources, cited in the docs
  (`docs/references.toml`). No vendor product names or proprietary terms; see
  [GLOSSARY.md](GLOSSARY.md).
- **Docs in the same change.** A change that adds or changes behaviour updates its docs and, where
  it applies, `docs/capabilities.toml`.
- **One topic per pull request**, with a linear history (rebase, no merge commits).

## Commits

- [Conventional Commits](https://www.conventionalcommits.org/) with the area as scope, for
  example `fix(place): keep fixed cells out of the density grid (#123)`.
- Short, simple language.
- Sign off every commit (`git commit -s`). The sign-off states that you agree to the
  [Developer Certificate of Origin](https://developercertificate.org/): you wrote the change or
  have the right to submit it under the project's licence.

## Contributions written with AI tools

You may use AI tools. You are the author: you sign off, you understand every line, and you have
run the checks. Do not add AI co-author or session trailers to commits; CI rejects them. A pull
request that looks generated and untested is closed.

## Licence

SiliconCraft is licensed under [Apache-2.0](LICENSE). By contributing, you agree that your
contribution is licensed under the same terms (section 5 of the licence). Third-party code and
data keep their own licences; a new data file gets a row in `data-sources.toml` with its source
and licence.

## Governance

The project is led by its maintainers, listed in [.github/CODEOWNERS](.github/CODEOWNERS). They
review and merge changes and decide when there is no agreement. Design decisions are recorded on
the design pages of the docs with their evidence.

## Conduct and security

Everyone in the project follows the [Code of Conduct](CODE_OF_CONDUCT.md). Report security
problems privately, as described in [SECURITY.md](SECURITY.md), not in a public issue.
