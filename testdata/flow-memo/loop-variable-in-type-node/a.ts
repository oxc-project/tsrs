// The types of `p` inside the loop come from the type node `typeof p` and from the return type of `lazy`'s argument.
declare const c: boolean;
declare function lazy<T>(f: () => T): T;
function f(p?: { a: 1 }) {
    if (p) return;
    do {
        const k = (((q) => (p = q))(p) || c) as typeof p;
        const h = lazy(() => p);
        const z: never = p;
        p = c ? p : [];
    } while (c);
}
