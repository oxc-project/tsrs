// A lone surrogate is kept as WTF-8 bytes in a JS string value. Checking whether such a property name is numeric must
// not decode it as a `char` (undefined behavior; the ci build aborts), at either end of the name.
declare let t: { [n: number]: number };
t = { "\uD800": 1 };
t = { "1\uD800": 1 };
t = { "\uDC00": 1 };
t = { " \uD800 ": 1 };
const r: Record<number, 1> = { "\uD800": 1, 0: 1 };
const s: { [k: `${number}`]: 1 } = { "\uDBFF": 1 };
// Without a contextual type, the excess property check runs during the array literal's subtype reduction.
declare const n: { [k: number]: number };
const xs = [n, { "\uD800": 1 }];
const y: "z" = xs;
export {};
