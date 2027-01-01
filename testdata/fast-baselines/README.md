# Fast-mode baselines

What fast mode prints for the conformance tests whose tsgo baseline depends on Go's check history or checker
assignment, under `<suite>/` with tsgo's baseline file names. `tsrs-test` compares with these instead of tsgo's
baselines only in fast mode's default configuration (`tsrs_determinism conformance --mode default`: `TSRS_FAST=1
TS_TEST_PROGRAM_SINGLE_THREADED=false TSRS_HISTORY=canonical`, no `--checkers`, no `TSRS_CHECKER_ASSIGNMENT`); every
other configuration, Go history included, still compares with tsgo's. The notes entry that added a test explains its
difference. To refresh one, run that configuration with `--baselines all --filter <test>` and copy
`<results>/<suite>/<name>.actual.txt` to `<name>.errors.txt` and `<name>.{types,symbols}.actual` to
`<name>.{types,symbols}`, byte for byte (CRLF line endings, no final newline).
