import { ElementTypes, NodeTypes as T } from "@vue/compiler-dom";
import { setInnerLocs } from "@vue/content-mapper";
import { mapperPieces } from "./mapper.mjs";

// Vue lowers expressions, asset URLs and text calls in place. Save just their source
// spelling and positions. Keep the actual template tree, including Vue's IF/FOR IR.
export function splitTemplate(descriptor, root) {
  const { template } = descriptor;
  const ast = template.ast;
  const base = template.loc.start;
  const leaves = new WeakMap();
  const structural = new WeakMap();
  const components = new Set();
  function position(p) {
    return {
      offset: p.offset - base.offset,
      line: p.line - base.line + 1,
      column: p.column - (p.line === base.line ? base.column - 1 : 0),
    };
  }
  function relative(loc) {
    return { source: loc.source, start: position(loc.start), end: position(loc.end) };
  }
  function leaf(value) {
    if (!value || typeof value !== "object") return value;
    if (Array.isArray(value)) return value.map(leaf);
    const copy = {};
    for (const [key, child] of Object.entries(value)) {
      if (key === "ast") continue; // Babel nodes use different coordinates.
      copy[key] = key === "loc" || key === "nameLoc" ? relative(child) : leaf(child);
    }
    return copy;
  }
  function remember(node) {
    if (node.type === T.INTERPOLATION) leaves.set(node, { content: leaf(node.content) });
    if (node.type !== T.ELEMENT) return;
    const props = [];
    for (const prop of node.props) {
      if (prop.type === T.DIRECTIVE) {
        if (["if", "else-if", "else", "for"].includes(prop.name)) {
          if (node.tag === "template" || structural.has(node))
            throw new Error("Unsupported structural directive combination");
          if (
            prop.name === "for" &&
            (!prop.forParseResult || prop.exp.content !== prop.exp.loc.source)
          )
            throw new Error("Unsupported v-for expression");
          structural.set(node, leaf(prop));
          continue;
        }
        if (!["on", "bind"].includes(prop.name) || !prop.arg || !prop.exp)
          throw new Error("Unsupported directive " + prop.rawName);
      }
      props.push(leaf(prop));
    }
    leaves.set(node, { props, innerLoc: relative(node.innerLoc) });
    node.children.forEach(remember);
  }
  setInnerLocs(ast, descriptor.source);
  ast.children.forEach(remember);

  // The render module and source map are complete before this synchronous view.
  // Restore compiler fields even if check generation throws (Vite caches descriptors).
  const undo = [];
  function set(node, key, value) {
    undo.push([node, key, node[key]]);
    node[key] = value;
  }
  function view(node) {
    if (typeof node !== "object" || !node) return node;
    if (node.type === T.TEXT_CALL) return view(node.content);
    set(node, "loc", relative(node === ast ? template.loc : node.loc));
    const raw = leaves.get(node);
    if (raw) for (const key in raw) set(node, key, raw[key]);
    if (node.type === T.IF_BRANCH || node.type === T.FOR) {
      const el = node.children.find((child) => structural.has(child));
      const dir = structural.get(el);
      if (!dir) throw new Error("Missing source for structural node");
      if (node.type === T.IF_BRANCH) set(node, "condition", dir.exp);
      else {
        const info = dir.forParseResult;
        set(node, "parseResult", info);
        set(node, "source", info.source);
        set(node, "valueAlias", info.value);
        set(node, "keyAlias", info.key);
        set(node, "objectIndexAlias", info.index);
      }
    }
    if (node.branches) node.branches.forEach(view);
    if (node.children) {
      for (let i = 0; i < node.children.length; i++) {
        const child = node.children[i];
        const projected = view(child);
        if (child !== projected) set(node.children, i, projected);
      }
    }
    if (node.type === T.ELEMENT && node.tagType === ElementTypes.COMPONENT)
      components.add(node.tag);
    return node;
  }
  return () => {
    try {
      set(ast, "source", template.content);
      view(ast);
      // Runtime omits locally bound tags from its component resolution list.
      set(ast, "components", [...components]);
      const mapper = mapperPieces(descriptor, root, ast);
      if (mapper.ir.template.ast !== ast) throw new Error("Mapper replaced the Vue template");
      return mapper.finish(mapper.codes);
    } finally {
      for (let i = undo.length - 1; i >= 0; i--) {
        const [target, key, old] = undo[i];
        target[key] = old;
      }
    }
  };
}
