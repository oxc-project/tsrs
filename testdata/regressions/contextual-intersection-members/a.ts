// Resolve the built-in members first so the checker can rule out
// properties inherited from Object and the function interfaces.
declare const obj: Object, fn: Function, callable: CallableFunction, maker: NewableFunction;
obj.toString();
fn.toString();
callable.toString();
maker.toString();

// Keep all 256 arms in play. A concrete property wins over an index
// signature, and two concrete properties contribute their intersection.
type Bit = "0" | "1";
type Pair = `${Bit}${Bit}`;
type Tag = `${Pair}${Pair}${Pair}${Pair}`;
type Callback = { parse: (value: string) => number };
type Alternative<K> = K extends Tag
    ? { tag?: K; [name: string]: unknown } & Pick<Callback, "parse">
        & { state: { a: number }; retry?: number } & { state: { b: string } }
    : never;
declare function accept(input: Alternative<Tag>): void;
accept({ parse: s => s.length, state: { a: 1, b: "" } });
accept({ parse: s => s.toFixed(), state: { a: 2, b: "" } });
accept({ parse: s => s.length, state: { a: 1, b: 42 } });
accept({ parse: s => s.length, state: { a: 1, b: "" }, retry: "bad" });
