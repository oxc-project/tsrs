function f<K extends "a" | "b">() {
    interface C extends Box<Dict[B[K]]> {
        check: RequireString<B[K]>;
    }
    let x!: B[K];
    return x.length;
}
