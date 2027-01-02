// A union member without the property falls back to its number index signature, which checks the name.
declare const u: { [n: number]: 1; [k: string]: 0 | 1 } | { "\uD800": 2 };
const a: "z" = u["\uD800"];
declare const w: { [n: number]: 1; [k: string]: 0 | 1 } | { "1\uDBFF": 2 };
const b: "z" = w["1\uDBFF"];
export {};
