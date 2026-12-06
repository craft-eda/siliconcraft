# Issue tracker: GitHub

Issues for this repo live in the private GitHub repo `craft-eda/siliconcraft`. Use the `gh` CLI for all operations.

## Writing issues

- Keep issues short and crisp. Use the vocabulary in `GLOSSARY.md` and simple technical language. Don't use vendor product names or proprietary tool terms.
- Title: at most about 70 characters, imperative ("Add chunked column store to db").
- Body sections, in this order:
  - **Goal**: one or two sentences.
  - **Scope**: bullets of what is in, plus what is explicitly out if it is unclear.
  - **Done when**: a checklist that can be verified.
  - **Links**: docs section, related issues.
- Labels: exactly one `C-`, at least one `A-`, one `P-` once triaged, and `E-` when known. The label set is defined in `.github/labels.tsv`, including the `wayfinder:` labels. To change labels, edit that file and run `cargo xtask labels`.
- Commits use [Conventional Commits](https://www.conventionalcommits.org/) with the area as scope, and reference the issue: `feat(place): add Nesterov solver (#12)`.

## Planning

- **Milestones** are delivery slices, such as `M1a: headless slice` (the first half of milestone 1 in the platform spec). Every issue that is planned belongs to exactly one milestone.
- **Epics** are issues labelled `C-tracking-issue`. Their tickets are GitHub sub-issues, and ordering between tickets uses native "blocked by" dependencies (see **Blocking** below). An epic body lists its goal and links to the spec section; the sub-issue list is the plan.

## Polish lists

- Each area has one open polish list: an issue labelled `C-tracking-issue` and `C-cleanup`, titled `polish: <area>` (timing, opt, placement, routing, cts, io, floorplan, db, synth, equiv, view, bench). Its body is a task list.
- A polish finding (naming, a doc comment, a missing small test, dead code, a message wording, a small cost that does not grow with the design) is one task item: `- [ ] path:line: what to change`, with the source issue or commit in brackets. It is not its own issue.
- A finding gets its own issue when it is a wrong result, a silent default, a scale problem, needs its own measurement or review, or needs a design decision.
- An agent working in an area takes the open items for the files it touches and ticks them in the same change. When a list grows long, one agent clears it in a single pass.
- Add an item: edit the list body (`gh issue view <n> --json body`, append, `gh issue edit <n> --body-file`), never a comment, so the list stays one checklist.

## Conventions

- **Create an issue**: `gh issue create --title "..." --body "..."`. Use a heredoc for multi-line bodies.
- **Read an issue**: `gh issue view <number> --json number,title,body,labels,comments`.
- **List issues**: `gh issue list --state open --json number,title,body,labels,comments --jq '[.[] | {number, title, body, labels: [.labels[].name], comments: [.comments[].body]}]'` with appropriate `--label` and `--state` filters.
- **Make an issue a sub-issue of a parent**: `gh issue create --parent <parent> ...`, or `gh issue edit <parent> --add-sub-issue <child>` afterwards (`gh` 2.94+). Older `gh`: `gh api --method POST repos/<owner>/<repo>/issues/<parent>/sub_issues -F sub_issue_id=<child-db-id>` (database id, as in **Blocking** below). Without sub-issues, put `Part of #<parent>` at the top of the child body.
- **Comment on an issue**: `gh issue comment <number> --body "..."`
- **Apply / remove labels**: `gh issue edit <number> --add-label "..."` / `--remove-label "..."`
- **Close**: `gh issue close <number> --comment "..."`

Infer the repo from `git remote -v`; `gh` does this automatically when run inside a clone.

## Pull requests as a triage surface

**PRs as a request surface: no.** _(Set to `yes` if this repo treats external PRs as feature requests; `/triage` reads this flag.)_

When set to `yes`, PRs run through the same labels and states as issues, using the `gh pr` equivalents:

- **Read a PR**: `gh pr view <number> --comments` and `gh pr diff <number>` for the diff.
- **List external PRs for triage**: `gh api --paginate 'repos/{owner}/{repo}/pulls?state=open' --jq '.[] | select(.author_association | IN("OWNER","MEMBER","COLLABORATOR") | not) | {number, title, author: .user.login, author_association, labels: [.labels[].name]}'`.
- **Comment / label / close**: `gh pr comment`, `gh pr edit --add-label`/`--remove-label`, `gh pr close`.

GitHub shares one number space across issues and PRs, so a bare `#42` may be either: resolve with `gh pr view 42` and fall back to `gh issue view 42`.

## When a skill says "publish to the issue tracker"

Create a GitHub issue.

## When a skill says "fetch the relevant ticket"

Read it as in **Read an issue** above.

## Wayfinding operations

Used by `/wayfinder`. The **map** is a single issue with **child** issues as tickets.

- **Map**: a single issue labelled `wayfinder:map`, holding the Notes / Decisions-so-far / Fog body. `gh issue create --label wayfinder:map`.
- **Child ticket**: an issue linked to the map as a GitHub sub-issue (see **Make an issue a sub-issue of a parent**). Where sub-issues aren't enabled, add the child to a task list in the map body and put `Part of #<map>` at the top of the child body. Labels: `wayfinder:<type>` (`research`/`prototype`/`grilling`/`task`). Once claimed, the ticket is assigned to the driving dev.
- **Blocking**: GitHub's **native issue dependencies**, the canonical, UI-visible representation. Add an edge with `gh issue edit <child> --add-blocked-by <blocker>` (gh 2.102+); fallback: `gh api --method POST repos/<owner>/<repo>/issues/<child>/dependencies/blocked_by -F issue_id=<blocker-db-id>`, where `<blocker-db-id>` is the blocker's numeric **database id** (`gh api repos/<owner>/<repo>/issues/<n> --jq .id`, _not_ the `#number` or `node_id`). GitHub reports `issue_dependencies_summary.blocked_by` (open blockers only, the live gate). Where dependencies aren't available, fall back to a `Blocked by: #<n>, #<n>` line at the top of the child body. A ticket is unblocked when every blocker is closed.
- **Frontier query**: list the map's open children (`gh issue list --state open`, scoped to the map's sub-issues / task list), drop any with an open blocker (`issue_dependencies_summary.blocked_by > 0`, or an open issue in the `Blocked by` line) or an assignee; first in map order wins.
- **Claim**: `gh issue edit <n> --add-assignee @me`, the session's first write.
- **Resolve**: `gh issue comment <n> --body "<answer>"`, then `gh issue close <n>`, then append a context pointer (gist + link) to the map's Decisions-so-far.
