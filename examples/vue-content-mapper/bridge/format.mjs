import { DiagnosticDirectivePolicy, SpanMapFeature, SpanMapKind, parse } from "@vue/content-mapper";

// Builds already have the block offsets. Only parse a fresh editor snapshot here.
export function addFormatting(file, result, sfc = parse(file)) {
  if (sfc.errors.length || result.diagnostics?.length) return result;
  const mappings = result.mappings.map((span) => [...span]);
  const supplemental = [...(result.supplemental ?? [])];
  const enabled = SpanMapFeature.Formatting;
  for (const block of [sfc.scriptSetup, sfc.script]) {
    if (block?.lang !== "ts" || !block.content.trim() || block.src) continue;
    const { content, offset } = block;
    const full = mappings.find(
      ([v, length, start, size, kind]) =>
        kind === SpanMapKind.Verbatim &&
        start === offset &&
        size === content.length &&
        length === size &&
        result.text.slice(v, v + length) === content,
    );
    if (full) {
      full[5] |= enabled;
      continue;
    }
    // Hoisted imports and rewritten macros split the source. Format the raw script at module scope
    // so setup() indentation cannot leak into the SFC. Suppress duplicate diagnostics.
    const text = content + "\nexport {};\n";
    supplemental.push({
      extension: ".ts",
      text,
      mappings: [[0, content.length, offset, content.length, SpanMapKind.Verbatim, enabled]],
      diagnosticDirectives: {
        unusedExpectDirectiveDiagnostics: [],
        directives: [[0, 0, 0, text.length, DiagnosticDirectivePolicy.Ignore]],
      },
    });
  }
  return { ...result, mappings, ...(supplemental.length && { supplemental }) };
}
