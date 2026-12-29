// Oxc parses both setup scripts and the mapper's synthetic template snippets.
// Keep the pinned SDK's node API (visitors, kind guards and trivia utilities)
// so the Vue mapper can run its own binding analysis and code generators.
import { parseSync } from "oxc-parser";
import * as ast from "tsrs/ast";

const { SyntaxKind: K, NodeFlags, factory, skipTrivia, stringToToken } = ast;
const counts = { scripts: 0, expressions: 0 };

function parse(fileName, text, snippet) {
  const { program, comments, errors } = parseSync(fileName, text, {
    lang: "ts",
    preserveParens: true,
  });
  // Vue asks for the binding pattern of a v-for with a synthetic
  // 'const [value, index]' declaration. Oxc still provides the whole tree.
  const alias = snippet && text.startsWith("const [") && text.endsWith("]");
  for (const error of errors) {
    if (alias && error.message === "Missing initializer in destructuring declaration") continue;
    throw new SyntaxError(error.message + " in " + fileName + ": " + text);
  }

  // Oxc's JS API gives UTF-16 token starts. A TS node's pos includes leading
  // comments and whitespace. Its getStart() advances past that trivia.
  function pos(start) {
    let i = start;
    while (i > 0) {
      if (/\s/.test(text[i - 1])) i--;
      else {
        const comment = comments.find((c) => c.end === i);
        if (!comment) break;
        i = comment.start;
      }
    }
    return i;
  }
  function node(kind, range, fields, flags = 0) {
    if (kind === undefined) throw new Error("Missing TS kind at " + range.start);
    const out = new factory.NodeObject(kind, fields);
    out.flags = flags;
    out.pos = pos(range.start);
    out.end = range.end;
    out.forEachChild((child) => {
      child.parent = out;
    });
    return out;
  }
  function list(items, start, project = visit) {
    const nodes = items.map(project);
    return factory.createNodeArray(nodes, start, nodes.at(-1)?.end ?? start);
  }
  function typeArgs(args) {
    return args && list(args.params, args.start + 1);
  }
  function importClause(n) {
    if (!n.specifiers.length) return;
    const defaults = n.specifiers.find((s) => s.type === "ImportDefaultSpecifier");
    const named = n.specifiers.filter((s) => s.type === "ImportSpecifier");
    if (named.length + Number(!!defaults) !== n.specifiers.length) throw unsupported(n);
    const name = defaults && visit(defaults.local);
    const start = skipTrivia(text, n.start + "import".length);
    let namedBindings;
    if (named.length) {
      const open = text.lastIndexOf("{", named[0].start);
      const end = text.indexOf("}", named.at(-1).end) + 1;
      namedBindings = node(
        K.NamedImports,
        { start: open, end },
        {
          elements: list(named, open + 1),
        },
      );
    }
    return node(
      K.ImportClause,
      { start, end: (namedBindings ?? name).end },
      {
        phaseModifier: n.importKind === "type" ? K.TypeKeyword : undefined,
        name,
        namedBindings,
      },
    );
  }
  function unsupported(n) {
    return new Error(
      "Unsupported Oxc mapper syntax: " + n.type + " at " + fileName + ":" + n.start,
    );
  }
  function visit(n) {
    if (!n) return undefined;
    switch (n.type) {
      case "ImportDeclaration":
        if (n.attributes.length) throw unsupported(n);
        return node(K.ImportDeclaration, n, {
          importClause: importClause(n),
          moduleSpecifier: visit(n.source),
        });
      case "ImportSpecifier":
        return node(K.ImportSpecifier, n, {
          isTypeOnly: n.importKind === "type",
          propertyName: n.imported.start === n.local.start ? undefined : visit(n.imported),
          name: visit(n.local),
        });
      case "VariableDeclaration": {
        if (n.declare || !["const", "let", "var"].includes(n.kind)) throw unsupported(n);
        const flags = n.kind === "const" ? NodeFlags.Const : n.kind === "let" ? NodeFlags.Let : 0;
        const declarations = list(n.declarations, n.start + n.kind.length);
        return node(K.VariableStatement, n, {
          declarationList: node(
            K.VariableDeclarationList,
            { start: n.start, end: declarations.end },
            { declarations },
            flags,
          ),
        });
      }
      case "VariableDeclarator":
        return node(K.VariableDeclaration, n, {
          name: visit(n.id),
          type: visit(n.id.typeAnnotation?.typeAnnotation),
          initializer: visit(n.init),
        });
      case "ArrayPattern":
        if (n.elements.some((e) => e?.type !== "Identifier")) throw unsupported(n);
        return node(K.ArrayBindingPattern, n, {
          elements: list(n.elements, n.start + 1, (e) =>
            node(K.BindingElement, e, { name: visit(e) }),
          ),
        });
      case "Identifier": {
        const end = n.typeAnnotation ? pos(n.typeAnnotation.start) : n.end;
        return node(K.Identifier, { start: n.start, end }, { text: n.name });
      }
      case "Literal":
        if (typeof n.value === "string") return node(K.StringLiteral, n, { text: n.value });
        if (typeof n.value === "number") return node(K.NumericLiteral, n, { text: n.raw });
        if (n.value === null || typeof n.value === "boolean") return node(stringToToken(n.raw), n);
        throw unsupported(n);
      case "ExpressionStatement":
      case "ParenthesizedExpression":
        return node(K[n.type], n, { expression: visit(n.expression) });
      case "ArrayExpression":
        if (n.elements.includes(null)) throw unsupported(n);
        return node(K.ArrayLiteralExpression, n, { elements: list(n.elements, n.start + 1) });
      case "ObjectExpression":
        return node(K.ObjectLiteralExpression, n, { properties: list(n.properties, n.start + 1) });
      case "Property":
        if (n.computed || n.method || n.kind !== "init") throw unsupported(n);
        if (n.shorthand) return node(K.ShorthandPropertyAssignment, n, { name: visit(n.key) });
        return node(K.PropertyAssignment, n, { name: visit(n.key), initializer: visit(n.value) });
      case "CallExpression": {
        const open = skipTrivia(text, n.typeArguments?.end ?? n.callee.end);
        if (n.optional || text[open] !== "(") throw unsupported(n);
        return node(K.CallExpression, n, {
          expression: visit(n.callee),
          typeArguments: typeArgs(n.typeArguments),
          arguments: list(n.arguments, open + 1),
        });
      }
      case "MemberExpression":
        if (n.optional) throw unsupported(n);
        return n.computed
          ? node(K.ElementAccessExpression, n, {
              expression: visit(n.object),
              argumentExpression: visit(n.property),
            })
          : node(K.PropertyAccessExpression, n, {
              expression: visit(n.object),
              name: visit(n.property),
            });
      case "AssignmentExpression":
      case "BinaryExpression":
      case "LogicalExpression": {
        const start = skipTrivia(text, n.left.end);
        return node(K.BinaryExpression, n, {
          left: visit(n.left),
          operatorToken: node(stringToToken(n.operator), { start, end: start + n.operator.length }),
          right: visit(n.right),
        });
      }
      case "UpdateExpression":
      case "UnaryExpression":
        if (!["++", "--", "!", "+", "-", "~"].includes(n.operator)) throw unsupported(n);
        return node(n.prefix ? K.PrefixUnaryExpression : K.PostfixUnaryExpression, n, {
          operand: visit(n.argument),
          operator: stringToToken(n.operator),
        });
      case "TSNumberKeyword":
      case "TSBooleanKeyword":
      case "TSStringKeyword":
        return node(K[n.type.slice(2)], n);
      case "TSTypeLiteral":
        return node(K.TypeLiteral, n, { members: list(n.members, n.start + 1) });
      case "TSPropertySignature":
        if (n.computed || n.optional || n.readonly) throw unsupported(n);
        return node(K.PropertySignature, n, {
          name: visit(n.key),
          type: visit(n.typeAnnotation?.typeAnnotation),
        });
      case "TSTypeReference":
        return node(K.TypeReference, n, {
          typeName: visit(n.typeName),
          typeArguments: typeArgs(n.typeArguments),
        });
      default:
        throw unsupported(n);
    }
  }

  const statements = list(program.body, 0);
  const endOfFileToken = node(K.EndOfFile, { start: text.length, end: text.length });
  const file = node(
    K.SourceFile,
    { start: 0, end: text.length },
    { fileName, text, statements, endOfFileToken },
  );
  file.parseDiagnostics = [];
  return file;
}

export const oxc = {
  ...ast,
  createSourceFile(fileName, text) {
    counts.scripts++;
    return parse(fileName, text, false);
  },
  createSourceFiles(files) {
    counts.expressions += files.length;
    return files.map(({ fileName, sourceText }) => parse(fileName, sourceText, true));
  },
};

export function parseCounts() {
  return counts;
}
