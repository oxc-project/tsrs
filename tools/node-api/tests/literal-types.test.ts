// The pinned sync client passes invalid number literals through unencoded. Go rejects them in its handler
// after the params decoded, so the message is not an unmarshal error.

import { API } from "@typescript/typescript/sync";
import { describe, test } from "node:test";
import { createVirtualFileSystem } from "../testUtils.ts";
import { cwd, golden } from "./utils.ts";

const g = golden("literal-types");

describe("parity: literal type requests", () => {
    test("a lone surrogate and its literal escape markers are distinct property keys", () => {
        const marker = "\uFDD0\uFDE0\uFDE0";
        const source = `const table = { "\\uD800": 1, "${marker}": 2, "\\uFFFD": 3 } as const;
declare const empty: {};
empty["\\uD800"];`;
        using api = new API({ cwd, fs: createVirtualFileSystem({ "/tsconfig.json": '{"compilerOptions":{"strict":true}}', "/a.ts": source }) });
        const { checker, program } = api.createSnapshot({ openProjects: ["/tsconfig.json"] }).getConfiguredProject("/tsconfig.json")!;
        const table = checker.getTypeAtPosition("/a.ts", source.indexOf("table"))!;
        g.check("stringLiteral.surrogates", {
            names: checker.getPropertiesOfType(table).map(property => property.name),
            literal: checker.typeToString(checker.getStringLiteralType(marker)),
            lookup: checker.typeToString(checker.getTypeOfPropertyOfType(table, marker)!),
            diagnostic: program.getSemanticDiagnostics("/a.ts").find(d => d.code === 7053)?.messageChain?.[0]?.text,
        });
    });

    test("invalid number literal values, a tie value and repeated bigints", () => {
        using api = new API({ cwd, fs: createVirtualFileSystem({ "/tsconfig.json": "{}", "/a.ts": "export const a = 1;" }) });
        const { checker } = api.createSnapshot({ openProjects: ["/tsconfig.json"] }).getConfiguredProject("/tsconfig.json")!;
        const outcome = (value: unknown) => {
            try {
                const type = checker.getNumberLiteralType(value as number);
                return { ok: true, type: checker.typeToString(type) };
            }
            catch (e) {
                return { ok: false, error: String((e as Error).message).split("\n")[0] };
            }
        };
        // 1000000000000000.25 is exactly between ...2 and ...3; Go's %v and JSON both take the even digit.
        g.check("numberLiteral.outcomes", ["Infinity", [1000000000000000.25], true, null, { b: -2.5, a: null }, 1000000000000000.25].map(outcome));

        const value = -123456789012345678901234567890n;
        const first = checker.getBigIntLiteralType(value);
        const again = checker.getBigIntLiteralType(value);
        g.check("bigintLiteral.repeat", { same: first === again, type: checker.typeToString(again), other: checker.typeToString(checker.getBigIntLiteralType(-value)) });
    });
});
