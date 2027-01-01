// Reporting the error of the assignment to `p` asks for the type of the assertion while it is being checked.
declare const c: boolean;
f("");
function f(p: { a: string } | string) {
    p = [[] as { a: string }];
    if (c) return;
    switch (p) {
        case 2:
            return p;
    }
}
