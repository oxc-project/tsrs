import * as dom from "@vue/compiler-dom";
import * as sfc from "vue/compiler-sfc";
import { linkControlFlow } from "./flow.mjs";
import { mapperPieces, mapperTree } from "./mapper.mjs";
import { addFormatting } from "./bridge/format.mjs";
import { splitTemplate } from "./split.mjs";
import { emitOne } from "./emit.mjs";

export function compiler(onModule, mode = "formatted") {
  const roots = new WeakMap();
  const done = new WeakSet();
  return {
    ...sfc,
    parse(source, options) {
      let root;
      const result = sfc.parse(source, {
        ...options,
        compiler: {
          parse(text, opts) {
            return (root = dom.parse(text, opts));
          },
        },
      });
      if (root) roots.set(result.descriptor, root);
      return result;
    },
    compileScript(d, options) {
      if (done.has(d)) throw new Error("Duplicate Vue transform for " + d.filename);
      done.add(d);
      const root = roots.get(d);
      if (
        !root ||
        !options.inlineTemplate ||
        !options.sourceMap ||
        d.script ||
        !d.template?.ast ||
        d.scriptSetup?.lang !== "ts" ||
        d.scriptSetup.attrs.generic ||
        d.template.lang ||
        d.styles.some((s) => s.src || s.lang || typeof s.module === "string") ||
        d.customBlocks.length ||
        d.source.includes("__VLS_")
      )
        throw new Error("Unsupported SFC in this example: " + d.filename);
      const check = mode === "split" ? splitTemplate(d, root) : undefined;
      const flow = check
        ? undefined
        : linkControlFlow(mapperTree(d.template), d.template.loc.start.offset);
      let passes = 0;
      const opts = options.templateOptions.compilerOptions;
      const observe = (node, ctx) => {
        if (node === ctx.root) {
          if (node !== d.template.ast) throw new Error("Vue reparsed the template");
          passes++;
        }
        flow?.visit(node);
      };
      const script = sfc.compileScript(d, {
        ...options,
        templateOptions: {
          ...options.templateOptions,
          compilerOptions: {
            ...opts,
            nodeTransforms: [...(opts.nodeTransforms ?? []), observe],
          },
        },
      });
      if (passes !== 1) throw new Error("Expected one Vue template transform, got " + passes);
      if (check) {
        onModule(d.filename, d.source, check(), passes);
        return script;
      }
      const mapper = mapperPieces(d, root, flow.finish());
      const { result, map } = emitOne(script, mapper);
      onModule(
        d.filename,
        d.source,
        mode === "formatted" ? addFormatting(d.source, result, mapper.ir) : result,
        passes,
      );
      return { ...script, content: result.text, map };
    },
  };
}
