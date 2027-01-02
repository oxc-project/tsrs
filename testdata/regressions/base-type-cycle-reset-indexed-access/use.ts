declare const fromA: A["b"];
declare const fromB: ReadB<B, "a" | "b">;
const check: FromA | FromB = fromB;
