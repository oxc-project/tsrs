import { NodeTypes as T } from "@vue/compiler-dom";

// Observe Vue grouping branches and loops during its normal template transform.
// Project this structure onto the original expressions for template checking.
// Only single structural directives on ordinary elements are supported here.
export function linkControlFlow(ast, offset) {
  const byStart = new Map();
  const conditions = [];
  function index(parent) {
    for (const el of parent.children) {
      if (el.type !== T.ELEMENT) continue;
      let structural;
      for (const attr of el.props) {
        if (attr.type !== T.DIRECTIVE) continue;
        if (["if", "else", "else-if", "for"].includes(attr.name)) {
          if (structural || el.tag === "template")
            throw new Error("Unsupported combined directives or template wrapper");
          structural = attr;
        } else if (!["on", "bind"].includes(attr.name) || !attr.arg || !attr.exp) {
          throw new Error("Unsupported directive " + attr.rawName);
        }
      }
      if (structural) {
        byStart.set(el.loc.start.offset + offset, { parent, el, dir: structural });
      }
      index(el);
    }
  }
  index(ast);

  function take(position, valid) {
    const entry = byStart.get(position);
    if (!entry || !valid.includes(entry.dir.name))
      throw new Error("Unmatched Vue structural directive");
    byStart.delete(position);
    const { el, parent, dir } = entry;
    el.props.splice(el.props.indexOf(dir), 1);
    const slot = parent.children.indexOf(el);
    if (slot < 0) throw new Error("Missing template parent");
    return { el, dir, parent, slot };
  }
  return {
    visit(node) {
      if (node.type === T.IF) conditions.push(node);
      if (node.type === T.FOR) {
        const { el, dir, parent, slot } = take(node.children[0].loc.start.offset, ["for"]);
        const parsed = dir.forParseResult;
        if (!parsed || dir.exp.content !== dir.exp.loc.source)
          throw new Error("Unsupported escaped v-for expression");
        parent.children[slot] = {
          type: node.type,
          loc: dir.loc,
          source: parsed.source,
          parseResult: parsed,
          valueAlias: parsed.value,
          keyAlias: parsed.key,
          objectIndexAlias: parsed.index,
          children: [el],
        };
      }
    },
    finish() {
      // Vue attaches else branches while traversing subsequent siblings.
      for (const group of conditions) {
        const branches = [];
        for (const branch of group.branches) {
          const { el, dir, parent, slot } = take(branch.loc.start.offset, [
            "if",
            "else-if",
            "else",
          ]);
          if (branches.length === 0) parent.children[slot] = { type: T.IF, loc: el.loc, branches };
          else parent.children.splice(slot, 1);
          branches.push({ type: T.IF_BRANCH, loc: el.loc, condition: dir.exp, children: [el] });
        }
      }
      if (byStart.size) throw new Error("Unvisited structural directives");
      return ast;
    },
  };
}
