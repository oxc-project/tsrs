# Diagnostic localization data

`crates/tsrs_diagnostics/loc/` contains 13 TypeScript locale handbacks and
matching runtime gzip archives, copied byte for byte from upstream: the
handbacks from `131c3d30c822ae044cfb5cc2dfe4cdb15fc5d6a4`
(microsoft/TypeScript#65599), the last commit that updated them, and the
archives from `61cec26cecb219188dab509a8ea80560e83018a4`
(microsoft/TypeScript#65618), which recompressed them with the same JSON
inside. The catalogs have LF line endings since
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
