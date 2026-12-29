import { createRequire } from "node:module";
import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import * as dom from "@vue/compiler-dom";
import { createIRPipeline, createVueSource, setInnerLocs } from "@vue/content-mapper";
import { resolveMapperOptions } from "@vue/content-mapper/mapper.js";
import { loadTypeScript } from "@vue/content-mapper/typescript.js";
// Internal APIs pinned to @vue/content-mapper 4.0.0-alpha.20.
import { createComponentIdentities } from "@vue/content-mapper/lib/mapper/componentIdentity.js";
import { useServiceScript } from "@vue/content-mapper/lib/codegen/index.js";
import { renderCode } from "@vue/content-mapper/lib/result/renderedCode.js";
import { toTransformResult } from "@vue/content-mapper/lib/result/transformResult.js";

const read = (file) => (existsSync(file) ? readFileSync(file, "utf8") : undefined);
const identity = createComponentIdentities(read);
const { vueOptions, languageFeatures } = resolveMapperOptions(read, resolve("tsconfig.json"), {});
// The parser supplies both setup scripts and batched template expressions.
const ts =
  process.env.VUE_MAPPER_PARSER === "oxc"
    ? (await import("./oxc-ast.mjs")).oxc
    : loadTypeScript(createRequire(import.meta.url).resolve("tsrs/package.json"));
const pipeline = createIRPipeline(ts, vueOptions);

// Project SFC coordinates into the template before Vue rewrites expressions. Skip Babel subtrees.
// Shared locations, positions and v-for nodes must move exactly once.
export function mapperTree(block) {
  const base = block.loc.start;
  const memo = new WeakMap();
  function project(value) {
    if (!value || typeof value !== "object") return value;
    if (memo.has(value)) return memo.get(value);
    const copy = Array.isArray(value) ? [] : {};
    memo.set(value, copy);
    for (const [key, child] of Object.entries(value)) {
      if (key !== "ast") copy[key] = project(child);
    }
    if (
      Number.isInteger(value.offset) &&
      Number.isInteger(value.line) &&
      Number.isInteger(value.column)
    ) {
      copy.offset -= base.offset;
      if (value.line === base.line) copy.column -= base.column - 1;
      copy.line -= base.line - 1;
    }
    return copy;
  }
  const tree = dom.createRoot(project(block.ast.children), block.content);
  tree.loc = project(block.loc);
  setInnerLocs(tree, block.content);
  return tree;
}

export function mapperPieces(descriptor, root, ast) {
  const { source, filename, template, scriptSetup } = descriptor;
  const block = (node, lang) => {
    const tag = root.children.find(
      (el) =>
        el.type === dom.NodeTypes.ELEMENT && el.innerLoc.start.offset === node.loc.start.offset,
    );
    return {
      lang,
      content: node.content,
      offset: node.loc.start.offset,
      element: { start: tag.loc.start.offset, end: tag.loc.end.offset },
    };
  };
  const result = {
    template: block(template, "html"),
    scriptSetup: block(scriptSetup, "ts"),
    comments: root.children
      .filter((el) => el.type === dom.NodeTypes.COMMENT)
      .map((el) => ({ content: el.content, offset: el.loc.start.offset + 4 })),
    script: undefined,
    errors: [],
    customBlocks: [],
    styles: descriptor.styles.map((style) => {
      const entry = block(style, "css");
      const tag = root.children.find((n) => n.loc.start.offset === entry.element.start);
      const mod = tag.props.find((prop) => prop.name === "module");
      return {
        ...entry,
        scoped: !!style.scoped,
        module: mod ? { text: "", offset: mod.loc.start.offset } : undefined,
      };
    }),
  };
  // Supply the existing SFC and template trees to the Vue mapper. Keep its script analysis and codegen.
  const format = { parse: () => result };
  const adapted = {
    ...pipeline,
    parse: () => ({ result, format }),
    compileTemplate(lang, content) {
      if (lang !== "html" || content !== template.content)
        throw new Error("Unexpected template input");
      return { ast, addedSuffix: false };
    },
  };
  const snapshot = {
    getText: (start, end) => source.slice(start, end),
    getLength: () => source.length,
    getChangeRange: () => undefined,
  };
  const file = createVueSource(ts, vueOptions, adapted, filename, snapshot, identity(filename));
  const getScript = useServiceScript(ts, file, [], (parts, text) =>
    renderCode(parts, text, languageFeatures),
  );
  const service = getScript();
  if (file.ir.template.errors.length) throw new AggregateError(file.ir.template.errors, filename);
  return {
    codes: service.codes,
    props: file.analysis.getScriptSetupRanges()?.defineProps,
    ir: file.ir,
    finish(codes) {
      return toTransformResult({ lang: "ts", codes }, file.ir, source, languageFeatures);
    },
  };
}
