// `has(p) && p` asks for the type of `p` at the inner loop while the outer loop's is being computed.
declare function has(x: any): x is any;
declare const u: boolean, c: boolean;
f("");
function f(p: string | null) {
    switch (p) {
        case "s":
            for (;;) {
                p = p;
                while (u) {}
                p = has(p) && p;
                if (c) break;
            }
    }
    return p;
}
