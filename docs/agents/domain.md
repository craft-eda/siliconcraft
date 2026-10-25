# Domain Docs

How the engineering skills use this repo's domain documentation.

## Before exploring, read these

- **`GLOSSARY.md`** at the repo root.
- **`docs/`**: the current-state documentation of the area you are about to work in.

This repo keeps no ADRs and no decision history in files. Docs describe the current design and the reasons it holds. History is in git; open questions and planned work are GitHub issues. When a decision changes, update the docs in place.

If a file does not exist yet, proceed silently.

## Use the glossary's vocabulary

When your output names a domain concept (issue title, proposal, test name), use the term as defined in `GLOSSARY.md`. If the concept you need is missing, either you are inventing language the project does not use (reconsider), or there is a real gap: add the term to `GLOSSARY.md` in the same change.

## Flag conflicts with the docs

If your output contradicts the current docs, say so explicitly and update the docs in the same change, rather than silently diverging.
