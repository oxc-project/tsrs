// The `finally` sees the loop's label with fewer antecedents than the walk that the memo answered.
declare function fail(): never;
declare const o: {};
declare let s: any, t: any, x: boolean, z: boolean, c: boolean;
fail();
try {
    if (c) {
        s = 1;
    }
    do {
        s = new Date();
        t = ["a"];
    } while (x && !z);
} catch {
    if (c) {
    } else {
        try {
        } finally {
        }
    }
    try {
        o.nothing();
    } finally {
    }
}
