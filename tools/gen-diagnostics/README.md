# Diagnostic localization data

`crates/tsrs_diagnostics/loc/` contains 13 TypeScript locale handbacks and
matching runtime gzip archives, copied byte for byte from upstream
`b2cfccf25228f86f3affef2c8877a036fb3db95d` (microsoft/TypeScript#65050). That
handback dropped the translations of TS18066's old English key; the archives
last changed in `2567eb91732a262b9321abb2985f481df32a0c03`
(microsoft/TypeScript#64921), which regenerated them when that key changed.
The English diagnostic catalog still comes from `gen.py`.

`import_localization.py` mirrors the upstream OneLoc handback importer. Run it
with `--source <English JSON> --handback <OneLoc JSON> --out <locale.generated.json>`;
it also reads `<OneLoc JSON>.lct`. It keeps previous translations until a
replacement has `Stat="Loc"`, removes obsolete keys and English-equivalent
translations, and writes sorted CRLF JSON. This repository does not run the
upstream OneLoc pipeline.

`check_localizations.py` checks each catalog's canonical formatting, diagnostic
placeholders and gzip payload. `tools/gen-check.sh` runs it and the importer
unit cases. The CLI's `--locale` option remains ignored: these source catalogs
are retained for a future locale runtime port, not loaded by the compiler.
