---
title: Power
description: Leakage, internal and switching power per instance, and the activity of the nets it needs.
---

This group covers the power analysis in `sc-power`: the power of every instance of a library cell for one scenario, from the power data of the compiled library, the slews and loads of the timer, and the activity of every net.

```mermaid
flowchart TD
  lib["Compiled library"] --> pa["Power analysis"]
  cons["Constraints"] --> pa
  tim["Timer"] -->|"slews, loads"| pa
  pa -->|"groups, instances"| rep["power.report"]
  pa -.->|"compared with"| ref["Reference tool"]
```

## Pages, in reading order

1. [Power analysis](/design/power/power-analysis/): the library data, the activity rules, the solution of the register feedback, the power of an instance, the differences from the reference tool and the correlation.
