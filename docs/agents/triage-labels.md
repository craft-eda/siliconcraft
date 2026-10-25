# Triage Labels

The skills speak in terms of five canonical triage roles. This file maps them to the label strings in this repo. The full label set (areas, categories, priorities and so on) is defined in `.github/labels.tsv`.

| Label in mattpocock/skills | Label in our tracker | Meaning |
| --- | --- | --- |
| `needs-triage` | `needs-triage` | Maintainer needs to evaluate this issue |
| `needs-info` | `needs-info` | Waiting on reporter for more information |
| `ready-for-agent` | `S-ready-for-agent` | Fully specified, ready for an AFK agent |
| `ready-for-human` | `S-ready-for-human` | Requires human implementation |
| `wontfix` | `S-wontfix` | Will not be actioned |

When a skill mentions a role (e.g. "apply the AFK-ready triage label"), use the corresponding label string from this table.

When triaging, also apply exactly one `C-` label, at least one `A-` label and one `P-` label.
