// Literal type requests through the pinned sync client: getNumberLiteralType with values the client passes through
// unencoded (Go rejects them in its handler, after the params decoded, so the message is not an unmarshal error),
// a value exactly between two shortest decimals, and repeated getBigIntLiteralType requests. Values are
// oracle-recorded.

import { API } from "@typescript/typescript/sync";
import { describe, test } from "node:test";
import { createVirtualFileSystem } from "../testUtils.ts";
import { cwd, golden } from "./utils.ts";

const g = golden("literal-types");

describe("parity: literal type requests", () => {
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
