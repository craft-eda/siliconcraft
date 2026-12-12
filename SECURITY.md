# Security policy

## Supported versions

SiliconCraft has no stable release yet. Only the latest commit of `main` gets fixes.

## Reporting a problem

Do not open a public issue. Report it privately through GitHub:
[Report a vulnerability](https://github.com/craft-eda/siliconcraft/security/advisories/new), or by
email to [security@craft-eda.org](mailto:security@craft-eda.org).

Include what you found, how to reproduce it (an input file if one triggers it) and the commit you
tested. We confirm the report within 7 days and keep you informed until it is fixed. Once a fix is
on `main`, we publish an advisory and credit you, unless you ask us not to.

## Scope

SiliconCraft reads design files (Verilog, SystemVerilog, Liberty, LEF, DEF, SDC and others) and
checkpoints. Its readers must never panic or allocate without bound on file content, so a file
that crashes the tool or makes it use unbounded memory is in scope. So is anything that makes a
flow run code or touch files it was not asked to.
