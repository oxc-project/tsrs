import { parseSync } from "oxc-parser";
import { decode, encode } from "@jridgewell/sourcemap-codec";
import { scriptBlockFeatures } from "@vue/content-mapper/lib/mappings/features.js";

const lines = (text) => text.split("\n").length - 1;
const starts = (text) => [0, ...Array.from(text.matchAll(/\n/g), (m) => m.index + 1)];

// Vue hoists imports and wraps other statements in setup(). Map only literal runs.
// Let the mapper own template spans so render and check code do not report twice.
function mappedSetup(ir, text, segments, limit) {
  const src = starts(ir.content);
  const gen = starts(text);
  const start = ir.scriptSetup.offset;
  const end = start + ir.scriptSetup.content.length;
  const runs = [];
  for (let line = 0; line < segments.length && gen[line] < limit; line++) {
    for (const [col, file, row, offset] of segments[line]) {
      if (file !== 0) continue;
      const a = gen[line] + col;
      const b = src[row] + offset;
      if (a >= limit || b < start || b >= end || ir.content[b] !== text[a]) continue;
      const prev = runs.at(-1);
      if (prev && prev.a + prev.size === a && prev.b + prev.size === b) prev.size++;
      else runs.push({ a, b, size: 1 });
    }
  }
  const out = [];
  let last = 0;
  for (const { a, b, size } of runs) {
    out.push(text.slice(last, a), {
      source: ir,
      start: b,
      end: b + size,
      data: { features: scriptBlockFeatures },
    });
    last = a + size;
  }
  out.push(text.slice(last, limit));
  return out;
}

function renderReturn(code) {
  // Locate the insertion point without reprinting the runtime code.
  const { program, errors } = parseSync("component.ts", code);
  if (errors.length) throw new Error(errors[0].message);
  const expr = program.body.find((s) => s.type === "ExportDefaultDeclaration")?.declaration;
  const object = expr?.arguments?.[0];
  const setup = object?.properties?.find((p) => p.key?.name === "setup")?.value;
  const last = setup?.body.body.at(-1);
  if (
    last?.type !== "ReturnStatement" ||
    last.argument?.type !== "ArrowFunctionExpression" ||
    code[last.start - 1] !== "\n" ||
    expr.end !== code.trimEnd().length
  ) {
    throw new Error("Expected Vue 3.5 inline render and default export");
  }
  return last.start;
}

export function emitOne(script, mapper) {
  const { codes, ir, props, finish } = mapper;
  const marker = codes.indexOf("const __VLS_handle = (() => {\n");
  const exp = codes.indexOf("export default (__VLS_handle.component);");
  if (!codes[0]?.startsWith?.("/// <reference") || marker < 1 || exp <= marker) {
    throw new Error("Unexpected Vue mapper codegen shape");
  }
  // Reuse the real setup bindings. Keep the template checks and their span markers.
  const prelude = [codes[0]];
  const checks = ["function __VLS_check() {\n"];
  let cast = "";
  if (props) {
    const arg = props.typeArg;
    if (!arg || props.name || props.arg || props.destructured) {
      throw new Error("Only standalone defineProps<T>() is supported here");
    }
    prelude.push(
      "type __VLS_Props = ",
      {
        source: ir.scriptSetup,
        start: arg.start,
        end: arg.end,
        data: { features: scriptBlockFeatures },
      },
      ";\n",
    );
    checks.push("const { defineProps } = null! as typeof import('vue');\n");
    cast = ' as unknown as import("vue").DefineComponent<__VLS_Props>';
  }
  checks.push(
    ...codes.slice(marker, exp),
    "return __VLS_handle.component;",
    ...codes.slice(exp + 1),
    "}\n",
  );
  const text = script.content;
  const at = renderReturn(text);
  const original = decode(script.map.mappings);
  const runtime = mappedSetup(ir, text, original, at);
  const result = finish([...prelude, ...runtime, ...checks, text.slice(at), cast]);
  // Insert unmapped lines at line boundaries to preserve Vue source maps.
  const prefix = result.text.indexOf(text.slice(0, at));
  const suffix = result.text.lastIndexOf(text.slice(at));
  if (prefix < 0 || suffix < prefix + at)
    throw new Error("Runtime code changed while inserting checks");
  const before = lines(result.text.slice(0, prefix));
  const between = lines(result.text.slice(prefix + at, suffix));
  const split = lines(text.slice(0, at));
  const shifted = [
    ...Array(before).fill([]),
    ...original.slice(0, split),
    ...Array(between).fill([]),
    ...original.slice(split),
  ];
  return { result, map: { ...script.map, mappings: encode(shifted) } };
}
