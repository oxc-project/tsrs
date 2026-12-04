# Diagnostic localization data

`crates/tsrs_diagnostics/loc/` contains 13 TypeScript locale handbacks and
matching runtime gzip archives, copied byte for byte from upstream
`8846c4717d71f861f86b26bf443dd2c0aaa50b0e` (microsoft/TypeScript#65545), the
last commit that updated them. The catalogs have LF line endings since
upstream `ead7bceeb` (microsoft/TypeScript#64046). The English diagnostic
catalog comes from `gen.mjs`.

`import_localization.mjs` mirrors the upstream OneLoc handback importer. Run
`node tools/gen-diagnostics/import_localization.mjs --source <English JSON> --handback <OneLoc JSON> --out <locale.generated.json>`;
it also reads `<OneLoc JSON>.lct`. It keeps previous translations until a
replacement has `Stat="Loc"`, removes obsolete keys and English-equivalent
translations, and writes JSON with sorted keys, two-space indentation, LF line
endings and a final newline. This repository does not run the upstream OneLoc
pipeline.

`check_localizations.mjs` checks each catalog's canonical formatting,
diagnostic placeholders and gzip payload. `tools/gen-check.sh` runs it and the
importer tests (`test_import_localization.mjs`). The CLI's `--locale` option
remains ignored: these source catalogs are retained for a future locale
runtime port, not loaded by the compiler.
