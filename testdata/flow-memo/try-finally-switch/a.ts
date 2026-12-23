// The code after the first `finally` is unreachable.
declare function fail(): never;
declare const y: { kind: "a" | "b" };
function f(d: Date) {
    try {
        fail();
    } finally {
        const { kind } = y;
        if (kind === "a") {
        }
        switch (kind) {
        }
    }
    try {
        d = null!;
    } finally {
        do {} while (d != 1);
    }
}
