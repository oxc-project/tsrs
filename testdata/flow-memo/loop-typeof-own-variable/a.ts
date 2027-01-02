// `typeof x` gets a type inside the loop that a later pass over the loop replaces.
declare const something: unknown;
declare function map<T, U>(x: T[], f: (v: T) => U): U[];
function f() {
    let x = null;
    while (something) {
        x = something as typeof x;
        if (x) x = map([x], (v) => v);
    }
    return x;
}
