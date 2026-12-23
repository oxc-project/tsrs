// The parameter of a function that is called where it stands has the type of its argument, which depends on the loop.
declare function map(): {};
declare const c: boolean;
function f() {
    let w;
    do {
        w = null ?? ((q) => map())(w);
        if (c) {}
        const z: never = w;
    } while (c);
}
